//! Live smoke (docs/smoke-checks.md, docs/claude-accounts.md#prune): stale profile pruning on
//! a temp home with the real `claude-account prepare` setup, never the owner's `~`. Profiles
//! `.claude-3` (empty token, 10 days old) and `.claude-4` (empty token, 2 days) are prepared from
//! a `.claude` holding `skills/keep.md`, so each links `skills` the way the panel does (a real
//! junction on Windows). `run_prune_loop` (boot tick) deletes `.claude-3` only; the junction
//! target `.claude/skills/keep.md` survives.
//! Unverified: the 24 h repeat; the installed bot pruning the owner's real profiles.
//! Run: `cargo test --test all -- --ignored --exact smoke_account_prune::the_boot_tick_prunes_a_stale_profile_and_keeps_shared_dirs --nocapture`.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use bot::claude::account::{AccountHooks, AccountSettings, Accounts, prepare, run_prune_loop};

fn profile(home: &Path, name: &str, days: u64) -> std::path::PathBuf {
    let dir = home.join(name);
    prepare(&home.join(".claude"), &dir, false).expect("prepare");
    let creds = dir.join(".credentials.json");
    std::fs::write(&creds, r#"{"claudeAiOauth":{"accessToken":""}}"#).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&creds)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(days * 86_400))
        .unwrap();
    dir
}

#[tokio::test]
#[ignore = "live: real prepare (junctions) on a temp home; run with --ignored"]
async fn the_boot_tick_prunes_a_stale_profile_and_keeps_shared_dirs() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let shared = home.join(".claude").join("skills");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("keep.md"), "x").unwrap();
    let stale = profile(&home, ".claude-3", 10);
    let fresh = profile(&home, ".claude-4", 2);
    assert!(stale.join("skills").join("keep.md").is_file(), "linked");
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let acc = Arc::new(Accounts::new(
        home.clone(),
        AccountSettings {
            prune_stale_days: 7,
            ..AccountSettings::default()
        },
        conn,
        AccountHooks::default(),
    ));
    let task = tokio::spawn(run_prune_loop(acc.clone()));
    let deadline = Instant::now() + Duration::from_secs(10);
    while stale.exists() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    task.abort();
    println!(
        "stale gone: {}, fresh kept: {}, shared kept: {}, dirs: {:?}",
        !stale.exists(),
        fresh.is_dir(),
        shared.join("keep.md").is_file(),
        acc.account_dirs()
    );
    assert!(!stale.exists(), "stale profile pruned");
    assert!(fresh.is_dir(), "2-day profile kept");
    assert!(shared.join("keep.md").is_file(), "junction target kept");
    assert_eq!(acc.account_dirs().len(), 2, ".claude + .claude-4");
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}
