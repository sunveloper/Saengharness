//! Live smoke S11.55 (docs/smoke-checks.md, docs/agy.md): the production agy turn
//! (`backends/agy_turn.rs`) around real `agy` CLI turns (the owner's default login and model;
//! the token was valid when this was written). `Backends::run("agy", ..)` with the real
//! `run_cli` and a temp data dir. Asserts: turn 1 (fresh thread) answers, spawns without
//! `--conversation`, saves the id the CLI reported and books one ledger row with usage; turn 2
//! resumes that id; a `ping` runs in a throwaway dir (removed after) and leaves the thread's
//! saved conversation untouched. Three real calls, a few seconds each.
//! Unverified: stall retries and the transcript delivery path (they need a stuck CLI).
//! Run: `cargo test --test all smoke_agy_turn:: -- --ignored --nocapture`.

use crate::models_fake;

use std::sync::{Arc, Mutex};
use std::time::Instant;

use bot::backends::{AccountEnv, Backends, Deps};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::model_resolve::AGY;
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::config;

const CID: u64 = 5155;

struct NoAccounts;

impl AccountEnv for NoAccounts {
    fn env_for(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn account_label(&self, _dir: &str) -> String {
        String::new()
    }
}

#[test]
#[ignore = "live: three real agy CLI turns (owner's login); run with --ignored"]
fn agy_turn_saves_resumes_and_pings_in_a_throwaway_dir() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let settings = config::load(&tmp.path().join("config.toml"), |_| None).unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), AGY, db()));
    let ledger = Arc::new(bot::turn_usage::Ledger::new(
        db(),
        common::usage::pricing::PricingMap::default(),
    ));
    let e = models_fake::blank();
    type Spawned = Vec<(Vec<String>, std::path::PathBuf)>;
    let spawns: Arc<Mutex<Spawned>> = Arc::default();
    let spawn = {
        let spawns = spawns.clone();
        Arc::new(
            move |spec: bot::runner::RunSpec,
                  procs: &JobProcs,
                  hooks: &mut dyn bot::runner::RunHooks| {
                spawns
                    .lock()
                    .unwrap()
                    .push((spec.args.clone(), spec.cwd.clone()));
                run_cli(spec, procs, hooks)
            },
        )
    };
    let backends = Backends::new(Deps {
        settings: Arc::new(settings),
        sessions: sessions.clone(),
        models: Arc::new(e.models),
        accounts: Arc::new(NoAccounts),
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
        spawn,
        memory: None,
        inject: None,
        feed: None,
    })
    .with_ledger(ledger.clone());
    let conv_file = sessions.dir(CID).join(bot::agy::CONVERSATION_FILE);

    let reply = backends.run(AGY, "Reply with exactly: OK", CID, "smoke-s11-55-a");
    println!("turn 1: {reply:?}");
    assert!(reply.contains("OK"), "{reply}");
    let conv = std::fs::read_to_string(&conv_file).expect("conversation id saved");
    println!("saved conversation: {conv}");
    assert!(!conv.trim().is_empty());
    let rows = ledger.rows(0);
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert!(
        rows[0].tokens.input + rows[0].tokens.cache_read > 0,
        "{rows:#?}"
    );

    let reply = backends.run(AGY, "Reply with exactly: OK", CID, "smoke-s11-55-b");
    println!("turn 2: {reply:?}");
    assert!(reply.contains("OK"), "{reply}");

    let reply = backends.run(AGY, "ping", CID, "smoke-s11-55-c");
    println!("ping: {reply:?}");
    assert!(!reply.trim().is_empty());

    let spawns = spawns.lock().unwrap();
    assert_eq!(spawns.len(), 3, "three real calls");
    let resume = |args: &[String]| {
        args.iter()
            .position(|a| a == "--conversation")
            .and_then(|i| args.get(i + 1).cloned())
    };
    assert_eq!(resume(&spawns[0].0), None, "a fresh thread resumes nothing");
    assert_eq!(resume(&spawns[1].0).as_deref(), Some(conv.trim()));
    assert_eq!(spawns[1].1, sessions.dir(CID));
    assert_eq!(resume(&spawns[2].0), None, "a ping resumes nothing");
    assert_ne!(spawns[2].1, sessions.dir(CID), "a ping has its own dir");
    assert!(!spawns[2].1.exists(), "ping dir removed");
    assert_eq!(
        std::fs::read_to_string(&conv_file).unwrap().trim(),
        conv.trim(),
        "the ping leaves the thread's conversation alone"
    );
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}
