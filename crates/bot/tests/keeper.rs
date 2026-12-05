//! `bot::keeper::Keeper` on real short-lived children (docs/designs/agy-usage.md Part 2).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use bot::keeper::{KeepError, Keeper, KeeperLimits, KeptState, LogSink};

const T: u64 = 7;

fn limits() -> KeeperLimits {
    KeeperLimits {
        max_per_thread: 2,
        max_total: 3,
        idle_ttl: Duration::from_secs(60),
        log_max_bytes: 1 << 20,
    }
}

fn env() -> Vec<(String, String)> {
    std::env::vars().collect()
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

/// A program that runs ~30 s.
fn sleeper() -> (&'static str, Vec<String>) {
    if cfg!(windows) {
        ("ping", s(&["-n", "30", "127.0.0.1"]))
    } else {
        ("sleep", s(&["30"]))
    }
}

/// A shell one-liner.
fn shell(line: &str) -> (&'static str, Vec<String>) {
    if cfg!(windows) {
        ("cmd", s(&["/c", line]))
    } else {
        ("sh", s(&["-c", line]))
    }
}

struct Fixture {
    keeper: Keeper,
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new(l: KeeperLimits) -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            keeper: Keeper::new(dir.path().join("data"), l),
            dir,
        }
    }
    fn work(&self) -> PathBuf {
        let w = self.dir.path().join("work");
        std::fs::create_dir_all(&w).unwrap();
        w
    }
    fn start(
        &self,
        thread: u64,
        name: &str,
        prog: (&str, Vec<String>),
    ) -> Result<bot::keeper::Kept, KeepError> {
        let w = self.work();
        self.keeper
            .start(thread, name, &w, prog.0, &prog.1, &env(), &[w.clone()])
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.keeper.stop_all("test");
    }
}

fn wait_until(mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    f()
}

#[test]
fn start_list_stop() {
    let f = Fixture::new(limits());
    let kept = f.start(T, "web", sleeper()).unwrap();
    let list = f.keeper.list(T);
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].name.as_str(), list[0].pid), ("web", kept.pid));
    assert_eq!(list[0].state, KeptState::Running);
    assert!(f.keeper.list(T + 1).is_empty());
    let info = f.keeper.stop(T, "web", "stop").unwrap();
    assert_eq!(info.pid, kept.pid);
    assert!(f.keeper.list(T).is_empty());
    assert!(matches!(
        f.keeper.stop(T, "web", "stop"),
        Err(KeepError::NotFound(_))
    ));
}

#[test]
fn duplicate_running_name_refused_with_pid() {
    let f = Fixture::new(limits());
    let kept = f.start(T, "web", sleeper()).unwrap();
    match f.start(T, "web", sleeper()) {
        Err(KeepError::Duplicate { pid, .. }) => assert_eq!(pid, kept.pid),
        other => panic!("expected Duplicate, got {other:?}"),
    }
}

#[test]
fn bad_names_refused() {
    let f = Fixture::new(limits());
    for bad in ["", "a b", "../x", "x/y", &"a".repeat(41)] {
        assert!(
            matches!(f.start(T, bad, sleeper()), Err(KeepError::BadName(_))),
            "{bad:?}"
        );
    }
    assert!(f.start(T, "ok.name_1-x", sleeper()).is_ok());
}

#[test]
fn cwd_outside_allowed_roots_refused() {
    let f = Fixture::new(limits());
    let other = tempfile::tempdir().unwrap();
    let w = f.work();
    let p = sleeper();
    let r = f
        .keeper
        .start(T, "web", other.path(), p.0, &p.1, &env(), &[w.clone()]);
    assert!(matches!(r, Err(KeepError::CwdOutside(_))), "{r:?}");
    let r = f
        .keeper
        .start(T, "web", &w.join("missing"), p.0, &p.1, &env(), &[w]);
    assert!(matches!(r, Err(KeepError::CwdMissing(..))), "{r:?}");
}

