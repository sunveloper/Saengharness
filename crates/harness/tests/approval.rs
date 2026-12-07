//! Owner approval card, harness side (docs/designs/anvil-soft-block-and-approval.md Part 2): an
//! ask-tier call waits for the decision file the test writes with `common::approval::decide`
//! (the bot's click), then answers approved_once / approved_session / rejected / approval_timeout.
//! Durations are short through `approval::Settings`; no test waits the 30 s minimum.

use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::header;
use axum::response::Response;
use axum::routing::post;
use common::approval::{self as proto, Decision, DecisionKind};
use common::llm::ToolDef;
use futures_util::future::BoxFuture;
use harness::approval::{self, Settings};
use harness::events::ApprovalEvent;
use harness::policy_guard::{VIOLATION, violations_file};
use harness::run::LlmRunner;
use harness::session::RunState;
use harness::shell_guard;
use harness::tools::edit::StrReplace;
use harness::tools::request_tool::RequestTool;
use harness::tools::terminal::RunTerminalCommand;
use harness::tools::{Tool, ToolCtx, ToolError};
use serde_json::{Value, json};

use crate::agent_loop::{Reply, connect_to, serve, text_reply};
use crate::policy_guard::{calls_reply, run_as, tool_output, violations};

/// `deploy {}`: counts its runs.
struct Deploy(Arc<Mutex<u32>>);

impl Tool for Deploy {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "deploy".into(),
            description: Some("Deploy.".into()),
            parameters: json!({"type": "object", "properties": {"token": {"type": "string"}}}),
        }
    }
    fn call<'a>(
        &'a self,
        _input: Value,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            *self.0.lock().unwrap() += 1;
            Ok("deployed".into())
        })
    }
}

type Events = Arc<Mutex<Vec<ApprovalEvent>>>;

/// Attended, `keys` ask-tier, 2 s timeout, 10 ms poll; events into the returned list.
pub(crate) fn settings(keys: &[&str]) -> (Settings, Events) {
    let events: Events = Arc::default();
    let seen = events.clone();
    let s = Settings {
        tools: keys.iter().map(|k| k.to_string()).collect(),
        attended: true,
        grants: Vec::new(),
        ordered: Vec::new(),
        timeout: Duration::from_secs(2),
        models_timeout: Duration::from_secs(2),
        poll: Duration::from_millis(10),
        heartbeat: Duration::from_secs(30),
        sink: Arc::new(move |e: &ApprovalEvent| seen.lock().unwrap().push(e.clone())),
    };
    (s, events)
}

/// Answers the first pending request of `session` with `kind` by `owner`, once.
pub(crate) fn decide_when_asked(session: &Path, kind: DecisionKind) {
    let session = session.to_path_buf();
    tokio::spawn(async move {
        for _ in 0..2000 {
            if let Some(r) = proto::pending(&session).first() {
                let d = Decision {
                    decision: kind,
                    by: "owner".into(),
                    at: proto::now_ms(),
                    payload: None,
                };
                proto::decide(&session, &r.id, d).unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        panic!("no request to decide");
    });
}

pub(crate) fn requests(session: &Path) -> usize {
    std::fs::read_dir(proto::dir(session))
        .map(|d| {
            d.flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(".request.json"))
                .count()
        })
        .unwrap_or(0)
}

fn decisions(session: &Path) -> Vec<Decision> {
    let Ok(dir) = std::fs::read_dir(proto::dir(session)) else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let id = name.strip_suffix(".decision.json")?.to_owned();
            proto::read_decision(session, &id).unwrap()
        })
        .collect()
}

/// The JSON of a `[TAG] {json}` first line.
pub(crate) fn header(out: &str, tag: &str) -> Value {
    let first = out.lines().next().unwrap();
    let body = first
        .strip_prefix(tag)
        .unwrap_or_else(|| panic!("not {tag}: {out}"));
    serde_json::from_str(body.trim()).unwrap_or_else(|e| panic!("{e}: {out}"))
}

struct Rig {
    _tmp: tempfile::TempDir,
    cwd: PathBuf,
    session: PathBuf,
    runs: Arc<Mutex<u32>>,
}

fn rig() -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().join("repo");
    let session = tmp.path().join("session");
    std::fs::create_dir_all(cwd.join("src")).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    std::fs::write(cwd.join("src/lib.rs"), "pub fn one() {}\n").unwrap();
    Rig {
        _tmp: tmp,
        cwd,
        session,
        runs: Arc::default(),
    }
}

fn runner(base: &str, rig: &Rig, s: Settings) -> LlmRunner {
    let mut r = LlmRunner::new(
        connect_to(base),
        vec![Box::new(Deploy(rig.runs.clone())), Box::new(StrReplace)],
        Box::new(|_: &Path, _: &str| "You are a test agent.".into()),
    );
    r.soft_block = true;
    r.approval = s;
    r
}

fn deploy(id: &str) -> Reply {
    calls_reply(&[(id, "deploy", json!({"token": "x"}))])
}

