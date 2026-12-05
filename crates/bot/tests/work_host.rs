//! `work::host::LiveHost` (the live `WorkHost` adapter of `!work`): the real `Backends` over a
//! fake spawn, the real `SessionStore` in a temp data dir and the real `JobProcs`. Each forwarding
//! method runs once and its effect is read back. No real CLI; the tree kill only ever sees a pid
//! that does not exist.

use crate::models_fake;

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use bot::backends::{AccountEnv, Backends, Deps, Spawn};
use bot::dispatch::Job;
use bot::dispatch::commands::JobControl;
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::runner::{RunEnd, RunOutput};
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use bot::work::WorkHost;
use bot::work::host::LiveHost;
use serde_json::json;
use tokio::sync::oneshot;

const CID: u64 = 91;
const JOB: &str = "work-job-1";
/// A pid no process owns: the tree kill finds an empty census and touches nothing real.
const NO_SUCH_PID: u32 = 0xFFFF_FFF0;

const PROFILES: &str = "[provider_deepseek]\nbase_url = \"https://api.deepseek.com\"\napi_key = \"sk-test\"\n\n[profile_deepseek]\nprovider = \"deepseek\"\nmodel = \"deepseek-v4-flash\"\n";

struct FakeAccounts;

impl AccountEnv for FakeAccounts {
    fn env_for(&self, dir: &str) -> Vec<(String, String)> {
        vec![("CLAUDE_CONFIG_DIR".into(), dir.into())]
    }
    fn account_label(&self, dir: &str) -> String {
        dir.into()
    }
}

/// What the fake spawn saw: (args, stdin).
type Seen = Arc<Mutex<Vec<(Vec<String>, Option<String>)>>>;

struct Rig {
    host: LiveHost,
    seen: Seen,
    sessions: Arc<SessionStore>,
    procs: Arc<JobProcs>,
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
    rig_with(stdout, None)
}

fn rig_with(stdout: &str, jobs: Option<Arc<dyn JobControl>>) -> Rig {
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
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let canned = RunOutput {
        code: Some(0),
        stdout: stdout.into(),
        stderr: String::new(),
        end: RunEnd::Exited,
    };
    let spawn: Arc<Spawn> = Arc::new(move |spec, _procs, hooks| {
        hooks.on_spawn(4321, Path::new("claude.cmd"));
        log.lock()
            .unwrap()
            .push((spec.args.clone(), spec.stdin.clone()));
        Ok(canned.clone())
    });
    let map: HashMap<String, String> = [("DEEPSEEK_API_KEY".to_string(), "sk-test".to_string())]
        .into_iter()
        .collect();
    let deps = Deps {
        settings: Arc::new(common::config::load(&config, move |k| map.get(k).cloned()).unwrap()),
        sessions: sessions.clone(),
        models: Arc::new(e.models),
        accounts: Arc::new(FakeAccounts),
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
    Rig {
        host: LiveHost {
            backend: Arc::new(Backends::new(deps)),
            sessions: sessions.clone(),
            procs: procs.clone(),
            jobs,
        },
        seen,
        sessions,
        procs,
        _models_tmp: e.tmp,
        _tmp: tmp,
    }
}

#[test]
fn run_forwards_the_prompt_to_a_real_backend_turn_and_returns_its_reply() {
    let r = rig(&harness_ok("แก้แล้ว"));
    let reply = r.host.run("anvil", "implement card 42", CID, JOB);
    assert_eq!(reply, "แก้แล้ว");
    let seen = r.seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "exactly one spawn");
    assert_eq!(&seen[0].0[..3], ["harness", "run", "--headless"]);
    assert_eq!(seen[0].1.as_deref(), Some("implement card 42"));
}

#[test]
fn run_of_a_retired_backend_returns_the_refusal_without_spawning() {
    let r = rig("");
    let reply = r.host.run("copilot", "hi", CID, JOB);
    assert!(
        reply.starts_with("❌ backend `copilot` ถูกถอดออก"),
        "{reply}"
    );
    assert!(r.seen.lock().unwrap().is_empty());
}

