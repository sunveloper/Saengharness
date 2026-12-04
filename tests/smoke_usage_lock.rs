//! Live smoke (docs/smoke-checks.md, docs/claude-accounts.md hang incident 2026-10-26): the
//! whole-bot hang replayed for real and shown fixed.
//! - `stuck_runtime_fetch_hits_its_deadline_and_never_blocks_callers`: the real
//!   `ReqwestUsageHttp` on a runtime whose only worker is blocked (nothing drives IO/timers, the
//!   incident's state) GETs the real `oauth/usage` endpoint with the `~/.claude` token (never
//!   printed); it must give up at its deadline (status 0) while `last_known` / `record_turn` on
//!   other threads answer at once. After the worker is free the same fetcher reaches the API
//!   (200, or 429 rate-limited: both are real answers).
//! - `stalled_runtime_writes_a_dump`: `runtime_watchdog::spawn` on a runtime blocked for 45 s
//!   writes a real minidump (`*-stall-*.dmp`) within `STALL_S` + `CHECK` + slack; `report` of a
//!   stall writes one through `write_dump`, which keeps the newest `KEEP_DUMPS`.
//!
//! Unverified: the ERROR line reaching the Discord webhook (its worker is a task on the stalled
//! runtime, so it posts only after recovery). Dumps hold tokens: written under a temp dir, deleted.
//! Run: `cargo test --test all smoke_usage_lock:: -- --ignored --nocapture`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use bot::claude::usage::{self, ReqwestUsageHttp, UsageFetcher};
use bot::runtime_watchdog::{self, CHECK, KEEP_DUMPS, STALL_S};
use serde_json::json;

fn home() -> PathBuf {
    PathBuf::from(
        std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .expect("USERPROFILE or HOME"),
    )
}

/// A runtime with one worker, blocked by a std sleep of `blocked`.
fn blocked_runtime(blocked: Duration) -> tokio::runtime::Runtime {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (tx, busy) = channel();
    rt.spawn(async move {
        tx.send(()).unwrap();
        std::thread::sleep(blocked);
    });
    busy.recv().unwrap();
    rt
}

#[test]
#[ignore]
fn stuck_runtime_fetch_hits_its_deadline_and_never_blocks_callers() {
    let dir = home().join(".claude");
    let token = usage::oauth_token(&dir.to_string_lossy()).expect("no oauth token in ~/.claude");
    let tmp = tempfile::tempdir().unwrap();
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let rt = blocked_runtime(Duration::from_secs(6));
    let fetcher = Arc::new(UsageFetcher::new(
        Arc::new(ReqwestUsageHttp {
            client: reqwest::Client::new(),
            rt: rt.handle().clone(),
            deadline: Duration::from_secs(2),
        }),
        conn,
        UsageFetcher::monotonic(),
    ));

    let started = Instant::now();
    let first = {
        let (f, t) = (fetcher.clone(), token.clone());
        std::thread::spawn(move || f.fetch_with(&t, true))
    };
    std::thread::sleep(Duration::from_millis(300));
    let (tx, rx) = channel();
    {
        let (f, t) = (fetcher.clone(), token.clone());
        std::thread::spawn(move || {
            let at = Instant::now();
            let windows =
                json!({"five_hour": {"utilization": 1.0, "resets_at": "2099-01-01T00:00:00Z"}});
            let recorded = f.record_turn(&t, &windows, usage::epoch_now());
            let known = f.last_known(&t).0.is_some();
            tx.send((recorded, known, at.elapsed())).unwrap();
        });
    }
    let (recorded, known, took) = rx
        .recv_timeout(Duration::from_secs(1))
        .expect("caller blocked behind the in-flight fetch");
    println!("record_turn + last_known during the stuck fetch: {took:?}");
    assert!(recorded && known);

    let err = first
        .join()
        .unwrap()
        .expect_err("a stuck runtime cannot have answered");
    let waited = started.elapsed();
    println!("stuck fetch: status={} after {waited:?}", err.status);
    assert_eq!(err.status, 0);
    assert!(waited < Duration::from_secs(5), "{waited:?}");

    std::thread::sleep(Duration::from_secs(5)); // the worker is free again
    let live = fetcher.fetch_with(&token, true);
    let status = live.as_ref().map_or_else(|e| e.status, |_| 200);
    println!("free runtime fetch: status={status}");
    assert!(status == 200 || status == 429, "status {status}");
    rt.shutdown_background();
}

fn stall_dumps(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|it| {
            it.filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.to_string_lossy().contains("-stall-"))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
#[ignore]
fn stalled_runtime_writes_a_dump() {
    let tmp = tempfile::tempdir().unwrap();

    // report(Stalled): a real dump via write_dump, older ones pruned to KEEP_DUMPS.
    let direct = tmp.path().join("direct");
    std::fs::create_dir_all(&direct).unwrap();
    for i in 0..KEEP_DUMPS {
        let old = direct.join(format!("saengharness-1-stall-2000010{i}-000000.dmp"));
        let f = std::fs::File::create(&old).unwrap();
        f.set_modified(
            std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(86_400 * (i as u64 + 1)),
        )
        .unwrap();
    }
    let stalled = Some(runtime_watchdog::Event::Stalled { stalled_s: 31 });
    let dump = runtime_watchdog::report(stalled, 0.0, &direct)
        .expect("a stall reports its dump")
        .unwrap();
    let size = std::fs::metadata(&dump).unwrap().len();
    println!("report: dump {} bytes", size);
    assert!(size > 1_000_000, "dump too small: {size}");
    let kept = stall_dumps(&direct);
    assert_eq!(kept.len(), KEEP_DUMPS);
    assert!(kept.contains(&dump));

    // spawn: a blocked runtime trips the watchdog, which writes its own dump.
    let watched = tmp.path().join("watched");
    let rt = blocked_runtime(Duration::from_secs(45));
    {
        let _ctx = rt.enter();
        runtime_watchdog::spawn(watched.clone());
    }
    let limit = Duration::from_secs_f64(STALL_S) + CHECK + Duration::from_secs(10);
    let started = Instant::now();
    while stall_dumps(&watched).is_empty() {
        assert!(started.elapsed() < limit, "no stall dump after {limit:?}");
        std::thread::sleep(Duration::from_secs(1));
    }
    println!("watchdog dump after {:?}", started.elapsed());
    rt.shutdown_background();
}
