//! `prompt_eval_ui::host::LiveHost` (the live `EvalHost` adapter of `!eval`): the real `Backends`
//! over a fake spawn, the real `SessionStore` and `Eval` store in a temp data dir, the real
//! `Rules` and `JobProcs`. Each forwarding method runs once and its effect is read back. No real
//! CLI; the tree kill only ever sees a pid that does not exist; the llama.cpp snapshot talks to a
//! local stub HTTP server on a loopback port, never a real llama server.

use crate::models_fake;

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::thread::JoinHandle;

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
use serde_json::{Value, json};

const CID: u64 = 92;
const JOB: &str = "eval-job-1";
/// A pid no process owns: the tree kill finds an empty census and touches nothing real.
const NO_SUCH_PID: u32 = 0xFFFF_FFF0;
const LAN: &str = "http://127.0.0.1:18080/v1";

const PROFILES: &str = "[provider_deepseek]\nbase_url = \"https://api.deepseek.com\"\napi_key = \"sk-test\"\n\n[provider_lan]\nbase_url = \"http://127.0.0.1:18080/v1\"\n\n[profile_deepseek]\nprovider = \"deepseek\"\nmodel = \"deepseek-v4-flash\"\n\n[profile_box]\nprovider = \"lan\"\nmodel = \"default\"\n";

struct FakeAccounts;

impl AccountEnv for FakeAccounts {
    fn env_for(&self, dir: &str) -> Vec<(String, String)> {
        vec![("CLAUDE_CONFIG_DIR".into(), dir.into())]
    }
    fn account_label(&self, dir: &str) -> String {
        dir.into()
    }
}

struct Rig {
    host: LiveHost,
    sessions: Arc<SessionStore>,
    procs: Arc<JobProcs>,
    store: Arc<Eval>,
    threads: Arc<models_fake::FakeThreads>,
    data: std::path::PathBuf,
    _models_tmp: crate::scratch::Scratch,
    _tmp: tempfile::TempDir,
}

fn harness_ok(text: &str) -> String {
    [
        json!({"type": "start", "agentId": "base3", "messageHistoryLength": 0}),
        json!({"type": "run_result", "sessionId": "main", "output": {"type": "text", "text": text}}),
    ]
    .map(|v| v.to_string())
    .join("\n")
}

/// The live host over real `Backends` whose every spawn answers `stdout`.
fn rig(stdout: &str) -> Rig {
    // Log fields run only for an enabled event: the host's tracing lines count as code.
    crate::fake::log_sink();
    let tmp = tempfile::tempdir().unwrap();
    let mut e = models_fake::blank();
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), "claude", db));
    let procs = Arc::new(JobProcs::default());
    let config = tmp.path().join("config.toml");
    fs::write(&config, PROFILES).unwrap();
    e.models.profiles = Some(bot::profiles::Profiles::new(&config, ""));
    let threads = e.threads.clone();
    let models: Arc<Models> = Arc::new(e.models);
    let canned = RunOutput {
        code: Some(0),
        stdout: stdout.into(),
        stderr: "warn: slow".into(),
        end: RunEnd::Exited,
    };
    let spawn: Arc<Spawn> = Arc::new(move |_spec, _procs, hooks| {
        hooks.on_spawn(4321, Path::new("claude.cmd"));
        Ok(canned.clone())
    });
    let map: HashMap<String, String> = [("DEEPSEEK_API_KEY".to_string(), "sk-test".to_string())]
        .into_iter()
        .collect();
    let rules = Arc::new(Rules::new(
        tmp.path().into(),
        tmp.path().join("home"),
        false,
        "",
        "be strict",
    ));
    let deps = Deps {
        settings: Arc::new(common::config::load(&config, move |k| map.get(k).cloned()).unwrap()),
        sessions: sessions.clone(),
        models: models.clone(),
        accounts: Arc::new(FakeAccounts),
        rules: rules.clone(),
        procs: procs.clone(),
        phases: Arc::new(JobPhases::new()),
        snapshots: Arc::new(Snapshots::default()),
        pending: Arc::new(Pending::new(
            common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
        )),
        exe: tmp.path().join("saengharness.exe"),
        home: tmp.path().join("home"),
        ctx_db: tmp.path().join("ctx.db"),
        lounge_url: "http://127.0.0.1:8766/api/lounge".into(),
        spawn,
        memory: None,
        inject: None,
        feed: None,
    };
    let store = Arc::new(Eval::new(
        common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
        models.clone(),
    ));
    Rig {
        host: LiveHost {
            backend: Arc::new(Backends::new(deps)),
            sessions: sessions.clone(),
            models,
            rules,
            procs: procs.clone(),
            store: store.clone(),
            http: reqwest::Client::new(),
        },
        sessions,
        procs,
        store,
        threads,
        data: tmp.path().to_path_buf(),
        _models_tmp: e.tmp,
        _tmp: tmp,
    }
}

