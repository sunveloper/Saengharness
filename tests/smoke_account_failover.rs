//! Live smoke S9.30 (docs/smoke-checks.md, docs/claude-accounts.md "Thread failover"): a thread
//! pinned to main stops at main's cap, moves to the spare the owner picks on the limit card, and
//! returns home once main resets; its session follows both ways. Real `Accounts` on the owner's
//! real home (temp DB), payload hook stubbed (main normal, then over its 5h cap; every spare at
//! 10%), the real `session_id` hook over the temp `SessionStore`, the real `Backends::run` with
//! `run_cli` (`--model haiku`). Turn 1 on main stores a code word; main goes over cap; turn 2 is
//! refused with the limit text the card reads (owner 2026-11-04, gate C: no silent move, no CLI
//! call); the card pick = `move_to(spares[0])` (the click itself is S9.31); turn 3 asks for the
//! word on the spare (`--resume` of the copied `.jsonl`); main resets; turn 4 fails back home,
//! recalls the word and ends with the 🔙 notice. Every project folder of the temp cwd is removed.
//! Unverified: the live usage fetch (payload hook stubbed), a CLI that refuses the resume.
//! Run: `cargo test --test all -- --ignored --exact smoke_account_failover::a_capped_thread_moves_to_the_spare_and_keeps_its_session --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use bot::backends::{Backends, Deps, SESSION_ID_FILE};
use bot::claude::account::{AccountHooks, AccountSettings, Accounts};
use bot::claude::profile::{AccountSource, BootDefaults, ProfileStore};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::model_resolve::{CLAUDE, Models};
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::config;
use serde_json::json;

const CID: u64 = 5130;
const WORD: &str = "PINEAPPLE-5130";

/// Project folders under `<dir>/projects` whose name holds `needle` (the temp cwd's unique part).
fn projects_with(dir: &Path, needle: &str) -> Vec<PathBuf> {
    std::fs::read_dir(dir.join("projects"))
        .map(|it| {
            it.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .is_some_and(|n| n.to_string_lossy().contains(needle))
                })
                .collect()
        })
        .unwrap_or_default()
}

