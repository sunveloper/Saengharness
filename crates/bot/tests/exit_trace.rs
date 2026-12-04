//! `exit_trace`: the boot verdict on how the previous run ended.

use bot::exit_trace::{BEAT, CLEAN_EXIT, ExitTrace, HEARTBEAT, Previous, previous};
use bot::loop_runs::LoopRuns;

use crate::fake;

fn runs(dir: &std::path::Path) -> LoopRuns {
    LoopRuns::new(
        common::store::open(&dir.join("bot.db"), &[bot::MIGRATIONS]).expect("open bot.db"),
    )
}

#[test]
fn verdict_compares_the_last_heartbeat_with_the_clean_exit() {
    assert_eq!(previous(None, None), Previous::First);
    assert_eq!(previous(None, Some(5)), Previous::First);
    assert_eq!(previous(Some(10), Some(10)), Previous::Clean);
    assert_eq!(previous(Some(10), Some(12)), Previous::Clean);
    assert_eq!(
        previous(Some(10), None),
        Previous::Unclean { last_heartbeat: 10 }
    );
    assert_eq!(
        previous(Some(12), Some(10)),
        Previous::Unclean { last_heartbeat: 12 }
    );
}

#[test]
fn a_run_without_clean_exit_reads_unclean_at_the_next_boot() {
    let tmp = tempfile::tempdir().unwrap();
    let first = ExitTrace::new(runs(tmp.path()));
    assert_eq!(first.boot(), Previous::First);
    first.clean_exit();
    assert_eq!(ExitTrace::new(runs(tmp.path())).boot(), Previous::Clean);
    // That boot marked a heartbeat and never exited clean (killed).
    let beat = runs(tmp.path()).last(HEARTBEAT).unwrap();
    runs(tmp.path()).mark(CLEAN_EXIT, beat - 1);
    assert_eq!(
        ExitTrace::new(runs(tmp.path())).boot(),
        Previous::Unclean {
            last_heartbeat: beat
        }
    );
}

#[tokio::test(start_paused = true)]
async fn heartbeat_task_marks_the_row_every_beat() {
    let tmp = tempfile::tempdir().unwrap();
    let trace = std::sync::Arc::new(ExitTrace::new(runs(tmp.path())));
    let probe = runs(tmp.path());
    let task = trace.spawn_heartbeat();
    tokio::task::yield_now().await;
    // The first tick is skipped: nothing is marked before one full beat.
    assert_eq!(probe.last(HEARTBEAT), None);
    // Three beats (the third logs `process: alive`); a stale row is refreshed each time.
    for _ in 0..3 {
        probe.mark(HEARTBEAT, 0);
        tokio::time::advance(BEAT).await;
        tokio::task::yield_now().await;
        let beat = probe.last(HEARTBEAT).expect("heartbeat row");
        assert!(beat > 1_000_000_000, "stale heartbeat {beat}");
    }
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
}

#[test]
fn console_ctrl_handler_registers_without_a_warning() {
    let log = fake::captured();
    bot::exit_trace::log_console_ctrl();
    bot::exit_trace::log_console_ctrl();
    assert!(
        log.borrow().is_empty(),
        "handler registration logged: {:?}",
        log.borrow()
    );
}

#[test]
fn boot_logs_the_verdict_with_the_last_heartbeat_date() {
    let tmp = tempfile::tempdir().unwrap();
    let probe = runs(tmp.path());
    let trace = ExitTrace::new(runs(tmp.path()));
    let log = fake::captured();
    assert_eq!(trace.boot(), Previous::First);
    assert_eq!(
        log.borrow().as_slice(),
        ["boot: previous run unknown (first heartbeat)"]
    );
    log.borrow_mut().clear();
    // 2001-09-09 UTC, shown in local time with the date part intact.
    probe.mark(HEARTBEAT, 1_000_000_000);
    assert_eq!(
        trace.boot(),
        Previous::Unclean {
            last_heartbeat: 1_000_000_000
        }
    );
    let lines = log.borrow().clone();
    assert_eq!(lines[0], "boot: previous run ended unclean");
    assert!(
        lines[1].starts_with("last_heartbeat=2001-09-0"),
        "{lines:?}"
    );
    log.borrow_mut().clear();
    trace.clean_exit();
    assert_eq!(trace.boot(), Previous::Clean);
    assert_eq!(
        log.borrow().as_slice(),
        [
            "process: clean exit marked",
            "boot: previous run ended clean"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn every_third_beat_logs_the_process_as_alive() {
    let tmp = tempfile::tempdir().unwrap();
    let trace = std::sync::Arc::new(ExitTrace::new(runs(tmp.path())));
    let log = fake::captured();
    let task = trace.spawn_heartbeat();
    tokio::task::yield_now().await;
    let alive = || {
        log.borrow()
            .iter()
            .filter(|l| *l == "process: alive")
            .count()
    };
    for beats in 1..=6 {
        tokio::time::advance(BEAT).await;
        tokio::task::yield_now().await;
        assert_eq!(alive(), beats / 3, "after {beats} beats");
    }
    assert!(log.borrow().iter().any(|l| l.starts_with("rss_mb=")));
    task.abort();
}
