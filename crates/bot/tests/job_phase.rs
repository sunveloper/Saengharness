//! Job phase tracking for the status card (`bot::job_phase`, minus the Discord card
//! and run-backend wiring). Fake clock, fixed mtimes.

use std::fs::File;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use bot::job_phase::{JobPhases, SILENT_S, SLOW_STAGE_S};
use bot::watch::{Limits, Watch};
use serde_json::json;
use tracing::Level;

const T0: f64 = 1000.0;

#[derive(Clone)]
struct Clock(Arc<Mutex<f64>>);

impl Clock {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(T0)))
    }
    fn t(&self) -> f64 {
        *self.0.lock().unwrap()
    }
    fn set(&self, t: f64) {
        *self.0.lock().unwrap() = t;
    }
    fn advance(&self, s: f64) {
        *self.0.lock().unwrap() += s;
    }
}

fn phases() -> (JobPhases, Clock) {
    let clock = Clock::new();
    let c = clock.clone();
    (JobPhases::with_clock(move || c.t()), clock)
}

/// An output file modified at epoch `mtime`.
fn out_file(dir: &tempfile::TempDir, mtime: f64) -> PathBuf {
    let path = dir.path().join("out.jsonl");
    std::fs::write(&path, "x\n").expect("write");
    File::options()
        .write(true)
        .open(&path)
        .expect("open")
        .set_modified(UNIX_EPOCH + Duration::from_secs_f64(mtime))
        .expect("mtime");
    path
}

fn line(v: serde_json::Value) -> String {
    format!("{v}\n")
}

#[test]
fn slow_and_silent_thresholds_are_10s_and_120s() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    assert_eq!((SLOW_STAGE_S, SILENT_S), (10.0, 120.0));
}

#[test]
fn phase_is_set_and_restored_when_nested() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (p, _) = phases();
    assert!(p.get_phase("j1").is_none());
    {
        let _outer = p.phase("j1", "outer");
        assert_eq!(p.get_phase("j1").unwrap().label, "outer");
        {
            let _inner = p.phase("j1", "inner");
            assert_eq!(p.get_phase("j1").unwrap().label, "inner");
        }
        assert_eq!(p.get_phase("j1").unwrap().label, "outer");
    }
    assert!(p.get_phase("j1").is_none());
}

#[test]
fn phase_is_restored_on_error() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (p, _) = phases();
    p.set_phase("j1", "waiting");
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _g = p.phase("j1", "boom");
        panic!("stage failed");
    }));
    assert!(result.is_err());
    assert_eq!(p.get_phase("j1").unwrap().label, "waiting");
}

#[test]
fn a_slow_stage_logs_a_warning_and_a_fast_one_nothing() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (p, clock) = phases();
    let ((), logs) = common::log::capture(|| {
        let _g = p.phase("j1", "post result");
        clock.advance(12.0);
    });
    assert_eq!(logs.len(), 1, "{logs:?}");
    assert_eq!(logs[0].level, Level::WARN);
    assert_eq!(
        logs[0].text,
        "job: stage slow job=j1 stage=post result ms=12000"
    );

    let ((), logs) = common::log::capture(|| {
        let _g = p.phase("j1", "quick");
        clock.advance(0.2);
    });
    assert!(logs.is_empty(), "{logs:?}");

    let ((), logs) = common::log::capture(|| {
        let _g = p.phase("j1", "medium");
        clock.advance(1.5);
    });
    assert_eq!(logs.len(), 1, "{logs:?}");
    assert_eq!(logs[0].level, Level::INFO);
    assert_eq!(logs[0].text, "job: stage done job=j1 stage=medium ms=1500");
}

#[test]
fn status_line_shows_the_stage_and_the_output_age() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (p, clock) = phases();
    let dir = tempfile::tempdir().unwrap();
    let out = out_file(&dir, 1000.0);
    clock.set(1030.0);
    p.set_phase("j1", "Waiting for backend");
    clock.set(1045.0);
    let status = p.status_line("j1", Some(&out), None).unwrap();
    assert_eq!(
        status,
        format!("🤖 System: Waiting for backend\n📄 Last output {}", "45s")
    );
}

/// Owner 2026-11-03: the Thai UI shows the bot's stage in Thai, not the English log label.
#[test]
fn the_thai_ui_translates_known_stages_and_keeps_unknown_ones() {
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    let (p, _) = phases();
    let cases = [
        (bot::jobs::WAITING_PHASE, "🤖 ระบบ: รอ backend"),
        ("Preparing prompt", "🤖 ระบบ: เตรียม prompt"),
        (
            bot::memory_inject::PHASE_MEMORY,
            "🤖 ระบบ: เตรียม prompt: memory",
        ),
        ("Sending result", "🤖 ระบบ: กำลังส่งผลลัพธ์"),
        ("verify gate", "🤖 ระบบ: verify gate"),
    ];
    for (label, want) in cases {
        p.set_phase("j1", label);
        let status = p.status_line("j1", None, None).unwrap();
        assert_eq!(status.lines().next(), Some(want), "{label}");
    }
}

#[test]
fn before_the_backend_starts_and_for_an_unknown_job() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (p, _) = phases();
    p.set_phase("j1", "Preparing prompt");
    let status = p.status_line("j1", None, None).unwrap();
    assert!(status.ends_with("⏸ backend: Not started"), "{status}");
    assert_eq!(p.status_line("nope", None, None), None);
}

