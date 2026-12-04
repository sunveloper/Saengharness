//! Live smoke S5.23 (docs/smoke-checks.md, docs/runner.md owner kill): `!kill` during a claude
//! rollover handoff. Turn 1 is a real claude CLI turn through `Backends::run` (the owner's default
//! claude login, `--model haiku`) that stores a session id and its prompt size. With
//! `CLAUDE_ROLLOVER_TOKENS=1` turn 2 must roll over: it first spawns the `--resume` handoff run;
//! as soon as that pid is registered, `kill_jobs_async` (what `!kill` and 💀 call) kills the job.
//! Asserts: the turn returns the owner-kill result, no seeded main run was spawned (no second
//! pid for the job), the stored session id and the rollover state are untouched (the next turn
//! retries the rollover), no process of the killed tree survives (pid census; nothing else is
//! touched). No Discord. Run: `cargo test --test all smoke_claude_rollover_kill:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::backends::{AccountEnv, Backends, Deps, SESSION_ID_FILE};
use bot::claude::rollover::{CLAUDE_STATE_FILE, load_state};
use bot::claude::stream::is_error_result;
use bot::job_phase::JobPhases;
use bot::kill_job::{JobProcs, kill_jobs_async, owner_killed_result};
use bot::model_resolve::CLAUDE;
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::config;
use common::process::{process_snapshot, surviving_pids, tree_pids};

const CID: u64 = 5123;
const JOB: &str = "smoke-s5-23";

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
#[ignore = "live: real claude CLI turn + real tree kill; run with --ignored"]
fn kill_during_the_claude_handoff_starts_no_seeded_run() {
    let tmp = tempfile::tempdir().unwrap();
    let map: HashMap<String, String> = [
        ("CLAUDE_ROLLOVER_TOKENS", "1"),
        ("CLAUDE_FLAGS", "--model haiku"),
    ]
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .into();
    let settings = config::load(&tmp.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), CLAUDE, db()));
    let procs = Arc::new(JobProcs::default());
    let e = models_fake::blank();
    let backends = Arc::new(Backends::new(Deps {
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
        procs: procs.clone(),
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
    }));

    let started = Instant::now();
    let first = backends.run(CLAUDE, "Reply with exactly: OK", CID, "smoke-s5-23-a");
    let id_file = sessions.dir(CID).join(SESSION_ID_FILE);
    let state_file = sessions.dir(CID).join(CLAUDE_STATE_FILE);
    let id = std::fs::read_to_string(&id_file).unwrap_or_default();
    let state = load_state(&state_file);
    println!(
        "turn 1 in {} ms: {first:?}, session {}, prefix {:?}",
        started.elapsed().as_millis(),
        id.trim(),
        state.prefix_tokens
    );
    assert!(!is_error_result(&first), "turn 1 failed: {first}");
    assert!(!id.trim().is_empty(), "turn 1 stored no session id");
    assert!(
        state.prefix_tokens.is_some_and(|p| p >= 1),
        "turn 1 stored no prompt size: {state:?}"
    );

    let turn2 = Instant::now();
    let worker = {
        let backends = backends.clone();
        std::thread::spawn(move || backends.run(CLAUDE, "Reply with exactly: TWO", CID, JOB))
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    let (root, tree) = loop {
        if worker.is_finished() {
            panic!("turn 2 ended before the kill: {:?}", worker.join());
        }
        assert!(Instant::now() < deadline, "no handoff pid within 60 s");
        std::thread::sleep(Duration::from_millis(50));
        if let Some(root) = procs.children.job_pid(JOB) {
            break (root, tree_pids(&process_snapshot(), root));
        }
    };
    println!(
        "handoff pid {root} after {} ms, tree {} pids",
        turn2.elapsed().as_millis(),
        tree.len()
    );

    let kill_at = Instant::now();
    let report = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(kill_jobs_async(procs.clone(), vec![JOB.into()], vec![]));
    // Any later pid for the job would be the seeded main run.
    let mut later = None;
    while !worker.is_finished() {
        if let Some(pid) = procs.children.job_pid(JOB).filter(|p| *p != root) {
            later = Some(pid);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let reply = worker.join().unwrap();
    println!(
        "kill report {report:?}, turn back {} ms after the kill, reply: {reply}",
        kill_at.elapsed().as_millis()
    );
    assert_eq!(report.killed.len(), 1, "{report:?}");
    assert_eq!(reply, owner_killed_result());
    assert_eq!(later, None, "a seeded main run was spawned after the kill");
    assert!(procs.pop_owner_killed(JOB));
    assert_eq!(
        std::fs::read_to_string(&id_file).unwrap_or_default(),
        id,
        "the session id must stay for the next turn's rollover"
    );
    assert_eq!(load_state(&state_file), state, "rollover state touched");
    let left = surviving_pids(&tree, &process_snapshot());
    assert!(left.is_empty(), "survivors of the handoff tree: {left:?}");
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}