#[test]
#[ignore = "live: three real claude CLI turns (and one refused) on the owner's main and spare accounts; run with --ignored"]
fn a_capped_thread_moves_to_the_spare_and_keeps_its_session() {
    let started = Instant::now();
    let home = PathBuf::from(
        std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .expect("home"),
    );
    let tmp = tempfile::tempdir().unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), CLAUDE, db()));
    let main = home.join(".claude").to_string_lossy().into_owned();
    let capped = Arc::new(AtomicBool::new(false));
    let (over, cap) = (main.clone(), capped.clone());
    let sid = sessions.clone();
    let hooks = AccountHooks {
        payload: Arc::new(move |d: &str| {
            let five = if d == over && cap.load(Ordering::SeqCst) {
                100.0
            } else {
                10.0
            };
            Some(json!({"five_hour": {"utilization": five}, "seven_day": {"utilization": 10.0}}))
        }),
        session_id: Arc::new(move |cid| {
            let text = std::fs::read_to_string(sid.dir(cid).join(SESSION_ID_FILE)).ok()?;
            Some(text.trim().to_owned()).filter(|s| !s.is_empty())
        }),
        ..AccountHooks::default()
    };
    let acc = Arc::new(Accounts::new(
        home.clone(),
        AccountSettings::default(),
        common::store::open(&tmp.path().join("acc.db"), &[bot::MIGRATIONS]).unwrap(),
        hooks,
    ));

    let map: HashMap<String, String> = [("CLAUDE_FLAGS", "--model haiku")]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
    let settings = config::load(&tmp.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap();
    let e = models_fake::blank();
    let claude = Arc::new(ProfileStore::new(
        &tmp.path().join("profiles"),
        BootDefaults {
            model: String::new(),
            effort: "medium".into(),
        },
        acc.clone(),
    ));
    let backends = Backends::new(Deps {
        settings: Arc::new(settings),
        sessions: sessions.clone(),
        models: Arc::new(Models {
            threads: e.models.threads.clone(),
            claude,
            backends: Vec::new(),
            profiles: None,
        }),
        accounts: acc.clone(),
        rules: Arc::new(Rules::new(
            tmp.path().into(),
            tmp.path().join("home"),
            false,
            "",
            "",
        )),
        procs: Arc::new(JobProcs::default()),
        phases: Arc::new(JobPhases::new()),
        snapshots: Arc::new(Snapshots::default()),
        pending: Arc::new(Pending::new(db())),
        exe: env!("CARGO_BIN_EXE_saengharness").into(),
        home: tmp.path().join("home"),
        ctx_db: tmp.path().join("ctx.db"),
        lounge_url: String::new(),
        spawn: Arc::new(run_cli),
        memory: None,
        inject: None,
        feed: None,
    });

    let first = backends.run(
        CLAUDE,
        &format!("Remember this code word for later: {WORD}. Reply only: OK"),
        CID,
        "",
    );
    println!("turn 1: {first:?}");
    let pinned = AccountSource::thread_pin(acc.as_ref(), CID);
    capped.store(true, Ordering::SeqCst);
    let ask = "What was the code word I asked you to remember? Reply with the word only.";
    let refused = backends.run(CLAUDE, ask, CID, "");
    println!("turn 2: {refused:?}");
    let stayed = AccountSource::thread_pin(acc.as_ref(), CID);
    let spare = acc.spares(CID).into_iter().next();
    let picked = spare.as_deref().and_then(|s| acc.move_to(CID, s));
    let second = backends.run(CLAUDE, ask, CID, "");
    println!("turn 3: {second:?}");
    let moved = AccountSource::thread_pin(acc.as_ref(), CID);
    capped.store(false, Ordering::SeqCst);
    let third = backends.run(
        CLAUDE,
        "Say the code word once more. Reply with the word only.",
        CID,
        "",
    );
    println!("turn 4: {third:?}");
    let home_again = AccountSource::thread_pin(acc.as_ref(), CID);

    // The CLI names the project folder after the cwd `<tmp>/<cid>`; the temp dir's name is unique.
    let needle = tmp
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .trim_start_matches('.')
        .to_owned();
    // Turn 1 runs main with no `CLAUDE_CONFIG_DIR`; an inherited one (this test run from a
    // Claude session) put its transcript on the host's dir, so the copy found nothing.
    let on_main = projects_with(Path::new(&main), &needle).len();
    let mut dirs = vec![main.clone()];
    dirs.extend(moved.clone());
    for dir in dirs
        .iter()
        .flat_map(|d| projects_with(Path::new(d), &needle))
    {
        let _ = std::fs::remove_dir_all(dir);
    }

    assert!(
        !bot::kill_job::is_error_result(&first),
        "turn 1 failed: {first}"
    );
    assert_eq!(pinned.as_deref(), Some(main.as_str()), "turn 1 pinned main");
    assert!(on_main > 0, "turn 1 transcript not under main {main}");
    assert!(
        bot::claude::session_limit::is_session_limit_error(&refused),
        "turn 2 not refused with the card's limit text: {refused}"
    );
    assert_eq!(
        stayed.as_deref(),
        Some(main.as_str()),
        "turn 2 moved silently"
    );
    let picked = picked.expect("the card pick (move_to the best spare) refused");
    assert!(picked.resumed, "session file not copied");
    let moved = moved.expect("pin after the pick");
    assert_ne!(moved, main, "turn 3 stayed on the capped main");
    assert!(
        !bot::kill_job::is_error_result(&second),
        "turn 3 failed: {second}"
    );
    assert!(second.contains(WORD), "session not resumed: {second}");
    assert!(
        !bot::kill_job::is_error_result(&third),
        "turn 4 failed: {third}"
    );
    assert_eq!(
        home_again.as_deref(),
        Some(main.as_str()),
        "turn 4 went home"
    );
    assert!(third.contains(WORD), "failback lost the session: {third}");
    assert!(
        third.contains("🔙") && third.trim_end().ends_with("(ต่อ session เดิม)"),
        "no failback notice: {third}"
    );
    println!(
        "moved to {} {:.1}s",
        acc.account_label(&moved),
        started.elapsed().as_secs_f64()
    );
}
