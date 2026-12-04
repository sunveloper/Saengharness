//! The eval run loop against a scripted host: phases, stop, timeout, errors, arms,
//! tampering and calibration (docs/prompt-eval.md).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot::prompt_eval::run::{self, Ctx};
use bot::prompt_eval::{self as pe, Arm, Config, EvalHost, EvalState};
use serde_json::{Value, json};

const LOCAL_URL: &str = "http://127.0.0.1:18080/v1";

/// Distinct owner per test: the run registry is process-global.
fn owner() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(7_000);
    NEXT.fetch_add(1, Ordering::SeqCst)
}

#[derive(Clone, Copy, PartialEq)]
enum Task {
    Writes,
    Raises,
    Hangs,
}

struct Fake {
    owner: u64,
    root: PathBuf,
    task: Task,
    judge_reply: String,
    judge_tampers: bool,
    /// Phase suffix ("prime" / "task" / "judge") during which a stop is requested.
    stop_in: Option<&'static str>,
    jobs: Mutex<Vec<String>>,
    killed: Mutex<Vec<String>>,
    repos: Mutex<HashMap<u64, PathBuf>>,
    stored: Mutex<Vec<Value>>,
}

impl Fake {
    fn new(owner: u64, root: &Path) -> Self {
        Self {
            owner,
            root: root.to_path_buf(),
            task: Task::Writes,
            judge_reply:
                r#"{"score": 80, "breakdown": {"all": 80}, "issues": [], "verdict": "fine"}"#.into(),
            judge_tampers: false,
            stop_in: None,
            jobs: Mutex::default(),
            killed: Mutex::default(),
            repos: Mutex::default(),
            stored: Mutex::default(),
        }
    }
    fn jobs(&self) -> Vec<String> {
        self.jobs.lock().unwrap().clone()
    }
    fn ran(&self, suffix: &str) -> usize {
        self.jobs().iter().filter(|j| j.ends_with(suffix)).count()
    }
}