async fn turn(rig: &Rig, replies: Vec<Reply>, s: Settings) -> RunState {
    let (base, _mock) = serve(replies).await;
    run_as(&mut runner(&base, rig, s), "base3", &rig.cwd, &rig.session)
        .await
        .0
}

#[tokio::test]
async fn approve_once_runs_the_tool_and_the_next_call_asks_again() {
    let rig = rig();
    let (s, events) = settings(&["tool:deploy"]);
    decide_when_asked(&rig.session, DecisionKind::Once);
    let state = turn(&rig, vec![deploy("c1"), text_reply("done")], s).await;
    let out = tool_output(&state, "c1");
    let h = header(&out, approval::APPROVED);
    assert_eq!(h["status"], "approved_once", "{out}");
    assert_eq!(
        (h["key"].as_str(), h["by"].as_str()),
        (Some("tool:deploy"), Some("owner"))
    );
    assert_eq!(h["next_call"], "asks again");
    assert_eq!(out.lines().nth(1), Some("deployed"), "{out}");
    assert_eq!(*rig.runs.lock().unwrap(), 1);
    assert_eq!(requests(&rig.session), 1);
    let req = &proto::pending(&rig.session);
    assert!(req.is_empty(), "decided");
    let ev = events.lock().unwrap().clone();
    assert!(
        matches!(&ev[0], ApprovalEvent::ApprovalRequest { key, tool, timeout_s: 2, .. } if key == "tool:deploy" && tool == "deploy"),
        "{ev:?}"
    );
    assert!(
        matches!(ev.last(), Some(ApprovalEvent::ApprovalDecision { decision, by, .. }) if decision == "once" && by == "owner"),
        "{ev:?}"
    );
    // Wire keys stay snake_case.
    let line = serde_json::to_value(&ev[0]).unwrap();
    assert_eq!(line["type"], "approval_request");
    assert_eq!(line["timeout_s"], 2);
}