#[test]
fn caps_refused() {
    let f = Fixture::new(limits());
    f.start(T, "a", sleeper()).unwrap();
    f.start(T, "b", sleeper()).unwrap();
    assert!(matches!(
        f.start(T, "c", sleeper()),
        Err(KeepError::ThreadCap(2))
    ));
    f.start(T + 1, "a", sleeper()).unwrap();
    assert!(matches!(
        f.start(T + 2, "a", sleeper()),
        Err(KeepError::TotalCap(3))
    ));
}

#[test]
fn sweep_stops_only_idle_threads() {
    let f = Fixture::new(limits());
    f.start(T, "a", sleeper()).unwrap();
    f.start(T + 1, "a", sleeper()).unwrap();
    assert_eq!(f.keeper.sweep(Instant::now()), 0);
    let later = Instant::now() + Duration::from_secs(50);
    f.keeper.touch(T + 1); // active "now"; at +50 s it is still inside the 60 s TTL
    assert_eq!(f.keeper.sweep(later), 0);
    let much_later = Instant::now() + Duration::from_secs(61);
    f.keeper.touch(T + 1);
    // both threads are idle 61 s from the first touch; T+1 was touched just now, so only compare ttl
    assert_eq!(f.keeper.sweep(much_later), 2);
    assert!(f.keeper.list(T).is_empty() && f.keeper.list(T + 1).is_empty());
}

#[test]
fn stop_thread_and_stop_all() {
    let f = Fixture::new(limits());
    f.start(T, "a", sleeper()).unwrap();
    f.start(T, "b", sleeper()).unwrap();
    f.start(T + 1, "a", sleeper()).unwrap();
    assert_eq!(f.keeper.stop_thread(T, "thread_closed"), 2);
    assert_eq!(f.keeper.list(T + 1).len(), 1);
    assert_eq!(f.keeper.stop_all("shutdown"), 1);
    assert!(f.keeper.list(T + 1).is_empty());
}

#[test]
fn exited_process_shows_code_and_name_can_restart() {
    let f = Fixture::new(limits());
    f.start(T, "x", shell("exit 3")).unwrap();
    assert!(wait_until(
        || f.keeper.list(T)[0].state == KeptState::Exited(Some(3))
    ));
    // An exited name is not a duplicate and does not count against the cap.
    f.start(T, "x", sleeper()).unwrap();
    assert_eq!(f.keeper.list(T)[0].state, KeptState::Running);
}

#[test]
fn log_file_receives_output() {
    let f = Fixture::new(limits());
    let kept = f.start(T, "echo", shell("echo hello-keeper")).unwrap();
    assert!(wait_until(|| f
        .keeper
        .log_tail(T, "echo", 10)
        .unwrap()
        .contains("hello-keeper")));
    assert!(
        std::fs::read_to_string(&kept.log)
            .unwrap()
            .contains("hello-keeper")
    );
    assert!(
        kept.log.ends_with(format!("kept/{T}/echo.log"))
            || kept.log.ends_with(format!("kept\\{T}\\echo.log"))
    );
}

#[test]
fn log_drops_oldest_half_over_cap() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("l.log");
    let mut sink = LogSink::new(&path, 100).unwrap();
    for i in 0..50 {
        sink.write(format!("line{i:02}\n").as_bytes()).unwrap();
    }
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.len() <= 100, "{}", text.len());
    assert!(text.ends_with("line49\n") && !text.contains("line00"));
    assert!(text.starts_with("line"), "cut on a line boundary: {text:?}");
}

#[cfg(windows)]
#[test]
fn stop_kills_the_grandchild() {
    use common::process::{process_snapshot, surviving_pids, tree_pids};
    let f = Fixture::new(limits());
    let kept = f.start(T, "gc", shell("ping -n 30 127.0.0.1")).unwrap();
    let mut tree = Default::default();
    assert!(wait_until(|| {
        tree = tree_pids(&process_snapshot(), kept.pid);
        tree.len() >= 2
    }));
    f.keeper.stop(T, "gc", "stop").unwrap();
    assert!(wait_until(
        || surviving_pids(&tree, &process_snapshot()).is_empty()
    ));
}
