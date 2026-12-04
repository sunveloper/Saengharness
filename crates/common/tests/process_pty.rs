//! `process::pty` (docs/process.md, docs/terminal.md) on a real ConPTY: each test spawns its own
//! `cmd.exe` in a temp cwd, types into it, reads the output until a marker shows (explicit
//! deadlines, a few seconds at most) and closes it. Only processes the test spawned are looked
//! at: the tests run one at a time and find the shell by a copied exe name
//! no other process has.
#![cfg(windows)]

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use common::process::pty::{self, Pty, PtySpec, PtyWriter};
use common::process::{ProcEntry, process_snapshot};

/// `Pty::close` waits up to 5 s for the master drop (ClosePseudoConsole can stall under CPU load),
/// then terminates the host and returns: bounded. The limit is that bound plus slack for the
/// kill, the job drop and a loaded scheduler; exactly 5 s flaked (TODO FS.3).
const CLOSE_LIMIT: Duration = Duration::from_secs(5 + 4);

/// Every test takes this lock: the process-table test must see only its own console host.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner)
}

fn cmd_exe() -> PathBuf {
    PathBuf::from(std::env::var_os("COMSPEC").expect("COMSPEC is set on Windows"))
}

fn spec(exe: PathBuf, cwd: &Path) -> PtySpec {
    PtySpec {
        exe,
        args: vec!["/Q".to_owned()],
        cwd: cwd.to_path_buf(),
        rows: 24,
        cols: 100,
        env: Vec::new(),
    }
}

/// A running shell plus everything it printed so far.
struct Shell {
    pty: Pty,
    write: PtyWriter,
    out: Arc<Mutex<String>>,
}

