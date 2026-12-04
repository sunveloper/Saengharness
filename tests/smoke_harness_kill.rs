//! Live smoke S5.7 (docs/smoke-checks.md): `!kill` mid harness turn. A real DeepSeek turn through
//! `Backends::run` with the real spawn (this build's `saengharness harness run`) writes a file, then
//! runs `sleep 120` through `run_terminal_command`; once that step's snapshot is on disk and the
//! sleep runs under the harness, `kill_jobs_async` (what `!kill` and 💀 call) kills the job.
//! Asserts: the turn returns the owner-kill result, no process of the harness tree captured
//! before the kill survives (by pid + census, nothing else is touched), and the session file
//! keeps the write step and ends with the interruption message. Needs `[provider_zai]` in
//! `.dev/config.toml` (`dev_keys::live_env` / `pin_live`). No Discord. Run:
//! `cargo test --test all smoke_harness_kill:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::backends::{ANVIL, AccountEnv, Backends, Deps};
use bot::job_phase::JobPhases;
use bot::kill_job::{JobProcs, kill_jobs_async, owner_killed_result};
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::config;
use common::config::keys::StrKey;
use common::process::{process_snapshot, surviving_pids, tree_pids};
use harness::run::INTERRUPTION_MESSAGE;

const CID: u64 = 5107;
const JOB: &str = "smoke-s5-7";
const KEY: StrKey = crate::dev_keys::DEEPSEEK;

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
#[ignore = "live: real z.ai GLM turn + real tree kill; run with --ignored"]
fn kill_mid_harness_turn_leaves_no_process_and_saves_the_interruption() {
    let key = crate::dev_keys::deepseek_key();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let map: HashMap<String, String> = [(KEY.to_string(), key.clone())].into();
    let settings = config::load(&tmp.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap();
    // M10.4b: turns run a profile; seed it from the old keys like boot does (boot always has
    // a config.toml; the temp dir has none yet).
    crate::dev_keys::write_flat(settings.config_file(), &key);
    bot::profiles::seed(settings.config_file(), &settings).unwrap();
    crate::dev_keys::pin_live(settings.config_file());
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), ANVIL, db()));
    sessions.save_pending_repo(CID, &repo.to_string_lossy());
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

    let prompt = "Do these two steps strictly one after the other, never in the same step. \
        Step 1: use write_file to create step1.txt containing `s5.7`. \
        Step 2: only after step 1 returned, use run_terminal_command to run exactly `sleep 120`. \
        Then reply DONE.";
    let started = Instant::now();
    let worker = {
        let backends = backends.clone();
        std::thread::spawn(move || backends.run(ANVIL, prompt, CID, JOB))
    };

    // Wait for: the harness pid, the write step's snapshot on disk, the sleep under the harness.
    let session = sessions.dir(CID).join("main.json");
    let deadline = Instant::now() + Duration::from_secs(120);
    let (root, tree) = loop {
        if worker.is_finished() {
            panic!("turn ended before the kill: {:?}", worker.join());
        }
        assert!(
            Instant::now() < deadline,
            "no sleep under the harness within 120 s"
        );
        std::thread::sleep(Duration::from_millis(250));
        let Some(root) = procs.children.job_pid(JOB) else {
            continue;
        };
        let saved = std::fs::read_to_string(&session).unwrap_or_default();
        if !saved.contains("step1.txt") || !repo.join("step1.txt").is_file() {
            continue;
        }
        let census = process_snapshot();
        let tree = tree_pids(&census, root);
        let sleeping = census
            .iter()
            .any(|p| tree.contains(&p.pid) && p.image == "sleep.exe");
        if sleeping {
            let images: Vec<_> = census
                .iter()
                .filter(|p| tree.contains(&p.pid))
                .map(|p| format!("{}:{}", p.pid, p.image))
                .collect();
            println!(
                "kill at {} ms, harness pid {root}, tree {images:?}",
                started.elapsed().as_millis()
            );
            break (root, tree);
        }
    };
    assert!(tree.contains(&root));

    let kill_at = Instant::now();
    let report = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(kill_jobs_async(procs.clone(), vec![JOB.into()], vec![]));
    let reply = worker.join().unwrap();
    println!(
        "kill report {report:?}, turn back {} ms after the kill, reply: {reply}",
        kill_at.elapsed().as_millis()
    );
    assert_eq!(report.killed.len(), 1, "{report:?}");
    assert!(
        !report.killed[0].contains("⚠️"),
        "tree kill not confirmed: {report:?}"
    );
    assert_eq!(reply, owner_killed_result());
    assert!(procs.pop_owner_killed(JOB));

    let left: HashSet<u32> = surviving_pids(&tree, &process_snapshot());
    assert!(left.is_empty(), "survivors of the harness tree: {left:?}");

    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&session).unwrap()).unwrap();
    let messages = saved["messages"].as_array().unwrap();
    let last = messages.last().unwrap().to_string();
    println!("session: {} messages, last {last}", messages.len());
    assert!(last.contains(INTERRUPTION_MESSAGE), "{last}");
    assert!(
        messages.iter().any(|m| m.to_string().contains("step1.txt")),
        "write step lost: {saved}"
    );
}