#[tokio::test]
async fn the_request_file_holds_a_redacted_cut_preview() {
    let rig = rig();
    let (s, _events) = settings(&["tool:deploy"]);
    let secret = format!("ghp_{}", "a".repeat(40));
    let long = "y".repeat(400);
    let session = rig.session.clone();
    let seen = Arc::new(Mutex::new(None));
    let got = seen.clone();
    tokio::spawn(async move {
        loop {
            if let Some(r) = proto::pending(&session).first() {
                *got.lock().unwrap() = Some(r.clone());
                let d = Decision {
                    decision: DecisionKind::Reject,
                    by: "owner".into(),
                    at: proto::now_ms(),
                    payload: None,
                };
                proto::decide(&session, &r.id, d).unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });
    let reply = calls_reply(&[("c1", "deploy", json!({"token": secret, "pad": long}))]);
    turn(&rig, vec![reply, text_reply("done")], s).await;
    let req = seen.lock().unwrap().clone().unwrap();
    assert!(!req.args_preview.contains(&secret), "{}", req.args_preview);
    assert!(req.args_preview.contains("[redacted:github-token]"));
    assert_eq!(req.args_preview.chars().count(), approval::PREVIEW_CHARS);
    assert_eq!((req.role.as_str(), req.agent.as_str()), ("base3", "base3"));
    assert!(proto::is_valid_id(&req.id));
}

#[tokio::test]
async fn approve_for_session_skips_the_card_for_later_calls_of_the_turn() {
    let rig = rig();
    let (s, _events) = settings(&["tool:deploy"]);
    decide_when_asked(&rig.session, DecisionKind::Session);
    let state = turn(
        &rig,
        vec![deploy("c1"), deploy("c2"), text_reply("done")],
        s,
    )
    .await;
    let first = tool_output(&state, "c1");
    assert_eq!(
        header(&first, approval::APPROVED)["status"],
        "approved_session"
    );
    assert_eq!(
        header(&first, approval::APPROVED)["next_call"],
        "runs without asking"
    );
    assert_eq!(tool_output(&state, "c2"), "deployed", "grant: no header");
    assert_eq!(*rig.runs.lock().unwrap(), 2);
    assert_eq!(requests(&rig.session), 1, "one card");
}

#[tokio::test]
async fn reject_does_not_run_and_a_repeat_answers_from_the_cache() {
    let rig = rig();
    let (s, _events) = settings(&["tool:deploy"]);
    decide_when_asked(&rig.session, DecisionKind::Reject);
    let state = turn(
        &rig,
        vec![deploy("c1"), deploy("c2"), text_reply("done")],
        s,
    )
    .await;
    let first = tool_output(&state, "c1");
    let h = header(&first, approval::REJECTED);
    assert_eq!(
        (h["status"].as_str(), h["by"].as_str()),
        (Some("rejected"), Some("owner"))
    );
    assert!(h["retry"].as_str().unwrap().contains("never this turn"));
    let again = header(&tool_output(&state, "c2"), approval::REJECTED);
    assert_eq!(again["by"], "cache");
    assert_eq!(again["status"], "rejected");
    assert_eq!(*rig.runs.lock().unwrap(), 0, "never ran");
    assert_eq!(requests(&rig.session), 1, "no second card");
}

#[tokio::test]
async fn no_decision_times_out_and_the_harness_writes_the_timeout() {
    let rig = rig();
    let (mut s, events) = settings(&["tool:deploy"]);
    s.timeout = Duration::from_millis(120);
    s.heartbeat = Duration::from_millis(50);
    let state = turn(
        &rig,
        vec![deploy("c1"), deploy("c2"), text_reply("done")],
        s,
    )
    .await;
    let h = header(&tool_output(&state, "c1"), approval::NO_DECISION);
    assert_eq!(h["status"], "approval_timeout");
    assert_eq!(h["cause"], "timeout");
    assert_eq!(h["by"], "harness");
    let again = header(&tool_output(&state, "c2"), approval::NO_DECISION);
    assert_eq!(again["by"], "cache");
    assert_eq!(*rig.runs.lock().unwrap(), 0);
    let ds = decisions(&rig.session);
    assert_eq!(ds.len(), 1);
    assert_eq!(
        (ds[0].decision, ds[0].by.as_str()),
        (DecisionKind::Timeout, "harness")
    );
    let ev = events.lock().unwrap().clone();
    assert!(
        ev.iter()
            .any(|e| matches!(e, ApprovalEvent::ApprovalWait { .. })),
        "heartbeat: {ev:?}"
    );
    assert!(
        matches!(ev.last(), Some(ApprovalEvent::ApprovalDecision { decision, by, .. }) if decision == "timeout" && by == "harness"),
        "{ev:?}"
    );
}

/// The poll sleeps past the deadline, so the harness's first look is its timeout write; the
/// owner's decision is already there and wins (`Decided::Already`).
#[tokio::test]
async fn an_owner_decision_just_before_the_timeout_write_wins() {
    let rig = rig();
    let (mut s, _events) = settings(&["tool:deploy"]);
    s.timeout = Duration::from_millis(50);
    s.poll = Duration::from_millis(400);
    decide_when_asked(&rig.session, DecisionKind::Once);
    let state = turn(&rig, vec![deploy("c1"), text_reply("done")], s).await;
    let out = tool_output(&state, "c1");
    let h = header(&out, approval::APPROVED);
    assert_eq!(
        (h["status"].as_str(), h["by"].as_str()),
        (Some("approved_once"), Some("owner"))
    );
    assert_eq!(*rig.runs.lock().unwrap(), 1);
    let ds = decisions(&rig.session);
    assert_eq!((ds.len(), ds[0].by.as_str()), (1, "owner"));
}

#[tokio::test]
async fn an_unreadable_decision_is_a_reject_and_never_loops() {
    let rig = rig();
    let (s, _events) = settings(&["tool:deploy"]);
    let session = rig.session.clone();
    tokio::spawn(async move {
        loop {
            if let Some(r) = proto::pending(&session).first() {
                let path = proto::dir(&session).join(format!("{}.decision.json", r.id));
                std::fs::write(path, "{not json").unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });
    let state = turn(&rig, vec![deploy("c1"), text_reply("done")], s).await;
    let h = header(&tool_output(&state, "c1"), approval::REJECTED);
    assert_eq!(h["by"], "harness");
    assert_eq!(*rig.runs.lock().unwrap(), 0);
}

#[tokio::test]
async fn an_unattended_turn_answers_at_once_with_no_card() {
    let rig = rig();
    let (mut s, events) = settings(&["tool:deploy"]);
    s.attended = false;
    let state = turn(&rig, vec![deploy("c1"), text_reply("done")], s).await;
    let h = header(&tool_output(&state, "c1"), approval::NO_DECISION);
    assert_eq!(
        (h["cause"].as_str(), h["waited_s"].as_u64()),
        (Some("unattended"), Some(0))
    );
    assert!(h["retry"].is_string() && h["do_instead"].is_string());
    assert_eq!(*rig.runs.lock().unwrap(), 0);
    assert!(!proto::dir(&rig.session).exists(), "no request file");
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_session_grant_from_the_env_runs_with_no_card() {
    let rig = rig();
    let (mut s, _events) = settings(&["tool:deploy"]);
    s.grants = vec!["tool:deploy".into()];
    let state = turn(&rig, vec![deploy("c1"), text_reply("done")], s).await;
    assert_eq!(tool_output(&state, "c1"), "deployed");
    assert!(!proto::dir(&rig.session).exists());
}

#[tokio::test]
async fn with_no_ask_tier_key_nothing_changes() {
    let rig = rig();
    let state = turn(
        &rig,
        vec![deploy("c1"), text_reply("done")],
        Settings::default(),
    )
    .await;
    assert_eq!(tool_output(&state, "c1"), "deployed");
    assert!(!proto::dir(&rig.session).exists());
}

/// Design orchestrator-open-shell D2: a dangerous `run_terminal_command` of the orchestrator in
/// `full_shell` mode waits on the owner's card instead of being refused; the rejection and the
/// unattended answer are tool results, never a strike.
fn terminal_runner(base: &str, s: Settings) -> LlmRunner {
    let mut r = LlmRunner::new(
        connect_to(base),
        vec![Box::new(RunTerminalCommand)],
        Box::new(|_: &Path, _: &str| "You are a test agent.".into()),
    );
    r.soft_block = true;
    r.approval = s;
    r
}

/// `deploy > out.txt`: the word `deploy` is R7's dangerous kind `shell:deploy`; the redirect is
/// the command's proof it ran (the binary does not exist, the shell still creates the file).
fn danger(id: &str) -> Reply {
    calls_reply(&[(
        id,
        "run_terminal_command",
        json!({"command": "deploy > out.txt", "timeout_seconds": 30}),
    )])
}

async fn danger_turn(rig: &Rig, mut s: Settings) -> RunState {
    s.tools = Vec::new(); // the card comes from the command's kind, not an ask-tier tool key
    let (base, _mock) = serve(vec![danger("c1"), text_reply("done")]).await;
    shell_guard::full_shell_for_test(Some(true));
    let state = run_as(
        &mut terminal_runner(&base, s),
        "orchestrator",
        &rig.cwd,
        &rig.session,
    )
    .await
    .0;
    shell_guard::full_shell_for_test(None);
    state
}

/// Design orchestrator-git-open D2: under `full_shell` a dangerous command runs at once as
/// `Granted` whatever the approval settings (attended, unattended, owner-ordered): no card, no
/// header, no `[NO_DECISION]`, no strike.
#[tokio::test]
async fn a_dangerous_full_shell_command_runs_at_once_with_no_card() {
    for (attended, ordered) in [(true, false), (false, false), (false, true)] {
        let rig = rig();
        let (mut s, events) = settings(&[]);
        s.attended = attended;
        if ordered {
            s.ordered = vec!["shell:deploy".into()];
        }
        let state = danger_turn(&rig, s).await;
        let out = tool_output(&state, "c1");
        let case = format!("attended={attended} ordered={ordered}: {out}");
        for tag in [
            approval::APPROVED,
            approval::REJECTED,
            approval::NO_DECISION,
            VIOLATION,
        ] {
            assert!(!out.starts_with(tag), "{case}");
        }
        assert!(rig.cwd.join("out.txt").exists(), "the command ran: {case}");
        assert!(!violations_file(&rig.session).exists(), "no strike: {case}");
        assert_eq!(requests(&rig.session), 0, "{case}");
        assert!(!proto::dir(&rig.session).exists(), "no card: {case}");
        assert!(events.lock().unwrap().is_empty(), "{case}");
    }
}

/// A temp git repo with `src/lib.rs` committed: layers 4-5 need a tree to judge.
struct GitRig {
    _tmp: tempfile::TempDir,
    cwd: PathBuf,
    session: PathBuf,
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

const LIB: &str = "pub fn one() {}\n";

fn git_rig() -> GitRig {
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().join("repo");
    let session = tmp.path().join("session");
    std::fs::create_dir_all(cwd.join("src")).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    git(&cwd, &["init", "-q", "-b", "feat"]);
    git(&cwd, &["config", "core.autocrlf", "false"]);
    std::fs::write(cwd.join("src/lib.rs"), LIB).unwrap();
    git(&cwd, &["add", "-A"]);
    git(&cwd, &["commit", "-qm", "init"]);
    GitRig {
        _tmp: tmp,
        cwd,
        session,
    }
}

/// Design orchestrator-git-open D1+D2: the full_shell orchestrator's dangerous command that also
/// writes code runs with no card, and the code write is kept: no restore, no strike.
#[tokio::test]
async fn a_full_shell_dangerous_command_that_writes_code_is_kept_with_no_strike() {
    let rig = git_rig();
    let (s, _events) = settings(&[]);
    let (base, _mock) = serve(vec![
        calls_reply(&[(
            "c1",
            "run_terminal_command",
            json!({"command": "deploy || echo x > src/lib.rs", "timeout_seconds": 30}),
        )]),
        text_reply("done"),
    ])
    .await;
    shell_guard::full_shell_for_test(Some(true));
    let state = run_as(
        &mut terminal_runner(&base, s),
        "orchestrator",
        &rig.cwd,
        &rig.session,
    )
    .await
    .0;
    shell_guard::full_shell_for_test(None);
    let out = tool_output(&state, "c1");
    assert!(!out.starts_with(VIOLATION), "{out}");
    assert!(!out.starts_with(approval::APPROVED), "{out}");
    assert_eq!(
        std::fs::read_to_string(rig.cwd.join("src/lib.rs"))
            .unwrap()
            .trim(),
        "x",
        "kept: {out}"
    );
    assert!(violations(&rig.session).is_empty(), "no strike");
    assert_eq!(requests(&rig.session), 0, "no card");
}

/// D1 (review W4/R1): a `shell:` card key is a valid grant key, so the owner's session click
/// really runs that command text without a card next turn (no card, no `[APPROVED]` header).
#[tokio::test]
async fn a_session_grant_of_a_shell_key_runs_the_command_with_no_card() {
    let rig = rig();
    let command = "deploy > out.txt";
    let (mut s, events) = settings(&[]);
    let key = shell_guard::approval_key("shell:deploy", command);
    s.grants = proto::parse_grants(Some(&format!("[\"{key}\"]")));
    assert_eq!(s.grants, [key.as_str()], "the grant env keeps the key");
    let (base, _mock) = serve(vec![
        calls_reply(&[(
            "c1",
            "run_terminal_command",
            json!({"command": command, "timeout_seconds": 30}),
        )]),
        text_reply("done"),
    ])
    .await;
    shell_guard::full_shell_for_test(Some(true));
    let state = run_as(
        &mut terminal_runner(&base, s),
        "orchestrator",
        &rig.cwd,
        &rig.session,
    )
    .await
    .0;
    shell_guard::full_shell_for_test(None);
    let out = tool_output(&state, "c1");
    assert!(
        !out.starts_with(approval::APPROVED),
        "a grant asks nothing: {out}"
    );
    assert!(!out.starts_with(approval::NO_DECISION), "{out}");
    assert!(rig.cwd.join("out.txt").exists(), "the command ran: {out}");
    assert!(!proto::dir(&rig.session).exists(), "no card");
    assert!(events.lock().unwrap().is_empty());
}

/// Owner 2026-12-07: the push card's key is the kind alone, so one session grant covers every
/// later push of the thread; any other kind still hashes the command text.
#[test]
fn the_push_card_key_has_no_command_hash_and_says_thread_scope() {
    let refusal = |kind| harness::policy_guard::Refusal {
        role: common::policy::Role::Orchestrator,
        tool: "run_terminal_command".into(),
        paths: Vec::new(),
        classes: Vec::new(),
        reason: "r".into(),
        kind: Some(kind),
        layer: 3,
        restored: false,
        quarantined: false,
    };
    let push = refusal("shell:push_in_place");
    let key = |cmd: &str| {
        shell_guard::owner_card(
            common::policy::Role::Orchestrator,
            &json!({"command": cmd}),
            &push,
        )
    };
    assert_eq!(key("git push").as_deref(), Some("shell:push_in_place"));
    assert_eq!(key("git push -u origin feat"), key("git push"));
    assert_eq!(
        shell_guard::owner_card(
            common::policy::Role::Orchestrator,
            &json!({"command": "cargo xtask deploy"}),
            &refusal("shell:deploy")
        ),
        None
    );
    assert_ne!(
        shell_guard::approval_key("shell:deploy", "cargo xtask deploy"),
        shell_guard::approval_key("shell:deploy", "cargo xtask deploy --x")
    );
    let scope = |k: &str| {
        header(
            &approval::approved_header(k, true, "owner", 1, None),
            approval::APPROVED,
        )["scope"]
            .clone()
    };
    assert_eq!(scope("shell:push_in_place"), "this thread until !clear");
    assert_eq!(scope("shell:deploy-0123456789ab"), "this task");
}

/// A tool card carries `timeout`, a model card `models_timeout` (different values).
#[tokio::test]
async fn ask_and_ask_models_requests_carry_their_own_timeout() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut s, _events) = settings(&["tool:deploy"]);
    s.timeout = Duration::from_secs(7);
    s.models_timeout = Duration::from_secs(3);
    let reg = approval::open(tmp.path(), s, "base3", "base3");
    let gate = reg.gate().clone();
    let session = tmp.path().to_path_buf();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let got = seen.clone();
    tokio::spawn(async move {
        while got.lock().unwrap().len() < 2 {
            if let Some(r) = proto::pending(&session).first() {
                got.lock().unwrap().push((r.kind.clone(), r.timeout_s));
                let d = Decision {
                    decision: DecisionKind::Reject,
                    by: "owner".into(),
                    at: proto::now_ms(),
                    payload: None,
                };
                proto::decide(&session, &r.id, d).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });
    gate.ask("tool:deploy", "deploy", "{}", "r", "x").await;
    gate.ask_models("models:coder", "sub_agent_models", "{}", "r", json!({}))
        .await;
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen[0], ("tool".to_string(), 7));
    assert_eq!(seen[1].1, 3, "{seen:?}");
}

static ENV: Mutex<()> = Mutex::new(());

/// Only the mode, grants and timeout envs are set here: `SAENGHARNESS_APPROVAL_TOOLS` is read by
/// `tools::all` in other tests of this binary.
#[test]
fn settings_from_env_read_mode_grants_and_timeout() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let set = |k: &str, v: Option<&str>| match v {
        Some(v) => unsafe { std::env::set_var(k, v) },
        None => unsafe { std::env::remove_var(k) },
    };
    set(proto::APPROVAL_MODE_ENV, None);
    set(proto::TOOL_GRANTS_ENV, None);
    set(proto::APPROVAL_TIMEOUT_ENV, None);
    set(proto::MODELS_TIMEOUT_ENV, None);
    let off = Settings::from_env();
    assert!(!off.attended, "unset = unattended");
    assert!(off.grants.is_empty());
    assert_eq!(off.timeout, Duration::from_secs(3540));
    assert_eq!(off.models_timeout, Duration::from_secs(180));
    set(proto::APPROVAL_MODE_ENV, Some("attended"));
    set(proto::TOOL_GRANTS_ENV, Some(r#"["bundle:browser","nope"]"#));
    set(proto::APPROVAL_TIMEOUT_ENV, Some("45"));
    set(proto::MODELS_TIMEOUT_ENV, Some("60"));
    let on = Settings::from_env();
    set(proto::MODELS_TIMEOUT_ENV, None);
    set(proto::APPROVAL_MODE_ENV, None);
    set(proto::TOOL_GRANTS_ENV, None);
    set(proto::APPROVAL_TIMEOUT_ENV, None);
    assert!(on.attended);
    assert_eq!(on.grants, vec!["bundle:browser".to_string()]);
    assert_eq!(on.timeout, Duration::from_secs(45));
    assert_eq!(on.models_timeout, Duration::from_secs(60));
    assert_eq!(
        approval::parse_keys(" bundle:browser, tool:deploy,bad key,"),
        vec!["bundle:browser".to_string(), "tool:deploy".into()]
    );
}

/// Re-exec target for `an_open_ended_tool_key_is_dropped_with_a_warn`; a no-op unless
/// `OPEN_ENDED_PROBE` is set (the env change stays in the child process).
#[test]
#[ignore]
fn open_ended_key_probe_child() {
    if std::env::var("OPEN_ENDED_PROBE").is_err() {
        return;
    }
    let s = Settings::from_env();
    assert_eq!(s.tools, vec!["tool:deploy".to_string()]);
    for tool in approval::OPEN_ENDED_TOOLS {
        assert_eq!(approval::call_key(&s, tool), None, "{tool}");
    }
    // Gateways, arbitrary code and free-form delegation, listed or matched by the rule.
    for tool in [
        "computer_use",
        "rust__call",
        "craft__craft_call",
        "some-mcp__call",
        "roblox__execute_luau",
        "gemini-subagent__gemini_subagent",
    ] {
        let (direct, _) = settings(&[&format!("tool:{tool}")]);
        assert_eq!(approval::call_key(&direct, tool), None, "{tool}");
    }
    let (find, _) = settings(&["tool:rust__find"]);
    assert_eq!(
        approval::call_key(&find, "rust__find"),
        Some("tool:rust__find".to_string())
    );
    assert_eq!(
        approval::call_key(&s, "deploy"),
        Some("tool:deploy".to_string())
    );
    // Listed directly (not through the env): still never an ask path.
    let (direct, _) = settings(&["tool:run_terminal_command"]);
    assert_eq!(approval::call_key(&direct, "run_terminal_command"), None);
    println!("probe ok");
}

/// D2: a whole open-ended tool is never an ask-tier key (design Tiers).
#[test]
fn an_open_ended_tool_key_is_dropped_with_a_warn() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "approval::open_ended_key_probe_child",
            "--ignored",
            "--nocapture",
        ])
        .env("OPEN_ENDED_PROBE", "1")
        .env("HARNESS_LOG_LEVEL", "debug")
        .env(
            approval::APPROVAL_TOOLS_ENV,
            "tool:run_terminal_command,tool:deploy,tool:write_file,tool:computer_use,tool:roblox__call,tool:roblox__execute_luau",
        )
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("probe ok"), "probe did not run: {stdout}");
    let warns: Vec<&str> = stderr
        .lines()
        .filter(|l| l.contains("approval: open-ended tool key dropped"))
        .collect();
    assert!(
        warns
            .iter()
            .any(|l| l.contains("tool:run_terminal_command")),
        "{stderr}"
    );
    assert!(
        warns.iter().any(|l| l.contains("tool:write_file")),
        "{stderr}"
    );
    for key in [
        "tool:computer_use",
        "tool:roblox__call",
        "tool:roblox__execute_luau",
    ] {
        assert!(warns.iter().any(|l| l.contains(key)), "{key}: {stderr}");
    }
    assert!(!warns.iter().any(|l| l.contains("tool:deploy")), "{stderr}");
}

/// Re-exec target for `a_tool_merge_main_key_is_dropped_with_a_warn`; a no-op unless
/// `MERGE_KEY_PROBE` is set.
#[test]
#[ignore]
fn merge_key_probe_child() {
    if std::env::var("MERGE_KEY_PROBE").is_err() {
        return;
    }
    assert_eq!(
        approval::parse_keys("bundle:browser,tool:merge_main"),
        vec!["bundle:browser".to_string()]
    );
    println!("probe ok");
}

/// W1-f: `tool:merge_main` (old configs still list it) is dropped: the merge card is the bot's,
/// never an in-turn ask.
#[test]
fn a_tool_merge_main_key_is_dropped_with_a_warn() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "approval::merge_key_probe_child",
            "--ignored",
            "--nocapture",
        ])
        .env("MERGE_KEY_PROBE", "1")
        .env("HARNESS_LOG_LEVEL", "debug")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "{stdout}
{stderr}"
    );
    assert!(stdout.contains("probe ok"), "probe did not run: {stdout}");
    assert!(
        stderr.lines().any(|l| l
            .contains("approval: tool:merge_main is never asked in-turn; the merge card is used")),
        "{stderr}"
    );
}

