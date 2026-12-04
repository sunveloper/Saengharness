//! Restart recovery judges a child that outlived the bot with the watchdog : text already on disk is progress at the file's mtime, so a
//! run silent since before the restart trips at once. Fixed epoch times, no wall clock.

use std::fs::File;
use std::time::{Duration, UNIX_EPOCH};

use bot::watch::{Condition, Limits, Recovery};
use serde_json::json;

const T0: f64 = 1_000_000.0;

/// An output file holding one claude text event, modified `silent_for_s` before `T0`.
fn out_file(dir: &tempfile::TempDir, silent_for_s: f64) -> std::path::PathBuf {
    let path = dir.path().join("out.jsonl");
    let event =
        json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "ครึ่งแรก"}]}});
    std::fs::write(&path, format!("{event}\n")).expect("write");
    let stamp = UNIX_EPOCH + Duration::from_secs_f64(T0 - silent_for_s);
    File::options()
        .write(true)
        .open(&path)
        .expect("open")
        .set_modified(stamp)
        .expect("mtime");
    path
}

/// A 30 m silent limit (the recovery cases below are timed against it, not the shipped default).
fn limits() -> Limits {
    Limits {
        silent_s: 30.0 * 60.0,
        ..Limits::default()
    }
}

#[test]
fn a_child_silent_since_before_the_restart_trips_on_the_first_poll() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = out_file(&dir, 31.0 * 60.0);
    let mut rec = Recovery::new(limits(), Some(T0 - 40.0 * 60.0), Some(path), T0);
    let trip = rec.poll(T0).expect("trip");
    assert_eq!(trip.condition, Condition::Silent);
    assert_eq!(trip.held_s, 31.0 * 60.0);
}

#[test]
fn a_child_with_fresh_progress_is_waited_on() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = out_file(&dir, 0.0);
    let mut rec = Recovery::new(limits(), Some(T0 - 40.0 * 60.0), Some(path), T0);
    for poll in 0..3 {
        assert_eq!(rec.poll(T0 + 5.0 * f64::from(poll)), None);
    }
    // Later polls read nothing new: the clock runs from the mtime, not from each poll.
    assert_eq!(
        rec.poll(T0 + 30.0 * 60.0).map(|t| t.condition),
        Some(Condition::Silent)
    );
}

#[test]
fn no_started_at_starts_the_clock_now_and_a_missing_file_is_silence() {
    let mut rec = Recovery::new(limits(), None, None, T0);
    assert_eq!(rec.poll(T0 + 29.0 * 60.0), None);
    assert_eq!(
        rec.poll(T0 + 30.0 * 60.0).map(|t| t.condition),
        Some(Condition::Silent)
    );
}