impl Shell {
    fn start(spec: &PtySpec) -> Self {
        let (pty, mut reader) = pty::spawn(spec).expect("spawn the shell");
        let write = pty.writer();
        let out = Arc::new(Mutex::new(String::new()));
        let (sink, answer) = (out.clone(), write.clone());
        // Detached: the read ends by itself when the pseudo console closes.
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                // The ConPTY asks for the cursor once; the caller answers (rule 2).
                if buf[..n].windows(4).any(|w| w == b"\x1b[6n") {
                    let _ = answer(b"\x1b[1;1R");
                }
                sink.lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&buf[..n]));
            }
        });
        Self { pty, write, out }
    }

    fn type_line(&self, line: &str) {
        (self.write)(format!("{line}\r").as_bytes()).expect("type into the shell");
    }

    fn text(&self) -> String {
        self.out.lock().unwrap().clone()
    }

    fn wait_for(&self, what: &str, ok: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let text = self.text();
            if ok(&text) {
                return text;
            }
            assert!(Instant::now() < deadline, "no {what} in: {text:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Polls `check` against fresh process snapshots until it holds or 6 s pass.
fn poll_processes<T>(check: impl Fn(&[ProcEntry]) -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if let Some(found) = check(&process_snapshot()) {
            return Some(found);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn is_host(entry: &ProcEntry) -> bool {
    entry.ppid == std::process::id()
        && (entry.image == "conhost.exe" || entry.image == "openconsole.exe")
}

#[test]
fn a_typed_command_runs_in_the_cwd_with_the_env_and_prints_its_output() {
    let _one = serial();
    let cwd = tempfile::tempdir().unwrap();
    let mut spec = spec(cmd_exe(), cwd.path());
    spec.env = vec![("SAENGHARNESS_PTY_PROBE".to_owned(), "env-ok-42".to_owned())];
    let shell = Shell::start(&spec);
    // `%OS%` is typed but `Windows_NT` is printed: the marker proves the command ran, not the echo.
    shell.type_line("echo saengharness-%OS%-%SAENGHARNESS_PTY_PROBE%");
    shell.wait_for("the command output", |t| {
        t.contains("saengharness-Windows_NT-env-ok-42")
    });
    shell.type_line("echo cwd=%CD%");
    let leaf = cwd
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    shell.wait_for("the cwd", |t| t.contains("cwd=") && t.contains(&leaf));
    shell.pty.close();
}

#[test]
fn the_spec_size_is_the_screen_size() {
    let _one = serial();
    let cwd = tempfile::tempdir().unwrap();
    let mut spec = spec(cmd_exe(), cwd.path());
    spec.cols = 91;
    let shell = Shell::start(&spec);
    shell.type_line("mode con");
    shell.wait_for("the screen width", |t| {
        t.lines()
            .any(|l| l.trim().starts_with("Columns:") && l.trim().ends_with("91"))
    });
    shell.pty.close();
}

#[test]
fn a_shell_that_exits_by_itself_reports_exited_and_closes_cleanly() {
    let _one = serial();
    let cwd = tempfile::tempdir().unwrap();
    let mut shell = Shell::start(&spec(cmd_exe(), cwd.path()));
    assert!(!shell.pty.exited(), "a fresh shell is still running");
    shell.type_line("exit");
    let deadline = Instant::now() + Duration::from_secs(8);
    while !shell.pty.exited() {
        assert!(Instant::now() < deadline, "the shell never exited");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Closing a shell that is already gone must not hang or panic.
    let started = Instant::now();
    shell.pty.close();
    assert!(started.elapsed() < CLOSE_LIMIT, "close hung");
}

#[test]
fn the_writer_fails_with_broken_pipe_once_the_shell_is_closed() {
    let _one = serial();
    let cwd = tempfile::tempdir().unwrap();
    let shell = Shell::start(&spec(cmd_exe(), cwd.path()));
    shell.type_line("echo up");
    let late = shell.write.clone();
    let started = Instant::now();
    shell.pty.close();
    assert!(started.elapsed() < CLOSE_LIMIT, "close hung");
    let error = late(b"echo late\r").expect_err("a closed shell takes no input");
    assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    assert_eq!(error.to_string(), "pty closed");
}

#[test]
fn a_missing_exe_is_a_spawn_error_naming_the_step() {
    let _one = serial();
    let cwd = tempfile::tempdir().unwrap();
    let missing = cwd.path().join("no-such-shell.exe");
    let Err(error) = pty::spawn(&spec(missing, cwd.path())) else {
        panic!("spawning a missing exe cannot succeed");
    };
    assert!(
        error.to_string().starts_with("spawn: "),
        "unexpected error: {error}"
    );
}

#[test]
fn close_ends_the_shell_its_children_and_the_console_host() {
    let _one = serial();
    let cwd = tempfile::tempdir().unwrap();
    // A copy of cmd.exe under a name nothing else has: its pid is the shell's.
    let probe = cwd.path().join("saengharness_pty_probe.exe");
    std::fs::copy(cmd_exe(), &probe).unwrap();
    let hosts_before: HashSet<u32> = process_snapshot()
        .iter()
        .filter(|e| is_host(e))
        .map(|e| e.pid)
        .collect();
    let shell = Shell::start(&spec(probe, cwd.path()));
    let own = std::process::id();
    let shell_pid = poll_processes(|all| {
        all.iter()
            .find(|e| e.image == "saengharness_pty_probe.exe" && e.ppid == own)
            .map(|e| e.pid)
    })
    .expect("the shell shows in the process table");
    let hosts: HashSet<u32> = process_snapshot()
        .iter()
        .filter(|e| is_host(e))
        .map(|e| e.pid)
        .filter(|pid| !hosts_before.contains(pid))
        .collect();
    assert!(!hosts.is_empty(), "the ConPTY host is a child of ours");
    // A grandchild the shell runs: only the job can end it (the shell kill reaches just cmd).
    shell.type_line("ping -n 60 -w 1000 127.0.0.1");
    let ping_pid = poll_processes(|all| {
        all.iter()
            .find(|e| e.image == "ping.exe" && e.ppid == shell_pid)
            .map(|e| e.pid)
    })
    .expect("the shell started its ping");
    let started = Instant::now();
    shell.pty.close();
    assert!(started.elapsed() < CLOSE_LIMIT, "close hung");
    let gone = poll_processes(|all| {
        let alive = |pid: u32| all.iter().any(|e| e.pid == pid);
        (!alive(shell_pid) && !alive(ping_pid) && !hosts.iter().any(|h| alive(*h))).then_some(())
    });
    assert!(
        gone.is_some(),
        "shell {shell_pid}, ping {ping_pid} or host {hosts:?} survived close"
    );
}

#[test]
fn a_zero_sized_screen_is_an_openpty_error() {
    let _one = serial();
    let cwd = tempfile::tempdir().unwrap();
    let mut spec = spec(cmd_exe(), cwd.path());
    spec.rows = 0;
    spec.cols = 0;
    let Err(error) = pty::spawn(&spec) else {
        panic!("a 0x0 pseudo console cannot be created");
    };
    assert!(
        error.to_string().starts_with("openpty: "),
        "unexpected error: {error}"
    );
}