#[test]
fn prepare_session_creates_the_thread_dir_with_its_gitignore() {
    let r = rig("");
    let dir = r.host.prepare_session(CID).unwrap();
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
fn bind_thread_pins_the_backend_and_the_repo() {
    let r = rig("");
    r.host.prepare_session(CID).unwrap();
    assert_eq!(r.sessions.get_backend(CID), "claude", "the store default");
    r.host.bind_thread(CID, "agy", "C:/repos/shop");
    assert_eq!(r.sessions.get_backend(CID), "agy");
    assert_eq!(
        r.sessions.load_pending_repo(CID).as_deref(),
        Some("C:/repos/shop")
    );
}

#[test]
fn bind_thread_with_an_unknown_backend_keeps_the_old_one_but_still_binds_the_repo() {
    let r = rig("");
    r.host.prepare_session(CID).unwrap();
    r.host.bind_thread(CID, "no-such-backend", "C:/repos/shop");
    assert_eq!(r.sessions.get_backend(CID), "claude", "refused pin");
    assert_eq!(
        r.sessions.load_pending_repo(CID).as_deref(),
        Some("C:/repos/shop")
    );
}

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

/// The job runner as `LiveHost` sees it: it records the job and hands back a finished result.
#[derive(Default)]
struct FakeJobs {
    started: Mutex<Vec<(u64, String)>>,
    pinged: Mutex<Vec<(String, u64)>>,
}

impl JobControl for FakeJobs {
    fn running(&self, _channel: u64) -> Vec<String> {
        Vec::new()
    }
    fn cancel_pending(&self, _channel: u64) -> Vec<String> {
        Vec::new()
    }
    fn owner_spoke(&self, _channel: u64) -> bool {
        false
    }
    fn continue_on(&self, _channel: u64, _rounds: u32) {}
    fn continue_take(&self, _channel: u64) -> bool {
        false
    }
    fn backend(&self, _channel: u64) -> String {
        "claude".into()
    }
    fn set_backend(&self, _channel: u64, _backend: &str) -> bool {
        true
    }
    fn display_name(&self, backend: &str) -> String {
        backend.into()
    }
    fn clear_reset(&self, _channel: u64) {}
    fn repo(&self, _channel: u64) -> Option<String> {
        None
    }
    fn mute_carryover(&self, _repo: &str) -> bool {
        false
    }
    fn ping_new_thread(&self, backend: &str, channel: u64) -> String {
        self.pinged
            .lock()
            .unwrap()
            .push((backend.to_owned(), channel));
        format!("❌ {backend} down")
    }
    fn start_watched(&self, job: Job) -> Option<(String, oneshot::Receiver<(bool, String)>)> {
        self.started
            .lock()
            .unwrap()
            .push((job.channel.get(), job.prompt.clone()));
        let (tx, rx) = oneshot::channel();
        tx.send((false, "the job reply".to_owned())).ok()?;
        Some(("job-1".to_owned(), rx))
    }
}

#[test]
fn start_job_queues_the_prompt_as_a_job_in_the_card_thread() {
    let jobs = Arc::new(FakeJobs::default());
    let r = rig_with("", Some(jobs.clone()));
    let (id, mut done) = r
        .host
        .start_job(CID, "implement card 42")
        .expect("the turn is a job");
    assert_eq!(id, "job-1");
    assert_eq!(
        *jobs.started.lock().unwrap(),
        vec![(CID, "implement card 42".to_owned())]
    );
    assert_eq!(
        done.try_recv().expect("the result is waiting"),
        (false, "the job reply".to_owned())
    );
}

/// ROADMAP3 M2: the card thread's pre-open ping goes to the job runner (`JobControl::ping_new_thread`)
/// and its text comes back verbatim; without a runner the ping is `""` (ok), like the trait default.
#[test]
fn ping_new_thread_forwards_to_the_job_runner_and_is_ok_without_one() {
    let jobs = Arc::new(FakeJobs::default());
    let r = rig_with("", Some(jobs.clone()));
    assert_eq!(r.host.ping_new_thread("anvil", CID), "❌ anvil down");
    assert_eq!(
        *jobs.pinged.lock().unwrap(),
        vec![("anvil".to_owned(), CID)]
    );
    assert_eq!(rig("").host.ping_new_thread("anvil", CID), "");
}

#[test]
fn start_job_without_a_job_runner_falls_back_to_run() {
    let r = rig("");
    assert!(r.host.start_job(CID, "implement card 42").is_none());
}