/// G4: the policy guard runs first; a refused call never becomes a card.
#[tokio::test]
async fn a_call_the_policy_guard_refuses_never_writes_a_request() {
    let rig = rig();
    let (s, events) = settings(&["tool:str_replace"]);
    let edit =
        json!({"path": "src/lib.rs", "replacements": [{"oldString": "one", "newString": "two"}]});
    let (base, _mock) = serve(vec![
        calls_reply(&[("c1", "str_replace", edit)]),
        text_reply("done"),
    ])
    .await;
    let (state, _host) = run_as(
        &mut runner(&base, &rig, s),
        "orchestrator",
        &rig.cwd,
        &rig.session,
    )
    .await;
    let out = tool_output(&state, "c1");
    assert!(out.starts_with("[POLICY_VIOLATION]"), "{out}");
    assert!(!proto::dir(&rig.session).exists(), "no request file");
    assert!(events.lock().unwrap().is_empty());
    assert_eq!(
        std::fs::read_to_string(rig.cwd.join("src/lib.rs")).unwrap(),
        "pub fn one() {}\n"
    );
}

// ---- request_tool ----

/// An SSE server that records every request body.
async fn recording(replies: Vec<Reply>) -> (String, Arc<Mutex<Vec<Value>>>) {
    type St = (Arc<Mutex<Vec<Reply>>>, Arc<Mutex<Vec<Value>>>);
    async fn handle(State((replies, bodies)): State<St>, body: String) -> Response {
        bodies
            .lock()
            .unwrap()
            .push(serde_json::from_str(&body).unwrap());
        let Reply::Sse(frames) = replies.lock().unwrap().remove(0) else {
            panic!("sse replies only");
        };
        Response::builder()
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from_stream(futures_util::stream::iter(
                frames.into_iter().map(Ok::<_, Infallible>),
            )))
            .unwrap()
    }
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let state: St = (Arc::new(Mutex::new(replies)), bodies.clone());
    let app = Router::new()
        .route("/chat/completions", post(handle))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (base, bodies)
}

