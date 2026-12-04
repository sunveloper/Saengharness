//! Live smoke S11.71 (docs/smoke-checks.md): the live `!work` host (`work::host::LiveHost`) on
//! real pieces. Real `SessionStore` (temp dir + sqlite), real `JobProcs`, real `Backends` (only
//! the CLI spawn is scripted, so no API key and no network), and a REAL process tree: a
//! `cmd.exe /C ping` child registered as the job's pid, killed through `LiveHost::kill_job`
//! (`kill_jobs` + `kill_process_tree`); the census proves the shell and its `ping.exe` are gone.
//! No Discord. Run: `cargo test --test all smoke_work_host:: -- --ignored --nocapture`.

use crate::models_fake;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::backends::{AccountEnv, Backends, Deps, Spawn};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::runner::{RunEnd, RunOutput};
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use bot::work::WorkHost;
use bot::work::host::LiveHost;
use common::process::{
    ConsoleMode, Program, ProgramInputs, SpawnSpec, process_snapshot, std_command, tree_pids,
};

const CID: u64 = 5171;
const JOB: &str = "smoke-s11-71";

struct NoAccounts;

impl AccountEnv for NoAccounts {
    fn env_for(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn account_label(&self, _dir: &str) -> String {
        String::new()
    }
}

fn pid_alive(pid: u32) -> bool {
    process_snapshot().iter().any(|e| e.pid == pid)
}

#[test]
#[ignore = "live: real session files + sqlite + a real process-tree kill; run with --ignored"]
fn live_work_host_runs_binds_and_kills_a_real_tree() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let settings = common::config::load(&tmp.path().join("config.toml"), |_| None).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), "claude", db()));
    let procs = Arc::new(JobProcs::default());
    let e = models_fake::blank();
    // The scripted CLI: a retired backend never reaches it, an agy turn gets one agy stream.
    let stream = [
        serde_json::json!({"event": "init", "conversation_id": "conv-1"}),
        serde_json::json!({"event": "result", "result": {"conversation_id": "conv-1",
            "status": "SUCCESS", "response": "done: card 42"}}),
    ]
    .map(|v| v.to_string())
    .join("\n");
    let spawn: Arc<Spawn> = Arc::new(move |_spec, _procs, hooks| {
        hooks.on_spawn(4321, Path::new("claude.cmd"));
        Ok(RunOutput {
            code: Some(0),
            stdout: stream.clone(),
            stderr: String::new(),
            end: RunEnd::Exited,
        })
    });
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
        exe: tmp.path().join("saengharness.exe"),
        home: tmp.path().join("home"),
        ctx_db: tmp.path().join("ctx.db"),
        lounge_url: String::new(),
        spawn,
        memory: None,
        inject: None,
        feed: None,
    }));
    let host = LiveHost {
        backend: backends,
        sessions: sessions.clone(),
        procs: procs.clone(),
        jobs: None,
    };

    // prepare_session + bind_thread: real dir, real backend.txt / pending_repo.txt.
    let dir = host.prepare_session(CID).unwrap();
    assert!(dir.join(".gitignore").is_file());
    host.bind_thread(CID, "agy", "C:/repos/shop");
    assert_eq!(
        std::fs::read_to_string(dir.join("backend.txt"))
            .unwrap()
            .trim(),
        "agy"
    );
    assert_eq!(
        sessions.load_pending_repo(CID).as_deref(),
        Some("C:/repos/shop")
    );

    // run: one scripted agy turn through the real Backends.
    let reply = host.run("agy", "implement card 42", CID, JOB);
    assert_eq!(reply, "done: card 42");

    // kill_job: a real cmd.exe + ping.exe tree registered under the job id.
    let inputs = ProgramInputs::default();
    let program = Program::RepoTestCommand("ping -n 30 -w 1000 127.0.0.1".into());
    let spec = SpawnSpec {
        program: &program,
        inputs: &inputs,
        args: Vec::new(),
        cwd: None,
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let mut child = std_command(&spec)
        .unwrap()
        .spawn()
        .expect("spawn cmd /C ping");
    let root = child.id();
    procs.children.set_job(JOB, root);
    let deadline = Instant::now() + Duration::from_secs(5);
    let ping_pid = loop {
        let snap = process_snapshot();
        let tree = tree_pids(&snap, root);
        if let Some(p) = snap
            .iter()
            .find(|p| p.pid != root && p.image == "ping.exe" && tree.contains(&p.pid))
        {
            break p.pid;
        }
        assert!(Instant::now() < deadline, "cmd.exe spawned no ping.exe");
        std::thread::sleep(Duration::from_millis(20));
    };
    host.kill_job(JOB);
    let _ = child.wait();
    println!(
        "S11.71: shell {root}, ping {ping_pid} killed via LiveHost::kill_job in {} ms total",
        started.elapsed().as_millis()
    );
    assert!(procs.is_owner_killed(JOB), "owner-kill mark set");
    assert!(!pid_alive(root), "shell {root} survived");
    assert!(!pid_alive(ping_pid), "ping {ping_pid} survived");
}
