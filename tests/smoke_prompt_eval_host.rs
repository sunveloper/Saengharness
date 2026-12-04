//! Live smoke S11.73 (docs/smoke-checks.md): the live `!eval` host (`prompt_eval_ui::host::LiveHost`)
//! on real pieces. Real `SessionStore` (temp dir + sqlite), real `Eval` store, real `Rules`, real
//! `JobProcs`, real `Backends` (only the CLI spawn is scripted, so no API key and no network), a
//! loopback stub standing in for the llama.cpp `/v1/models` endpoint, and a REAL process tree:
//! a `cmd.exe /C ping` child registered as the job's pid, killed through `LiveHost::kill_job`
//! (`kill_jobs` + `kill_process_tree`); the census proves the shell and its `ping.exe` are gone.
//! No Discord. Run: `cargo test --test all smoke_prompt_eval_host:: -- --ignored --nocapture`.

use crate::models_fake;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::backends::{AccountEnv, Backends, Deps, Spawn};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::model_resolve::Models;
use bot::prompt_eval::{Eval, EvalHost};
use bot::prompt_eval_ui::host::LiveHost;
use bot::runner::{RunEnd, RunOutput};
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::process::{
    ConsoleMode, Program, ProgramInputs, SpawnSpec, process_snapshot, std_command, tree_pids,
};

const CID: u64 = 5173;
const JOB: &str = "eval-smoke-s11-73";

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

/// One loopback HTTP answer standing in for llama-server `/v1/models`; returns the base url.
fn llama_stub(body: String) -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut seen = Vec::new();
        let mut buf = [0u8; 1024];
        while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = sock.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            seen.extend_from_slice(&buf[..n]);
        }
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(reply.as_bytes()).unwrap();
        String::from_utf8_lossy(&seen)
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned()
    });
    (base, handle)
}

#[test]
#[ignore = "live: real session files + sqlite + loopback HTTP + a real process-tree kill; run with --ignored"]
fn live_eval_host_runs_stores_snapshots_and_kills_a_real_tree() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("bot.db");
    let db = || common::store::open(&db_path, &[bot::MIGRATIONS]).unwrap();
    let settings = common::config::load(&tmp.path().join("config.toml"), |_| None).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), "claude", db()));
    let procs = Arc::new(JobProcs::default());
    let e = models_fake::blank();
    let threads = e.threads.clone();
    let models: Arc<Models> = Arc::new(e.models);
    // The scripted CLI: one agy stream answers the agy turn.
    let stream = [
        serde_json::json!({"event": "init", "conversation_id": "conv-1"}),
        serde_json::json!({"event": "result", "result": {"conversation_id": "conv-1",
            "status": "SUCCESS", "response": "drew a red circle"}}),
    ]
    .map(|v| v.to_string())
    .join("\n");
    let spawn: Arc<Spawn> = Arc::new(move |_spec, _procs, hooks| {
        hooks.on_spawn(4321, Path::new("claude.cmd"));
        Ok(RunOutput {
            code: Some(0),
            stdout: stream.clone(),
            stderr: "cli-stderr".into(),
            end: RunEnd::Exited,
        })
    });
    let rules = Arc::new(Rules::new(
        tmp.path().into(),
        tmp.path().join("home"),
        false,
        "",
        "be strict",
    ));
    let backends = Arc::new(Backends::new(Deps {
        settings: Arc::new(settings),
        sessions: sessions.clone(),
        models: models.clone(),
        accounts: Arc::new(NoAccounts),
        rules: rules.clone(),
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
    let store = Arc::new(Eval::new(db(), models.clone()));
    let host = LiveHost {
        backend: backends,
        sessions: sessions.clone(),
        models,
        rules,
        procs: procs.clone(),
        store: store.clone(),
        http: reqwest::Client::new(),
    };

    // prepare_session + set_repo + apply_pick: real dir, real pending_repo.txt / local_ctx.txt.
    let dir = host.prepare_session(CID).unwrap();
    assert_eq!(dir, host.session_dir(CID));
    assert!(dir.join(".gitignore").is_file());
    host.set_repo(CID, Path::new("C:/repos/shop"));
    assert_eq!(
        std::fs::read_to_string(dir.join("pending_repo.txt")).unwrap(),
        "C:/repos/shop"
    );
    host.apply_pick(
        CID,
        "agy",
        Some("gemini-3.8-flash"),
        Some("high"),
        Some("80K"),
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("local_ctx.txt"))
            .unwrap()
            .trim(),
        "80K"
    );
    assert_eq!(
        threads.file(CID, "model").as_deref(),
        Some("gemini-3.8-flash")
    );
    assert_eq!(
        host.rules_section("agy").0,
        "### Evaluation rules\n\nbe strict"
    );

    // run + take_job_logs: one scripted agy turn through the real Backends, then its raw logs.
    let eval_job = format!("eval-{JOB}");
    assert_eq!(
        host.run("agy", "draw a red circle", CID, &eval_job)
            .unwrap(),
        "drew a red circle"
    );
    let (stdout, stderr) = host.take_job_logs(&eval_job).expect("eval job logs");
    assert!(stdout.contains("conv-1"), "{stdout}");
    assert_eq!(stderr, "cli-stderr");

    // store_run: a real sqlite row, read back through a second connection.
    host.store_run(
        &serde_json::json!({"run_dir": "runs/red", "prompt": "red-circle", "score": 91}),
    )
    .unwrap();
    let rows = rusqlite::Connection::open(&db_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM eval_runs WHERE run_dir = 'runs/red'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap();
    assert_eq!(rows, 1);

    // llamacpp_models: real HTTP round trip to a loopback stub (never a llama server).
    let models_body = serde_json::json!({"data": [{"id": "qwen3-coder"}]});
    let (base, request) = llama_stub(models_body.to_string());
    assert_eq!(host.llamacpp_models(&base), Some(models_body));
    assert_eq!(request.join().unwrap(), "GET /v1/models HTTP/1.1");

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
        "S11.73: shell {root}, ping {ping_pid} killed via LiveHost::kill_job in {} ms total",
        started.elapsed().as_millis()
    );
    assert!(procs.is_owner_killed(JOB), "owner-kill mark set");
    assert!(!pid_alive(root), "shell {root} survived");
    assert!(!pid_alive(ping_pid), "ping {ping_pid} survived");
}
