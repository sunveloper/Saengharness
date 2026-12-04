//! Live smoke (docs/smoke-checks.md, docs/claude-accounts.md#resolver-which-account-a-new-thread-gets):
//! a pre-thread ping really runs on the spare when main is over its cap. Real `Accounts` on the
//! owner's real home (temp DB, so no stored state is touched), main forced over its 5h cap by the
//! payload hook, every spare at 10%; the real `Backends::ping_new_thread` with the real `env_for`
//! and `run_cli` (`--model haiku`). Asserts: the guard picks a spare (`MainOver`), the ping
//! answers, and the CLI wrote its session under `<spare>/projects/` and not under
//! `~/.claude/projects/` (project folder = the ping's own temp cwd `saengharness-ping-<cid>-<nanos>`).
//! Every `saengharness-ping-5125-*` project folder is removed after. Unverified: the guard's live usage fetch (payload hook stubbed).
//! Run: `cargo test --test all -- --ignored --exact smoke_account_switch::ping_runs_on_the_spare_when_main_is_over_its_cap --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use bot::backends::{Backends, Deps};
use bot::claude::account::{AccountHooks, AccountSettings, Accounts, Reason};
use bot::claude::profile::{BootDefaults, ProfileStore};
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

const CID: u64 = 5125;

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
#[ignore = "live: real claude CLI ping on the owner's spare account; run with --ignored"]
fn ping_runs_on_the_spare_when_main_is_over_its_cap() {
    let started = Instant::now();
    let home = PathBuf::from(
        std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .expect("home"),
    );
    let tmp = tempfile::tempdir().unwrap();
    let main = home.join(".claude").to_string_lossy().into_owned();
    let over = main.clone();
    let hooks = AccountHooks {
        payload: Arc::new(move |d: &str| {
            Some(if d == over {
                json!({"five_hour": {"utilization": 100.0}, "seven_day": {"utilization": 50.0}})
            } else {
                json!({"five_hour": {"utilization": 10.0}, "seven_day": {"utilization": 10.0}})
            })
        }),
        ..AccountHooks::default()
    };
    let acc = Arc::new(Accounts::new(
        home.clone(),
        AccountSettings::default(),
        common::store::open(&tmp.path().join("acc.db"), &[bot::MIGRATIONS]).unwrap(),
        hooks,
    ));
    let (spare, reason) = acc.choose_default();
    assert_eq!(reason, Reason::MainOver, "main over cap, a spare fits");
    assert_ne!(spare, main);
    println!("guard picked {} ({:?})", acc.account_label(&spare), reason);

    let map: HashMap<String, String> = [("CLAUDE_FLAGS", "--model haiku")]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
    let settings = config::load(&tmp.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), CLAUDE, db()));
    sessions.prepare(CID).unwrap();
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

    // The ping runs in its own temp cwd `saengharness-ping-<cid>-<nanos>`; the CLI names the project
    // folder after it. Only folders new since before the ping count.
    let needle = format!("saengharness-ping-{CID}-");
    let before: Vec<PathBuf> = [&spare, &main]
        .iter()
        .flat_map(|d| projects_with(Path::new(d), &needle))
        .collect();
    let reply = backends.ping_new_thread(CLAUDE, CID);
    println!("ping reply: {reply:?}");
    assert!(
        !bot::kill_job::is_error_result(&reply),
        "ping failed on the spare: {reply}"
    );
    let new_in = |d: &str| -> Vec<PathBuf> {
        projects_with(Path::new(d), &needle)
            .into_iter()
            .filter(|p| !before.contains(p))
            .collect()
    };
    let (on_spare, on_main) = (new_in(&spare), new_in(&main));
    for dir in [&spare, &main]
        .iter()
        .flat_map(|d| projects_with(Path::new(d), &needle))
    {
        let _ = std::fs::remove_dir_all(dir);
    }
    assert!(
        !on_spare.is_empty(),
        "no session under {spare}/projects for *{needle}*"
    );
    assert!(on_main.is_empty(), "session landed on main: {on_main:?}");
    println!(
        "session on spare: {} {:.1}s",
        on_spare[0].display(),
        started.elapsed().as_secs_f64()
    );
}
