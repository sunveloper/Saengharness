//! Idle self-restart + RAM/CPU monitor (`bot::idle_restart`). Pure decisions only; the real restart is never called here.

use std::collections::HashMap;

use Decision::{CpuLog, RamLog, RamRestart, RamWarn, RestartIdle};
use bot::idle_restart::{
    self as ir, BusyInputs, CPU_LOG_INTERVAL_S, Decision, IdleMonitor, Ledger, RAM_LOG_INTERVAL_S,
    RamAction, Settings,
};
use bot::loop_runs::LoopRuns;

// ── busy ─────────────────────────────────────────────────────────────────

#[test]
fn idle_when_nothing_runs() {
    assert!(ir::busy_reasons(&BusyInputs::default()).is_empty());
}

#[test]
fn every_busy_source_counts() {
    let cases: [(BusyInputs, &str); 7] = [
        (
            BusyInputs {
                jobs_running: 1,
                ..Default::default()
            },
            "job",
        ),
        (
            BusyInputs {
                job_started: true,
                ..Default::default()
            },
            "job-started",
        ),
        (
            BusyInputs {
                child_pids: 1,
                ..Default::default()
            },
            "child",
        ),
        (
            BusyInputs {
                bg_checks: 1,
                ..Default::default()
            },
            "bg-check",
        ),
        (
            BusyInputs {
                outbox_pending: 1,
                ..Default::default()
            },
            "outbox",
        ),
        (
            BusyInputs {
                edit_queue_busy: true,
                ..Default::default()
            },
            "edit-queue",
        ),
        (
            BusyInputs {
                tasks: vec!["codegraph"],
                ..Default::default()
            },
            "codegraph",
        ),
    ];
    for (inputs, reason) in cases {
        assert_eq!(ir::busy_reasons(&inputs), [reason]);
    }
}

#[test]
fn busy_hold_counts_until_dropped() {
    let name = "test-idle-restart-hold";
    let a = common::busy::hold(name);
    let b = common::busy::hold(name);
    assert!(common::busy::active().contains(&name));
    drop(a);
    assert!(
        common::busy::active().contains(&name),
        "second hold still alive"
    );
    drop(b);
    assert!(!common::busy::active().contains(&name));
}

// ── IdleMonitor.tick ─────────────────────────────────────────────────────

const START: f64 = 1000.0;

fn settings() -> Settings {
    Settings {
        idle_restart_min: 30,
        ram_alert_mb: 600,
        ram_action: RamAction::Warn,
        ram_restart_idle_min: 10,
    }
}

fn monitor(s: Settings) -> IdleMonitor {
    IdleMonitor::new(&s, START, None, None)
}

#[test]
fn idle_restart_fires_after_threshold_only() {
    let mut mon = monitor(settings());
    let mut t = START + 29.0 * 60.0;
    assert_eq!(mon.tick(t, false, 300.0, 0.0), []);
    t += 61.0;
    assert!(mon.tick(t, false, 300.0, 0.0).contains(&RestartIdle));
}

#[test]
fn busy_resets_idle_clock() {
    let mut mon = monitor(settings());
    let mut t = START + 25.0 * 60.0;
    assert_eq!(mon.tick(t, true, 300.0, 0.0), []);
    t += 10.0 * 60.0;
    assert_eq!(
        mon.tick(t, false, 300.0, 0.0),
        [],
        "only 10 min idle since busy"
    );
    t += 21.0 * 60.0;
    assert!(mon.tick(t, false, 300.0, 0.0).contains(&RestartIdle));
}

#[test]
fn idle_restart_zero_disables() {
    let mut mon = monitor(Settings {
        idle_restart_min: 0,
        ..settings()
    });
    assert!(
        !mon.tick(START + 36_000.0, false, 300.0, 0.0)
            .contains(&RestartIdle)
    );
}

#[test]
fn baseline_taken_after_delay_not_before() {
    let mut mon = monitor(settings());
    mon.tick(START + 60.0, false, 300.0, 0.0);
    assert_eq!(mon.baseline_mb(), None);
    mon.tick(START + 121.0, false, 310.0, 0.0);
    assert_eq!(mon.baseline_mb(), Some(310.0));
}

#[test]
fn ram_warn_once_per_run_and_logs_rate_limited() {
    let mut mon = monitor(settings());
    let mut t = START + 121.0;
    mon.tick(t, false, 300.0, 0.0); // baseline 300
    t += 60.0;
    let first = mon.tick(t, false, 950.0, 0.0); // 650 over: alert
    assert!(
        first.contains(&RamLog) && first.contains(&RamWarn),
        "{first:?}"
    );
    t += 60.0;
    let again = mon.tick(t, false, 960.0, 0.0);
    assert!(
        !again.contains(&RamWarn) && !again.contains(&RamLog),
        "{again:?}"
    );
    t += RAM_LOG_INTERVAL_S;
    assert!(mon.tick(t, false, 960.0, 0.0).contains(&RamLog));
}

#[test]
fn ram_not_alerted_while_busy_or_under_threshold() {
    let mut mon = monitor(settings());
    let mut t = START + 121.0;
    mon.tick(t, false, 300.0, 0.0);
    t += 60.0;
    assert_eq!(mon.tick(t, true, 2000.0, 0.0), []);
    t += 60.0;
    assert_eq!(mon.tick(t, false, 899.0, 0.0), [], "599 over < 600");
}