// ---- forwarding to the real backend, sessions and rules ----

#[test]
fn run_forwards_the_prompt_to_a_real_backend_turn_and_wraps_the_reply_in_ok() {
    let r = rig(&harness_ok("เสร็จแล้ว"));
    let reply = r.host.run("anvil", "build a red circle", CID, JOB);
    assert_eq!(reply.unwrap(), "เสร็จแล้ว");
}

#[test]
fn run_of_a_retired_backend_is_still_ok_with_the_refusal_text() {
    let r = rig("");
    let reply = r.host.run("copilot", "hi", CID, JOB).unwrap();
    assert!(
        reply.starts_with("❌ backend `copilot` ถูกถอดออก"),
        "{reply}"
    );
}

#[test]
fn take_job_logs_hands_over_an_eval_jobs_raw_cli_output_once() {
    let r = rig(&harness_ok("ok"));
    r.host.run("anvil", "p", CID, JOB).unwrap();
    let (stdout, stderr) = r.host.take_job_logs(JOB).expect("eval job logs kept");
    assert!(stdout.contains("run_result"), "{stdout}");
    assert_eq!(stderr, "warn: slow");
    assert!(r.host.take_job_logs(JOB).is_none(), "emptied by the take");
}

#[test]
fn take_job_logs_of_a_non_eval_job_is_none() {
    let r = rig(&harness_ok("ok"));
    r.host.run("anvil", "p", CID, "work-job-9").unwrap();
    assert!(r.host.take_job_logs("work-job-9").is_none());
}

#[test]
fn prepare_session_creates_the_thread_dir_and_session_dir_names_it() {
    let r = rig("");
    let dir = r.host.prepare_session(CID).unwrap();
    assert_eq!(dir, r.host.session_dir(CID));
    assert_eq!(dir, r.sessions.dir(CID));
    assert!(dir.is_dir());
    assert!(dir.join(".gitignore").is_file());
}

#[test]
fn prepare_session_error_is_the_thai_text_the_caller_shows() {
    let r = rig("");
    // A file where the session dir must go: create_dir_all fails.
    fs::create_dir_all(r.sessions.dir(CID).parent().unwrap()).unwrap();
    fs::write(r.sessions.dir(CID), "not a dir").unwrap();
    let err = r.host.prepare_session(CID).unwrap_err();
    assert!(
        err.starts_with("❌ เกิดข้อผิดพลาดขณะสร้างโฟลเดอร์เซสชัน"),
        "{err}"
    );
}

#[test]
fn set_repo_saves_the_pending_repo_of_the_thread() {
    let r = rig("");
    r.host.set_repo(CID, Path::new("C:/repos/shop"));
    assert_eq!(
        r.sessions.load_pending_repo(CID).as_deref(),
        Some("C:/repos/shop")
    );
}

#[test]
fn rules_section_carries_the_eval_text_its_route_and_its_sha1() {
    let r = rig("");
    let (section, via, sha) = r.host.rules_section("agy");
    assert_eq!(section, "### Evaluation rules\n\nbe strict");
    assert_eq!(via.as_deref(), Some("prime"), "sync gate off");
    assert_eq!(
        sha.as_deref(),
        Some(
            sha1_smol::Sha1::from(b"be strict".as_slice())
                .digest()
                .to_string()
                .as_str()
        )
    );
}

#[test]
fn rules_section_without_eval_text_is_empty_and_has_no_sha() {
    let mut r = rig("");
    r.host.rules = Arc::new(Rules::new(
        r.data.clone(),
        r.data.join("home"),
        false,
        "",
        "",
    ));
    assert_eq!(r.host.rules_section("agy"), (String::new(), None, None));
}