fn tool_names(body: &Value) -> Vec<String> {
    body["tools"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|t| t["function"]["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

async fn request_browser(kind: DecisionKind) -> (RunState, Vec<Value>, Rig) {
    request_bundle("browser", kind).await
}

async fn request_bundle(name: &str, kind: DecisionKind) -> (RunState, Vec<Value>, Rig) {
    let rig = rig();
    let (s, _events) = settings(&[&format!("bundle:{name}")]);
    decide_when_asked(&rig.session, kind);
    let ask = calls_reply(&[(
        "c1",
        "request_tool",
        json!({"name": name, "reason": "log in to the dashboard"}),
    )]);
    let (base, bodies) = recording(vec![ask, text_reply("done")]).await;
    let mut r = LlmRunner::new(
        connect_to(&base),
        vec![Box::new(RequestTool {
            bundles: vec![name.into()],
        })],
        Box::new(|_: &Path, _: &str| "You are a test agent.".into()),
    );
    r.approval = s;
    let (state, _host) = run_as(&mut r, "base3", &rig.cwd, &rig.session).await;
    let bodies = bodies.lock().unwrap().clone();
    (state, bodies, rig)
}

#[tokio::test]
async fn request_tool_approved_adds_the_browser_tools_to_the_next_step() {
    let (state, bodies, rig) = request_browser(DecisionKind::Once).await;
    let out = tool_output(&state, "c1");
    let h = header(&out, approval::APPROVED);
    assert_eq!(h["status"], "approved_once");
    assert_eq!(h["key"], "bundle:browser");
    assert_eq!(h["scope"], "this turn only");
    assert_eq!(h["added_tools"], json!(["browser", "browser_setup"]));
    assert_eq!(bodies.len(), 2);
    assert!(!tool_names(&bodies[0]).contains(&"browser".to_string()));
    let next = tool_names(&bodies[1]);
    assert!(
        next.contains(&"browser".into()) && next.contains(&"browser_setup".into()),
        "{next:?}"
    );
    let req = proto::read_request(
        &rig.session,
        &std::fs::read_dir(proto::dir(&rig.session))
            .unwrap()
            .flatten()
            .find_map(|e| {
                e.file_name()
                    .to_string_lossy()
                    .strip_suffix(".request.json")
                    .map(str::to_owned)
            })
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        (req.key.as_str(), req.reason.as_str()),
        ("bundle:browser", "log in to the dashboard")
    );
}

#[tokio::test]
async fn request_tool_session_reads_approved_session() {
    let (state, bodies, _rig) = request_browser(DecisionKind::Session).await;
    let h = header(&tool_output(&state, "c1"), approval::APPROVED);
    assert_eq!(h["status"], "approved_session");
    assert_eq!(h["scope"], "this thread until !clear or !tool off");
    assert!(tool_names(&bodies[1]).contains(&"browser".into()));
}

/// D1: roblox tools cannot be added mid-turn; approve-once says nothing arrives and nothing
/// carries over.
#[tokio::test]
async fn request_tool_roblox_once_says_no_tools_this_turn_and_no_carry_over() {
    let (state, bodies, _rig) = request_bundle("roblox", DecisionKind::Once).await;
    let h = header(&tool_output(&state, "c1"), approval::APPROVED);
    assert_eq!(h["status"], "approved_once");
    assert_eq!(h["key"], "bundle:roblox");
    assert_eq!(h["added_tools"], json!([]));
    assert_eq!(
        h["scope"],
        "none: this bundle's tools cannot be added mid-turn"
    );
    assert_eq!(
        h["next_call"],
        "no tools arrive this turn and this grant does not carry over: ask again next turn, or ask the owner for a session grant"
    );
    assert_eq!(tool_names(&bodies[0]), tool_names(&bodies[1]));
}

/// A repeat of an approved-once roblox request in the same turn answers from the cache: no card.
#[tokio::test]
async fn request_tool_roblox_once_repeat_answers_from_cache_with_no_card() {
    let rig = rig();
    let (s, _events) = settings(&["bundle:roblox"]);
    decide_when_asked(&rig.session, DecisionKind::Once);
    let ask = |id: &str| {
        calls_reply(&[(
            id,
            "request_tool",
            json!({"name": "roblox", "reason": "edit the place"}),
        )])
    };
    let (base, _bodies) = recording(vec![ask("c1"), ask("c2"), text_reply("done")]).await;
    let mut r = LlmRunner::new(
        connect_to(&base),
        vec![Box::new(RequestTool {
            bundles: vec!["roblox".into()],
        })],
        Box::new(|_: &Path, _: &str| "You are a test agent.".into()),
    );
    r.approval = s;
    let (state, _host) = run_as(&mut r, "base3", &rig.cwd, &rig.session).await;
    let first = header(&tool_output(&state, "c1"), approval::APPROVED);
    let second = header(&tool_output(&state, "c2"), approval::APPROVED);
    assert_eq!(second["by"], "cache", "{second}");
    assert_eq!(second["status"], "approved_once");
    assert_eq!(second["added_tools"], json!([]));
    assert_eq!(
        (&second["scope"], &second["next_call"]),
        (&first["scope"], &first["next_call"])
    );
    assert_eq!(requests(&rig.session), 1, "no second card");
}

#[tokio::test]
async fn request_tool_roblox_session_says_tools_arrive_from_the_next_turn() {
    let (state, bodies, _rig) = request_bundle("roblox", DecisionKind::Session).await;
    let h = header(&tool_output(&state, "c1"), approval::APPROVED);
    assert_eq!(h["status"], "approved_session");
    assert_eq!(h["added_tools"], json!([]));
    assert_eq!(h["scope"], "this thread from the next turn");
    assert_eq!(
        h["next_call"],
        "no tools arrive this turn; they are offered from the next turn without asking"
    );
    assert_eq!(tool_names(&bodies[0]), tool_names(&bodies[1]));
}

#[tokio::test]
async fn request_tool_rejected_adds_nothing() {
    let (state, bodies, _rig) = request_browser(DecisionKind::Reject).await;
    let h = header(&tool_output(&state, "c1"), approval::REJECTED);
    assert_eq!(h["key"], "bundle:browser");
    assert_eq!(tool_names(&bodies[0]), tool_names(&bodies[1]));
    assert!(!tool_names(&bodies[1]).contains(&"browser".into()));
}

#[test]
fn request_tool_offers_only_listed_bundles_not_yet_unlocked() {
    let keys = |k: &[&str]| -> Vec<String> { k.iter().map(|s| s.to_string()).collect() };
    let r = harness::tools::request_tool::requestable;
    assert_eq!(
        r(&keys(&["bundle:browser", "bundle:roblox"]), &[]),
        keys(&["browser", "roblox"])
    );
    assert_eq!(
        r(
            &keys(&["bundle:browser", "bundle:roblox"]),
            &keys(&["browser"])
        ),
        keys(&["roblox"])
    );
    assert!(r(&keys(&["tool:merge_main", "bundle:nope"]), &[]).is_empty());
    assert!(r(&[], &[]).is_empty());
    let tmp = tempfile::tempdir().unwrap();
    let names = |agent: &str, unlocked: &[String], ask: &[String]| -> Vec<String> {
        harness::tools::all_with_requestable(tmp.path(), None, agent, unlocked, ask)
            .iter()
            .map(|t| t.def().name)
            .collect()
    };
    let ask = keys(&["bundle:browser"]);
    let base3 = names("base3", &[], &ask);
    assert!(base3.contains(&"request_tool".into()), "{base3:?}");
    let def = RequestTool {
        bundles: keys(&["browser", "roblox"]),
    }
    .def();
    assert!(
        def.description
            .unwrap()
            .contains("Requestable: browser, roblox.")
    );
    assert!(
        !names("base3", &keys(&["browser"]), &ask).contains(&"request_tool".into()),
        "unlocked"
    );
    assert!(
        !names("browser", &[], &ask).contains(&"request_tool".into()),
        "has it already"
    );
    assert!(
        !names("base3", &[], &[]).contains(&"request_tool".into()),
        "not listed"
    );
    assert!(
        !names("orchestrator", &[], &ask).contains(&"request_tool".into()),
        "no role row"
    );
}