#[test]
fn ram_restart_needs_action_and_idle_minutes() {
    let mut mon = monitor(Settings {
        ram_action: RamAction::Restart,
        ..settings()
    });
    let mut t = START + 121.0;
    mon.tick(t, true, 300.0, 0.0); // the baseline is taken while busy too
    assert_eq!(mon.baseline_mb(), Some(300.0));
    t += 5.0 * 60.0;
    let out = mon.tick(t, false, 1000.0, 0.0);
    assert!(
        !out.contains(&RamRestart) && out.contains(&RamLog),
        "{out:?}"
    );
    t += 5.0 * 60.0 + 1.0;
    assert!(mon.tick(t, false, 1000.0, 0.0).contains(&RamRestart));
}

#[test]
fn ram_action_log_never_warns() {
    let mut mon = monitor(Settings {
        ram_action: RamAction::Log,
        ..settings()
    });
    mon.tick(START + 121.0, false, 300.0, 0.0);
    assert_eq!(mon.tick(START + 181.0, false, 1000.0, 0.0), [RamLog]);
}

#[test]
fn ram_alert_zero_disables() {
    let mut mon = monitor(Settings {
        ram_alert_mb: 0,
        ..settings()
    });
    mon.tick(START + 121.0, false, 300.0, 0.0);
    assert_eq!(mon.tick(START + 181.0, false, 9000.0, 0.0), []);
}

#[test]
fn cpu_log_when_idle_and_hot() {
    let mut mon = monitor(settings());
    let mut t = START + 60.0;
    assert!(mon.tick(t, false, 300.0, 95.0).contains(&CpuLog));
    t += 60.0;
    assert!(
        !mon.tick(t, false, 300.0, 95.0).contains(&CpuLog),
        "rate-limited"
    );
    t += CPU_LOG_INTERVAL_S;
    assert!(
        !mon.tick(t, true, 300.0, 95.0).contains(&CpuLog),
        "busy = expected"
    );
}

// ── once per idle period (bot.db) ────────────────────────────────────────

#[test]
fn idle_restart_once_per_idle_period() {
    // Restarted at 900 after activity at 500: this process (started 1000) must not restart
    // again until new activity.
    let mut mon = IdleMonitor::new(&settings(), START, Some(500.0), Some(900.0));
    assert!(
        !mon.tick(START + 7200.0, false, 300.0, 0.0)
            .contains(&RestartIdle)
    );
    // Activity after the restart opens a new idle period.
    let t = START + 7300.0;
    mon.tick(t, true, 300.0, 0.0);
    assert!(
        mon.tick(t + 31.0 * 60.0, false, 300.0, 0.0)
            .contains(&RestartIdle)
    );
    // Fired once: the same period does not fire again in this process.
    assert!(
        !mon.tick(t + 32.0 * 60.0, false, 300.0, 0.0)
            .contains(&RestartIdle)
    );
}

#[test]
fn restart_before_last_activity_does_not_block() {
    let mut mon = IdleMonitor::new(&settings(), START, Some(950.0), Some(900.0));
    assert!(
        mon.tick(START + 31.0 * 60.0, false, 300.0, 0.0)
            .contains(&RestartIdle)
    );
}

#[test]
fn ledger_persists_activity_and_restart_in_bot_db() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bot.db");
    let open = || LoopRuns::new(common::store::open(&db, &[bot::MIGRATIONS]).unwrap());
    let ledger = Ledger::new(open());
    assert_eq!(ledger.last_activity(), None);
    assert_eq!(ledger.last_restart(), None);
    ledger.activity(1234.9);
    ledger.restarted(2000.0);
    let next = Ledger::new(open());
    assert_eq!(next.last_activity(), Some(1234.0));
    assert_eq!(next.last_restart(), Some(2000.0));
}

// ── settings + texts ─────────────────────────────────────────────────────

fn config(pairs: &[(&str, &str)]) -> common::config::Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    common::config::load(&dir.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap()
}

#[test]
fn settings_defaults_clamps_and_bad_action() {
    assert_eq!(Settings::from_settings(&config(&[])), settings());
    let s = Settings::from_settings(&config(&[
        (ir::IDLE_RESTART_MIN_KEY.name, "-5"),
        (ir::RAM_ALERT_MB_KEY.name, "-1"),
        (ir::RAM_ALERT_ACTION_KEY.name, " Restart "),
        (ir::RAM_RESTART_IDLE_MIN_KEY.name, "-2"),
    ]));
    assert_eq!(
        s,
        Settings {
            idle_restart_min: 0,
            ram_alert_mb: 0,
            ram_action: RamAction::Restart,
            ram_restart_idle_min: 0,
        }
    );
    let s = Settings::from_settings(&config(&[(ir::RAM_ALERT_ACTION_KEY.name, "explode")]));
    assert_eq!(s.ram_action, RamAction::Warn);
}

#[test]
fn ram_warn_text_names_rss_baseline_and_delta() {
    let text = ir::ram_warn_text(950.4, 300.0);
    assert!(
        text.contains("950 MB") && text.contains("baseline 300 MB") && text.contains("+650 MB"),
        "{text}"
    );
}

// ── process metrics ──────────────────────────────────────────────────────

#[test]
fn rss_mb_is_positive_here() {
    assert!(common::process::rss_mb() > 1.0);
}

#[cfg(windows)]
#[test]
fn cpu_time_moves_forward() {
    let before = common::process::cpu_time_s();
    let mut x = 0u64;
    for i in 0..200_000_000u64 {
        x = x.wrapping_add(i ^ (x >> 3));
    }
    std::hint::black_box(x);
    assert!(common::process::cpu_time_s() > before);
}