#[test]
fn running_backend_without_output() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (p, clock) = phases();
    p.backend_started("j1", "Claude");
    clock.advance(45.0);
    let status = p.status_line("j1", None, None).unwrap();
    assert_eq!(
        status,
        format!(
            "🟡 backend (Claude) call 1: Running {} · No output yet",
            "45s"
        )
    );
}

#[test]
fn running_backend_with_fresh_output() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (p, clock) = phases();
    let dir = tempfile::tempdir().unwrap();
    p.backend_started("j1", "Claude");
    clock.advance(190.0);
    let out = out_file(&dir, clock.t() - 5.0);
    let status = p.status_line("j1", Some(&out), None).unwrap();
    assert_eq!(
        status,
        format!(
            "🟢 backend (Claude) call 1: Running {} · Last output {}",
            "3m10s", "5s"
        )
    );
}

#[test]
fn running_backend_gone_silent() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (p, clock) = phases();
    let dir = tempfile::tempdir().unwrap();
    p.backend_started("j1", "Claude");
    clock.advance(360.0);
    let out = out_file(&dir, clock.t() - 150.0);
    let status = p.status_line("j1", Some(&out), None).unwrap();
    assert_eq!(
        status,
        format!(
            "🟠 backend (Claude) call 1: Running {} · Silent {}",
            "6m0s", "2m30s"
        )
    );
}

#[test]
fn running_backend_is_judged_by_the_watchdog_clock() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    // stdout still moves (fresh mtime) but the watchdog saw no progress since the tool call.
    let (p, clock) = phases();
    let dir = tempfile::tempdir().unwrap();
    let start = clock.t();
    p.backend_started("j1", "Claude");
    let mut watch = Watch::new(Limits::default(), start);
    let tool = json!({"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}});
    watch.feed(
        &line(json!({"type": "assistant", "message": {"content": [tool]}})),
        start + 100.0,
    );
    clock.set(start + 700.0);
    let out = out_file(&dir, clock.t() - 1.0);
    let snap = watch.snapshot(clock.t());
    let status = p.status_line("j1", Some(&out), Some(&snap)).unwrap();
    assert_eq!(
        status,
        format!(
            "🟠 backend (Claude) call 1: Running {} · Silent {} (waiting on tool `Bash` · stops at 2h)",
            "11m40s", "10m0s"
        )
    );
}

#[test]
fn watchdog_recent_progress_and_silence_without_a_tool() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (p, clock) = phases();
    let start = clock.t();
    p.backend_started("j1", "Claude");
    let text = line(
        json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "hi"}]}}),
    );

    let mut watch = Watch::new(Limits::default(), start);
    watch.feed(&text, start + 290.0);
    clock.set(start + 300.0);
    let snap = watch.snapshot(clock.t());
    assert_eq!(
        p.status_line("j1", None, Some(&snap)).unwrap(),
        format!(
            "🟢 backend (Claude) call 1: Running {} · In progress {}",
            "5m0s", "10s"
        )
    );

    let mut watch = Watch::new(Limits::default(), start);
    clock.set(start + 200.0);
    let snap = watch.snapshot(clock.t());
    assert_eq!(
        p.status_line("j1", None, Some(&snap)).unwrap(),
        format!(
            "🟠 backend (Claude) call 1: Running {} · Silent {} (no progress · stops at 60m)",
            "3m20s", "3m20s"
        )
    );

    let mut watch = Watch::new(Limits::default(), start);
    clock.set(start + 20.0);
    let snap = watch.snapshot(clock.t());
    assert_eq!(
        p.status_line("j1", None, Some(&snap)).unwrap(),
        format!(
            "🟡 backend (Claude) call 1: Running {} · No output yet",
            "20s"
        )
    );
}

#[test]
fn finished_backend_reports_answer_and_busy_time() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (p, clock) = phases();
    p.backend_started("j1", "Claude");
    clock.advance(250.0);
    p.backend_finished("j1", false);
    clock.advance(137.0);
    assert_eq!(
        p.status_line("j1", None, None).unwrap(),
        format!(
            "✅ backend (Claude): Done {} · busy 4m10s · 1 call",
            "2m17s"
        )
    );
}

#[test]
fn second_call_counts_and_an_error_shows() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (p, clock) = phases();
    p.backend_started("j1", "Codex");
    p.backend_finished("j1", false);
    p.backend_started("j1", "Codex");
    clock.advance(20.0);
    assert_eq!(
        p.status_line("j1", None, None).unwrap(),
        format!(
            "🟡 backend (Codex) call 2: Running {} · No output yet",
            "20s"
        )
    );
    p.backend_finished("j1", true);
    clock.advance(30.0);
    assert_eq!(
        p.status_line("j1", None, None).unwrap(),
        format!(
            "❌ backend (Codex): call 2 error {} · busy 20s · 2 calls",
            "30s"
        )
    );
    // A finish without a running call changes nothing.
    p.backend_finished("j1", false);
    assert!(p.status_line("j1", None, None).unwrap().starts_with("❌"));
}

#[test]
fn only_the_current_stage_shows() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (p, _) = phases();
    p.set_phase("j1", "first");
    p.set_phase("j1", "second");
    let status = p.status_line("j1", None, None).unwrap();
    assert!(status.starts_with("🤖 System: second\n"), "{status}");
    assert!(!status.contains("first"), "{status}");
}

#[test]
fn clear_phase_forgets_everything_and_empty_ids_are_ignored() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let (p, _) = phases();
    p.set_phase("j1", "x");
    p.backend_started("j1", "Claude");
    p.clear_phase("j1");
    assert_eq!(p.status_line("j1", None, None), None);
    p.backend_started("", "Claude");
    assert_eq!(p.status_line("", None, None), None);
}
