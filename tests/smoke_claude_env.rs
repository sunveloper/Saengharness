//! Live smoke S11.51 (docs/smoke-checks.md, docs/claude.md): the production claude turn env
//! (`backends/claude_env.rs`) around one real `claude -p` turn (`--model haiku`, the owner's
//! default login, no account dir touched by the bot). `Backends::run` with the real `run_cli`
//! and a temp data dir. Asserts: the reply holds the answer, the stored session id file is the
//! id the CLI reported (valid hex-and-dash), the session dir holds the MCP config the env wrote,
//! and the transcript-free fresh thread resumed nothing (`--resume` absent on the first spawn).
//! Unverified: a second (resume) turn (kept to one real call).
//! Run: `cargo test --test all smoke_claude_env:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bot::backends::{AccountEnv, Backends, Deps, SESSION_ID_FILE};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::model_resolve::CLAUDE;
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::config;

const CID: u64 = 5151;
const JOB: &str = "smoke-s11-51";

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
#[ignore = "live: one real claude CLI turn (haiku); run with --ignored"]
fn claude_turn_saves_the_session_id_and_writes_the_mcp_config() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let map: HashMap<String, String> = [("CLAUDE_FLAGS", "--model haiku")]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
    let settings = config::load(&tmp.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), CLAUDE, db()));
    let e = models_fake::blank();
    let argvs: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let spawn = {
        let argvs = argvs.clone();
        Arc::new(
            move |spec: bot::runner::RunSpec,
                  procs: &JobProcs,
                  hooks: &mut dyn bot::runner::RunHooks| {
                argvs.lock().unwrap().push(spec.args.clone());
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
    });

    let reply = backends.run(CLAUDE, "Reply with exactly: OK", CID, JOB);
    println!("reply: {reply:?}");
    assert!(reply.contains("OK"), "{reply}");
    let dir = sessions.dir(CID);
    let saved = std::fs::read_to_string(dir.join(SESSION_ID_FILE)).expect("session id saved");
    println!("saved session id: {}", saved.trim());
    assert!(
        !saved.trim().is_empty()
            && saved
                .trim()
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == '-'),
        "{saved:?}"
    );
    assert!(
        dir.join(bot::hooks::MCP_CONFIG_NAME).is_file(),
        "the env wrote the MCP config into the session dir"
    );
    let argvs = argvs.lock().unwrap();
    assert_eq!(argvs.len(), 1, "one real call");
    assert!(
        !argvs[0].iter().any(|a| a == "--resume"),
        "a fresh thread resumes nothing: {:?}",
        argvs[0]
    );
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}
