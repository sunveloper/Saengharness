//! Live smoke (docs/smoke-checks.md, docs/idle-restart.md):
//! `idle_restart_decides_once_per_idle_period_on_a_real_db`: settings from `.dev/config.toml`,
//! the real process rss/CPU (`common::process::metrics`), a real `common::busy` hold and the
//! `loop_runs` ledger on a temp bot.db. Idle past `idle_restart_min` restarts once; a successor
//! built from the same db does not restart again until activity is recorded. No restart is
//! spawned, no Discord.
//! Run: `cargo test --test all -- --ignored --exact smoke_idle_restart::idle_restart_decides_once_per_idle_period_on_a_real_db`.

use std::path::{Path, PathBuf};

use bot::idle_restart::{
    BusyInputs, CpuSampler, Decision, IdleMonitor, Ledger, Settings, busy_reasons,
};
use bot::loop_runs::LoopRuns;
use common::config;

fn dev_file() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml")
}

#[test]
#[ignore = "live: real rss/CPU and a temp bot.db; run with --ignored"]
fn idle_restart_decides_once_per_idle_period_on_a_real_db() {
    let dev = config::load(&dev_file(), |_| None).expect(".dev/config.toml");
    let mut s = Settings::from_settings(&dev);
    println!("settings from .dev: {s:?}");
    if s.idle_restart_min <= 0 {
        s.idle_restart_min = 30;
    }
    let rss = common::process::rss_mb();
    let mut cpu = CpuSampler::default();
    let pct = cpu.sample();
    println!("rss {rss:.1} MB, cpu {pct:.1}%");
    assert!(rss > 1.0, "rss {rss}");

    let busy = common::busy::hold("codegraph");
    let reasons = busy_reasons(&BusyInputs {
        tasks: common::busy::active(),
        ..BusyInputs::default()
    });
    assert_eq!(reasons, ["codegraph"]);
    drop(busy);
    assert!(
        busy_reasons(&BusyInputs {
            tasks: common::busy::active(),
            ..BusyInputs::default()
        })
        .is_empty()
    );

    let dir = tempfile::tempdir().expect("temp dir");
    let db = dir.path().join("saengharness.db");
    let ledger = || {
        Ledger::new(LoopRuns::new(
            common::store::open(&db, &[bot::MIGRATIONS]).expect("bot store"),
        ))
    };
    let idle_s = s.idle_restart_min as f64 * 60.0;
    let t0 = 1_000_000.0;
    let first = ledger();
    let mut mon = IdleMonitor::new(&s, t0, first.last_activity(), first.last_restart());
    assert!(mon.tick(t0 + 60.0, true, rss, pct).is_empty());
    first.activity(t0 + 60.0);
    let fired = mon.tick(t0 + 60.0 + idle_s, false, rss, 0.0);
    assert!(fired.contains(&Decision::RestartIdle), "{fired:?}");
    first.restarted(t0 + 60.0 + idle_s);

    // The successor (fresh process, same db): idle again, no new activity: no second restart.
    let next = ledger();
    let start = t0 + 120.0 + idle_s;
    let mut mon = IdleMonitor::new(&s, start, next.last_activity(), next.last_restart());
    let again = mon.tick(start + idle_s + 60.0, false, rss, 0.0);
    println!("successor idle tick: {again:?}");
    assert!(!again.contains(&Decision::RestartIdle), "{again:?}");

    // Activity opens a new period: the next idle stretch restarts again.
    next.activity(start + idle_s + 120.0);
    let fresh = ledger();
    let mut mon = IdleMonitor::new(
        &s,
        start + idle_s + 120.0,
        fresh.last_activity(),
        fresh.last_restart(),
    );
    assert!(mon.tick(start + idle_s + 130.0, true, rss, 0.0).is_empty());
    let later = mon.tick(start + 2.0 * idle_s + 200.0, false, rss, 0.0);
    assert!(later.contains(&Decision::RestartIdle), "{later:?}");
}

#[test]
#[ignore = "live: real worker threads holding common::busy; run with --ignored"]
fn busy_holds_span_real_worker_threads_and_release_on_exit() {
    use std::sync::mpsc;

    let (ready_tx, ready_rx) = mpsc::channel();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let worker = std::thread::spawn(move || {
        let _outer = common::busy::hold("smoke_busy_worker");
        let _inner = common::busy::hold("smoke_busy_worker");
        ready_tx.send(()).expect("ready");
        go_rx.recv().expect("go");
    });
    ready_rx.recv().expect("worker holds");
    let mine = |names: Vec<&'static str>| -> Vec<&'static str> {
        names
            .into_iter()
            .filter(|n| n.starts_with("smoke_busy_"))
            .collect()
    };
    let during = mine(common::busy::active());
    println!("while the worker runs: {during:?}");
    assert_eq!(during, ["smoke_busy_worker"]);
    let reasons = busy_reasons(&BusyInputs {
        tasks: common::busy::active(),
        ..BusyInputs::default()
    });
    assert!(reasons.contains(&"smoke_busy_worker"), "{reasons:?}");
    go_tx.send(()).expect("release");
    worker.join().expect("worker");
    let after = mine(common::busy::active());
    println!("after the worker exits: {after:?}");
    assert!(after.is_empty(), "{after:?}");
}

#[test]
#[ignore = "live: real process rss and CPU time (common::process::metrics); run with --ignored"]
fn process_metrics_follow_real_memory_and_cpu_use() {
    use std::time::{Duration, Instant};

    let rss0 = common::process::rss_mb();
    let cpu0 = common::process::cpu_time_s();
    println!("start: rss {rss0:.1} MB, cpu {cpu0:.3} s");
    assert!(rss0 > 1.0, "rss {rss0}");

    // Touch 256 MiB: the working set must show it.
    let mut buf = vec![0u8; 256 * 1024 * 1024];
    for page in buf.chunks_mut(4096) {
        page[0] = 1;
    }
    let rss1 = common::process::rss_mb();
    println!("after 256 MiB touched: rss {rss1:.1} MB");
    assert!(rss1 >= rss0 + 200.0, "rss {rss0} -> {rss1}");
    assert_eq!(std::hint::black_box(&buf).len(), 256 * 1024 * 1024);
    drop(buf);

    // Burn CPU for up to 10 s until the (coarse) process clock moves; Windows only.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut acc = 0u64;
    while common::process::cpu_time_s() <= cpu0 && Instant::now() < deadline {
        for i in 0..5_000_000u64 {
            acc = std::hint::black_box(acc.wrapping_add(i * i));
        }
        if !cfg!(windows) {
            break;
        }
    }
    let cpu1 = common::process::cpu_time_s();
    println!("after busy loop: cpu {cpu1:.3} s (acc {acc})");
    if cfg!(windows) {
        assert!(cpu1 > cpu0, "cpu {cpu0} -> {cpu1}");
    } else {
        assert_eq!(cpu1, 0.0);
    }
}