impl EvalHost for Fake {
    fn run(
        &self,
        _backend: &str,
        _prompt: &str,
        channel: u64,
        job: &str,
    ) -> Result<String, String> {
        self.jobs.lock().unwrap().push(job.to_string());
        let phase = job.rsplit('-').next().unwrap_or_default();
        if self.stop_in == Some(phase) {
            run::request_stop(self.owner);
        }
        let repo = self.repos.lock().unwrap().get(&channel).cloned();
        match phase {
            "prime" => Ok("READY".into()),
            "task" => match self.task {
                Task::Writes => {
                    let repo = repo.expect("set_repo before the task");
                    std::fs::write(repo.join("index.html"), "<html></html>\n").unwrap();
                    Ok("done".into())
                }
                Task::Raises => Err("boom".into()),
                Task::Hangs => {
                    while !self.killed.lock().unwrap().iter().any(|k| k == job) {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Ok("killed".into())
                }
            },
            _ => {
                if self.judge_tampers {
                    let target = self
                        .repos
                        .lock()
                        .unwrap()
                        .get(&pe::target_channel_id(self.owner))
                        .cloned();
                    let dir = target.unwrap_or_else(|| last_run_dir(&self.root));
                    std::fs::write(dir.join("judge-note.txt"), "x").unwrap();
                }
                Ok(self.judge_reply.clone())
            }
        }
    }
    fn prepare_session(&self, channel: u64) -> Result<PathBuf, String> {
        let dir = self.session_dir(channel);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(dir)
    }
    fn session_dir(&self, channel: u64) -> PathBuf {
        self.root.join("sessions").join(channel.to_string())
    }
    fn apply_pick(&self, _: u64, _: &str, _: Option<&str>, _: Option<&str>, _: Option<&str>) {}
    fn set_repo(&self, channel: u64, dir: &Path) {
        self.repos
            .lock()
            .unwrap()
            .insert(channel, dir.to_path_buf());
    }
    fn rules_section(&self, _backend: &str) -> (String, Option<String>, Option<String>) {
        (
            "### Evaluation rules\n- be good".into(),
            Some("prompt".into()),
            Some("abc".into()),
        )
    }
    fn kill_job(&self, job: &str) {
        self.killed.lock().unwrap().push(job.to_string());
    }
    fn take_job_logs(&self, _job: &str) -> Option<(String, String)> {
        None
    }
    fn local_url(&self, backend: &str) -> Option<String> {
        (backend == "anvil").then(|| LOCAL_URL.into())
    }
    fn llamacpp_models(&self, base_url: &str) -> Option<Value> {
        Some(json!({"data": [{"id": base_url}]}))
    }
    fn store_run(&self, record: &Value) -> Result<(), String> {
        self.stored.lock().unwrap().push(record.clone());
        Ok(())
    }
}

/// Newest run folder under `<root>/runs` (calibration has no target repo).
fn last_run_dir(root: &Path) -> PathBuf {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root.join("runs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    dirs.sort();
    dirs.pop().unwrap()
}

fn suite(root: &Path, names: &[&str]) -> PathBuf {
    let dir = root.join("suite");
    std::fs::create_dir_all(&dir).unwrap();
    for n in names {
        std::fs::write(dir.join(format!("{n}.md")), format!("Build {n}.")).unwrap();
    }
    dir
}

fn ctx(fake: Arc<Fake>, root: &Path) -> Ctx {
    let mut cfg = Config::new(&root.join("suite"), &root.join("runs"));
    cfg.target_timeout = Duration::from_millis(400);
    cfg.judge_timeout = Duration::from_secs(5);
    Ctx {
        owner: fake.owner,
        host: fake,
        cfg,
    }
}

fn setup(names: &[&str], tweak: impl FnOnce(&mut Fake)) -> (tempfile::TempDir, Arc<Fake>, Ctx) {
    let t = tempfile::tempdir().unwrap();
    suite(t.path(), names);
    let mut fake = Fake::new(owner(), t.path());
    tweak(&mut fake);
    let fake = Arc::new(fake);
    let c = ctx(fake.clone(), t.path());
    (t, fake, c)
}

fn result_json(record: &Value) -> Value {
    let dir = PathBuf::from(record["run_dir"].as_str().unwrap());
    serde_json::from_str(&std::fs::read_to_string(dir.join("result.json")).unwrap()).unwrap()
}

fn events(log: &[Value]) -> Vec<String> {
    log.iter()
        .map(|e| e["event"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_scored_prompt_runs_prime_task_judge_and_is_stored() {
    let (_t, fake, c) = setup(&["a"], |_| {});
    let mut log = Vec::new();
    let out = run::run_suite(&c, &EvalState::default(), None, &mut |e| {
        log.push(e.clone())
    });
    assert_eq!(out.error, None);
    assert!(!out.stopped);
    let r = &out.results[0];
    assert_eq!(
        (r["status"].as_str(), r["score"].as_i64()),
        (Some("ok"), Some(80))
    );
    assert_eq!(r["acknowledged"], true);
    assert_eq!(r["rules_via"], "prompt");
    assert_eq!(
        events(&log),
        ["prime", "task", "judge", "prompt_done", "suite_done"]
    );
    assert_eq!(result_json(r)["score"], 80);
    assert_eq!(fake.stored.lock().unwrap().len(), 1);
    // The default target runs a local profile here, so its server's model list is snapshotted.
    assert_eq!(r["llamacpp_models"]["data"][0]["id"], LOCAL_URL);
    assert!(!run::is_running(c.owner));
}

#[test]
fn stop_during_prime_skips_task_and_judge() {
    let (_t, fake, c) = setup(&["a", "b"], |f| f.stop_in = Some("prime"));
    let out = run::run_suite(&c, &EvalState::default(), None, &mut |_| {});
    assert!(out.stopped);
    assert_eq!(out.results.len(), 1);
    assert_eq!(out.results[0]["status"], pe::STATUS_STOPPED);
    assert_eq!((fake.ran("-task"), fake.ran("-judge")), (0, 0));
    assert_eq!(result_json(&out.results[0])["status"], pe::STATUS_STOPPED);
}

#[test]
fn stop_during_task_skips_the_judge() {
    let (_t, fake, c) = setup(&["a", "b"], |f| f.stop_in = Some("task"));
    let out = run::run_suite(&c, &EvalState::default(), None, &mut |_| {});
    assert!(out.stopped);
    assert_eq!(out.results[0]["status"], pe::STATUS_STOPPED);
    assert_eq!(out.results[0]["score"], Value::Null);
    assert_eq!((fake.ran("-task"), fake.ran("-judge")), (1, 0));
}

#[test]
fn stop_during_judge_keeps_the_score_and_starts_no_next_prompt() {
    let (_t, fake, c) = setup(&["a", "b"], |f| f.stop_in = Some("judge"));
    let mut log = Vec::new();
    let out = run::run_suite(&c, &EvalState::default(), None, &mut |e| {
        log.push(e.clone())
    });
    assert!(out.stopped);
    assert_eq!(out.results.len(), 1);
    assert_eq!(out.results[0]["score"], 80);
    assert_eq!(fake.ran("-prime"), 1);
    assert!(events(&log).contains(&"stopped".to_string()));
}

#[test]
fn a_hung_target_times_out_is_killed_and_never_judged() {
    let (_t, fake, c) = setup(&["a"], |f| f.task = Task::Hangs);
    let out = run::run_suite(&c, &EvalState::default(), None, &mut |_| {});
    let r = &out.results[0];
    assert_eq!(r["status"], pe::STATUS_TIMEOUT);
    assert!(
        r["forced_fail_reason"]
            .as_str()
            .unwrap()
            .contains("เกินเวลา")
    );
    assert!(
        fake.killed
            .lock()
            .unwrap()
            .iter()
            .any(|j| j.ends_with("-task"))
    );
    assert_eq!(fake.ran("-judge"), 0);
}

#[test]
fn a_raising_target_with_no_files_is_a_forced_fail() {
    let (_t, fake, c) = setup(&["a"], |f| f.task = Task::Raises);
    let out = run::run_suite(&c, &EvalState::default(), None, &mut |_| {});
    let r = &out.results[0];
    assert_eq!(r["status"], pe::STATUS_ERROR);
    assert!(
        r["target_reply"]
            .as_str()
            .unwrap()
            .contains("backend error: boom")
    );
    assert!(
        r["forced_fail_reason"]
            .as_str()
            .unwrap()
            .contains("target error")
    );
    assert_eq!(fake.ran("-judge"), 0);
}

#[test]
fn an_eval_error_becomes_an_error_row_and_the_run_finishes() {
    let (t, _fake, mut c) = setup(&["a", "b"], |_| {});
    let blocker = t.path().join("not-a-dir");
    std::fs::write(&blocker, "x").unwrap();
    c.cfg.runs_dir = blocker;
    let mut log = Vec::new();
    let out = run::run_suite(&c, &EvalState::default(), None, &mut |e| {
        log.push(e.clone())
    });
    assert_eq!(out.results.len(), 2);
    for r in &out.results {
        assert_eq!(r["status"], pe::STATUS_ERROR);
        assert!(r["error"].as_str().unwrap().contains("eval runs directory"));
    }
    assert_eq!(events(&log).last().unwrap(), "suite_done");
    assert!(!run::is_running(c.owner));
}

#[test]
fn a_judge_that_writes_into_the_run_folder_voids_the_score() {
    let (_t, _fake, c) = setup(&["a"], |f| f.judge_tampers = true);
    let out = run::run_suite(&c, &EvalState::default(), None, &mut |_| {});
    let r = &out.results[0];
    assert_eq!(r["status"], pe::STATUS_JUDGE_TAMPERED);
    assert_eq!(r["score"], Value::Null);
    assert_eq!(r["tampered_paths"], json!(["judge-note.txt"]));
}

#[test]
fn a_second_run_in_the_same_thread_is_refused() {
    let (_t, _fake, c) = setup(&["a"], |_| {});
    assert!(run::claim(c.owner, pe::MODE_SUITE, vec![], None));
    let out = run::run_suite(&c, &EvalState::default(), None, &mut |_| {});
    assert_eq!(out.error.as_deref(), Some(run::busy()));
    run::release(c.owner);
}

#[test]
fn a_panicking_card_callback_does_not_kill_the_run() {
    let (_t, _fake, c) = setup(&["a"], |_| {});
    let out = run::run_suite(&c, &EvalState::default(), None, &mut |e| {
        if e["event"] == "task" {
            panic!("card broke");
        }
    });
    assert_eq!(out.results[0]["score"], 80);
}

#[test]
fn arms_are_tagged_before_result_json_and_flatten_in_order() {
    let (_t, _fake, c) = setup(&["a", "b"], |_| {});
    let state = EvalState {
        arms: vec![
            Arm {
                name: "x".into(),
                target: Some("claude".into()),
                ..Default::default()
            },
            Arm {
                name: "y".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let out = run::run_multi_arm(&c, &state, &mut |_| {});
    assert_eq!(out.arms.len(), 2);
    let flat = out.flat_results();
    assert_eq!(flat.len(), 4);
    let arms: Vec<_> = flat.iter().map(|r| result_json(r)["arm"].clone()).collect();
    assert_eq!(arms, [json!("x"), json!("x"), json!("y"), json!("y")]);
    assert_eq!(flat[0]["target"], "claude");
    assert_eq!(flat[2]["target"], pe::DEFAULT_TARGET);
}

#[test]
fn a_stop_in_one_arm_starts_no_further_arm() {
    let (_t, _fake, c) = setup(&["a"], |f| f.stop_in = Some("task"));
    let state = EvalState {
        arms: vec![
            Arm {
                name: "x".into(),
                ..Default::default()
            },
            Arm {
                name: "y".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let out = run::run_multi_arm(&c, &state, &mut |_| {});
    assert!(out.stopped);
    assert_eq!(out.arms.len(), 1);
}

#[test]
fn calibration_scores_references_and_names_the_skipped() {
    let (t, fake, c) = setup(&["a", "b"], |f| {
        f.judge_reply = r#"{"score": 50, "breakdown": {}, "issues": [], "verdict": "meh"}"#.into();
    });
    let reference = t.path().join("suite").join("reference").join("a");
    std::fs::create_dir_all(&reference).unwrap();
    std::fs::write(reference.join("index.html"), "<p>ref</p>").unwrap();
    let mut log = Vec::new();
    let out = run::run_calibration(&c, &EvalState::default(), &mut |e| log.push(e.clone()));
    assert_eq!(out.error, None);
    assert_eq!(out.skipped, ["b"]);
    let r = &out.results[0];
    assert_eq!(r["mode"], pe::MODE_CALIBRATION);
    assert_eq!(r["calibration_ok"], false);
    assert_eq!(r["reference_files"], 1);
    assert!(r["run_dir"].as_str().unwrap().contains("a-calib-"));
    assert_eq!(fake.ran("-judge"), 1);
    assert_eq!(fake.stored.lock().unwrap().len(), 0);
    assert_eq!(
        events(&log),
        ["calibrate", "prompt_done", "calibration_done"]
    );
}

#[test]
fn calibration_without_any_reference_says_how_to_make_one() {
    let (_t, _fake, c) = setup(&["a"], |_| {});
    let out = run::run_calibration(&c, &EvalState::default(), &mut |_| {});
    assert!(out.error.unwrap().contains("!eval promote"));
}
