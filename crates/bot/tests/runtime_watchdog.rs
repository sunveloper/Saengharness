//! `bot::runtime_watchdog` stall verdicts (docs/logging.md#runtime-watchdog). The live dump +
//! stall run is `tests/smoke_usage_lock.rs`.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use bot::runtime_watchdog::{self, Event, KEEP_DUMPS, STALL_S, Watch};

#[test]
fn quiet_runtime_reports_nothing() {
    let mut w = Watch::default();
    assert_eq!(w.check(5.0, 0.0), None);
    assert_eq!(w.check(STALL_S - 0.1, 0.0), None);
}

#[test]
fn a_stall_is_reported_once_then_its_recovery() {
    let mut w = Watch::default();
    assert_eq!(
        w.check(STALL_S, 0.0),
        Some(Event::Stalled {
            stalled_s: STALL_S as u64
        })
    );
    assert_eq!(w.check(STALL_S + 10.0, 0.0), None);
    assert_eq!(w.check(STALL_S + 20.0, 0.0), None);
    assert_eq!(
        w.check(3.0, 0.0),
        Some(Event::Recovered {
            stalled_s: (STALL_S + 20.0) as u64
        })
    );
    assert_eq!(w.check(3.0, 0.0), None);
    // A second stall is a new report.
    assert_eq!(
        w.check(STALL_S + 1.0, 0.0),
        Some(Event::Stalled {
            stalled_s: (STALL_S + 1.0) as u64
        })
    );
}

/// Machine sleep freezes the heartbeat and the watchdog alike: when the watchdog itself woke
/// late, the gap is the machine's, not the runtime's.
#[test]
fn an_overslept_check_is_not_a_stall() {
    let mut w = Watch::default();
    assert_eq!(w.check(3_600.0, 3_590.0), None);
    assert_eq!(w.check(4.0, 0.0), None);
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A dump dir that can never be created, so a watchdog left running writes nothing.
fn uncreatable_dir() -> PathBuf {
    if cfg!(windows) {
        std::env::temp_dir().join("watchdog<no-dump>")
    } else {
        PathBuf::from("/dev/null/watchdog-dumps")
    }
}

/// A stall writes a real full dump named `saengharness-<pid>-stall-<time>.dmp` and prunes older
/// `*-stall-*.dmp` files to `KEEP_DUMPS`, oldest first; other files stay.
#[cfg(windows)]
#[test]
fn a_stall_report_writes_a_dump_and_keeps_the_newest() {
    let dir = tempfile::tempdir().unwrap();
    let day = Duration::from_secs(86_400);
    for (i, name) in [
        "a-stall-1.dmp",
        "b-stall-2.dmp",
        "c-stall-3.dmp",
        "d-stall-4.dmp",
    ]
    .iter()
    .enumerate()
    {
        let file = std::fs::File::create(dir.path().join(name)).unwrap();
        // a-stall-1 is the oldest, d-stall-4 the newest of the old ones.
        file.set_modified(SystemTime::now() - day * (10 - i as u32))
            .unwrap();
    }
    std::fs::write(dir.path().join("notes-stall-x.txt"), "kept").unwrap();

    let dump = runtime_watchdog::report(Some(Event::Stalled { stalled_s: 31 }), 0.0, dir.path())
        .expect("a stall reports its dump")
        .unwrap();

    let name = dump.file_name().unwrap().to_string_lossy().into_owned();
    let prefix = format!("saengharness-{}-stall-", std::process::id());
    assert!(
        name.starts_with(&prefix) && name.ends_with(".dmp"),
        "{name}"
    );
    assert!(std::fs::metadata(&dump).unwrap().len() > 0, "empty dump");
    assert_eq!(
        names(dir.path()),
        [
            "c-stall-3.dmp",
            "d-stall-4.dmp",
            "notes-stall-x.txt",
            name.as_str()
        ]
    );
    assert_eq!(KEEP_DUMPS, 3);
}

#[test]
fn a_stall_report_returns_the_dump_error() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("not-a-dir");
    std::fs::write(&file, "").unwrap();
    let dumps = file.join("dumps");
    let result = runtime_watchdog::report(Some(Event::Stalled { stalled_s: 40 }), 0.0, &dumps)
        .expect("a stall reports its dump");
    assert!(result.is_err(), "{result:?}");
    assert!(!dumps.exists());
}

/// Recovery and a machine-sleep skip only log: no dump, the dump dir is never created.
#[test]
fn recovery_and_skipped_checks_write_no_dump() {
    let dir = tempfile::tempdir().unwrap();
    let dumps = dir.path().join("dumps");
    let recovered = Some(Event::Recovered { stalled_s: 45 });
    assert!(runtime_watchdog::report(recovered, 0.0, &dumps).is_none());
    assert!(runtime_watchdog::report(None, STALL_S + 1.0, &dumps).is_none());
    assert!(runtime_watchdog::report(None, 0.0, &dumps).is_none());
    assert!(!dumps.exists());
}

/// `spawn` starts the heartbeat task and the `runtime-watchdog` thread without blocking the
/// runtime; a healthy runtime gets no dump. The stall path runs for real in
/// `smoke_usage_lock::stalled_runtime_writes_a_dump`.
#[tokio::test]
async fn spawn_runs_beside_a_healthy_runtime() {
    let dumps = uncreatable_dir();
    runtime_watchdog::spawn(dumps.clone());
    let before = tokio::time::Instant::now();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(before.elapsed() < Duration::from_secs(5), "runtime blocked");
    assert!(!dumps.exists());
}