#[test]
fn rules_section_adds_global_file_when_the_sync_wrote_it() {
    let mut r = rig("");
    r.host.rules = Arc::new(Rules::new(
        r.data.clone(),
        r.data.join("home"),
        true,
        "global payload",
        "be strict",
    ));
    let (_, via, _) = r.host.rules_section("agy");
    assert_eq!(via.as_deref(), Some("prime+global_file"));
    let global = fs::read_to_string(r.data.join("home/.gemini/GEMINI.md")).unwrap();
    assert!(global.contains("global payload"), "{global}");
}

// ---- thread picks ----

#[test]
fn apply_pick_writes_an_offered_model_and_pins_the_local_ctx_profile() {
    let r = rig("");
    r.host.apply_pick(
        CID,
        "agy",
        Some("gemini-3.8-flash"),
        Some("high"),
        Some("80K"),
    );
    assert_eq!(
        r.threads.file(CID, "model").as_deref(),
        Some("gemini-3.8-flash")
    );
    assert_eq!(r.threads.file(CID, "effort").as_deref(), Some("high"));
    assert_eq!(r.sessions.get_local_ctx(CID).map(|p| p.name), Some("80K"));
}

#[test]
fn apply_pick_clears_a_pick_the_backend_does_not_offer() {
    let r = rig("");
    r.threads.raw_write(CID, "model", "stale");
    r.host
        .apply_pick(CID, "agy", Some("opus"), Some("high"), None);
    assert_eq!(r.threads.file(CID, "model"), None);
    assert_eq!(r.threads.file(CID, "effort"), None);
}

#[test]
fn apply_pick_with_no_local_ctx_clears_the_pin() {
    let r = rig("");
    assert!(r.sessions.set_local_ctx(CID, Some("128K")));
    r.host.apply_pick(CID, "agy", None, None, None);
    assert!(r.sessions.get_local_ctx(CID).is_none());
}

#[test]
fn apply_pick_with_an_unknown_local_ctx_keeps_the_previous_pin() {
    let r = rig("");
    assert!(r.sessions.set_local_ctx(CID, Some("128K")));
    r.host.apply_pick(CID, "agy", None, None, Some("999K"));
    assert_eq!(
        r.sessions.get_local_ctx(CID).map(|p| p.name),
        Some("128K"),
        "refused profile leaves the old pin"
    );
}

// ---- local url ----

#[test]
fn local_url_is_the_base_url_of_a_local_profile_only() {
    let r = rig("");
    assert_eq!(r.host.local_url("anvil:box").as_deref(), Some(LAN));
    assert_eq!(r.host.local_url("anvil:deepseek"), None);
    assert_eq!(r.host.local_url("claude"), None);
}

// ---- job kill ----

#[test]
fn kill_job_marks_the_registered_job_owner_killed_and_leaves_others_alone() {
    let r = rig("");
    r.procs.children.set_job(JOB, NO_SUCH_PID);
    r.procs.children.set_job("other-job", NO_SUCH_PID);
    assert!(!r.procs.is_owner_killed(JOB));
    r.host.kill_job(JOB);
    assert!(r.procs.is_owner_killed(JOB), "marked before the tree kill");
    assert!(!r.procs.is_owner_killed("other-job"));
}

#[test]
fn kill_job_without_a_registered_pid_marks_nothing() {
    let r = rig("");
    r.host.kill_job("never-spawned");
    assert!(!r.procs.is_owner_killed("never-spawned"));
}

// ---- eval-run storage ----

#[test]
fn store_run_writes_the_record_into_the_eval_runs_table() {
    let r = rig("");
    let record = json!({"run_dir": "runs/a", "prompt": "red-circle", "score": 80});
    r.host.store_run(&record).unwrap();
    let runs = r.store.runs();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].0, "runs/a");
    assert_eq!(runs[0].1["score"], 80);
}

#[test]
fn store_run_without_a_run_dir_is_refused_and_stores_nothing() {
    let r = rig("");
    let err = r.host.store_run(&json!({"prompt": "x"})).unwrap_err();
    assert_eq!(err, "record has no run_dir");
    assert!(r.store.runs().is_empty());
}

