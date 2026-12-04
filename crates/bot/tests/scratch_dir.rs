//! `scratch::Scratch`: the test temp dir of a fixture whose `tokio::spawn`ed task still holds the
//! store when the fixture drops (docs/agent-lessons.md "TempDir before the connection").

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::scratch::{Scratch, remove_dir_retrying};

/// A spawned task that owns the store's connection until the runtime drops: the shape of
/// `lounge::server`, `kanban_api::server`, `memory_api::api` and a running job.
fn hold_the_store_in_a_task(dir: &std::path::Path) -> Arc<Mutex<rusqlite::Connection>> {
    let conn = Arc::new(Mutex::new(
        common::store::open(&dir.join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    let held = conn.clone();
    tokio::spawn(async move {
        let _held = held;
        std::future::pending::<()>().await;
    });
    conn
}

#[test]
fn a_scratch_dir_still_held_by_a_spawned_task_is_removed_when_the_test_thread_exits() {
    // libtest runs each test on its own thread; this test stands in for it with a thread of
    // its own, so the sweep (a thread-local destructor) can be observed from outside.
    let path = std::thread::spawn(|| {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let _enter = rt.enter();
        let scratch = Scratch::new();
        let path = scratch.path().to_path_buf();
        let conn = hold_the_store_in_a_task(scratch.path());
        drop(conn);
        // The fixture goes first (as a `let` in a `#[tokio::test]` body does), the runtime
        // with the holding task after it: the one-shot removal fails here on Windows.
        drop(scratch);
        if cfg!(windows) {
            assert!(path.exists(), "the holder is alive: the dir cannot go yet");
        }
        drop(_enter);
        drop(rt);
        path
    })
    .join()
    .unwrap();
    assert!(
        !path.exists(),
        "scratch dir still there after its test thread exited: {}",
        path.display()
    );
}

#[test]
fn a_plain_tempdir_in_the_same_shape_stays_behind_on_windows() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let _enter = rt.enter();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let conn = hold_the_store_in_a_task(dir.path());
    drop(conn);
    drop(dir);
    if cfg!(windows) {
        assert!(
            path.exists(),
            "expected the one-shot removal to fail while the task holds bot.db"
        );
    }
    drop(_enter);
    drop(rt);
    // The holder is gone now: the retrying remover succeeds at once.
    remove_dir_retrying(&path, Duration::from_secs(2)).unwrap();
    assert!(!path.exists());
}

#[test]
fn remove_dir_retrying_reports_the_last_error_when_the_budget_runs_out() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let conn = common::store::open(&path.join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let started = std::time::Instant::now();
    let result = remove_dir_retrying(&path, Duration::from_millis(200));
    if cfg!(windows) {
        let err = result.expect_err("bot.db is open: the dir cannot go");
        assert!(started.elapsed() >= Duration::from_millis(200), "{err}");
    } else {
        result.unwrap();
    }
    drop(conn);
    let _ = std::fs::remove_dir_all(&path);
}