#[test]
fn store_run_surfaces_the_database_error_text() {
    let r = rig("");
    // Dropping the table makes the INSERT fail inside the real sqlite.
    let conn = rusqlite::Connection::open(r.data.join("bot.db")).unwrap();
    conn.execute("DROP TABLE eval_runs", []).unwrap();
    let err = r
        .host
        .store_run(&json!({"run_dir": "runs/a", "prompt": "p"}))
        .unwrap_err();
    assert!(err.contains("eval_runs"), "{err}");
}

// ---- llama.cpp /v1/models snapshot against a local stub server ----

/// A one-shot loopback HTTP server: answers the first request with `status` and `body`
/// (advertising `claimed_len` bytes, to cut a body short) and returns the request line.
fn stub(status: &str, body: &str, claimed_len: usize) -> (String, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {claimed_len}\r\nConnection: close\r\n\r\n{body}"
    );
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
        sock.write_all(reply.as_bytes()).unwrap();
        String::from_utf8_lossy(&seen)
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned()
    });
    (base, handle)
}

fn ok_stub(body: &Value) -> (String, JoinHandle<String>) {
    let text = body.to_string();
    stub("200 OK", &text, text.len())
}

#[test]
fn llamacpp_models_returns_the_models_object_from_a_throwaway_runtime() {
    let r = rig("");
    let body = json!({"data": [{"id": "qwen3-coder", "meta": {"n_ctx_train": 262144}}]});
    let (base, request) = ok_stub(&body);
    // No ambient runtime on this plain test thread: the host builds its own.
    assert_eq!(r.host.llamacpp_models(&base), Some(body));
    assert_eq!(request.join().unwrap(), "GET /v1/models HTTP/1.1");
}

#[test]
fn llamacpp_models_strips_the_v1_a_profile_base_url_carries() {
    let r = rig("");
    let (base, request) = ok_stub(&json!({"data": []}));
    let snapshot = r.host.llamacpp_models(&format!("  {base}/v1/ "));
    assert_eq!(snapshot, Some(json!({"data": []})));
    assert_eq!(
        request.join().unwrap(),
        "GET /v1/models HTTP/1.1",
        "one /v1, not two"
    );
}

#[test]
fn llamacpp_models_borrows_the_ambient_runtime_when_there_is_one() {
    let r = rig("");
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let body = json!({"data": [{"id": "m"}]});
    let (base, request) = ok_stub(&body);
    let _entered = rt.enter();
    // The host is called from a blocking thread of the bot runtime: a handle is current here.
    assert_eq!(r.host.llamacpp_models(&base), Some(body));
    assert_eq!(request.join().unwrap(), "GET /v1/models HTTP/1.1");
}

#[test]
fn llamacpp_models_of_a_blank_base_url_is_none_without_any_request() {
    let r = rig("");
    assert_eq!(r.host.llamacpp_models("  "), None);
    assert_eq!(r.host.llamacpp_models("/v1/"), None);
}

#[test]
fn llamacpp_models_of_a_server_that_is_down_is_none() {
    let r = rig("");
    // Bind then drop: the port is closed, the connect is refused at once.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    assert_eq!(
        r.host.llamacpp_models(&format!("http://127.0.0.1:{port}")),
        None
    );
}

#[test]
fn llamacpp_models_of_a_non_200_reply_is_none() {
    let r = rig("");
    let (base, request) = stub("503 Service Unavailable", "{\"data\":[]}", 11);
    assert_eq!(r.host.llamacpp_models(&base), None);
    request.join().unwrap();
}

#[test]
fn llamacpp_models_of_a_body_that_is_not_a_json_object_is_none() {
    let r = rig("");
    for body in ["[1,2]", "not json", "\"text\""] {
        let (base, request) = stub("200 OK", body, body.len());
        assert_eq!(r.host.llamacpp_models(&base), None, "{body}");
        request.join().unwrap();
    }
}

#[test]
fn llamacpp_models_of_a_body_cut_short_is_none() {
    let r = rig("");
    // Claims 500 bytes, sends 12, then closes: the body read fails.
    let (base, request) = stub("200 OK", "{\"data\":[1]", 500);
    assert_eq!(r.host.llamacpp_models(&base), None);
    request.join().unwrap();
}
