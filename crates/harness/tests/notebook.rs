//! Orchestrator Notebook (ROADMAP M5, TODO.md O.M5): schema round trip, atomic save, system
//! updates from the background registry, the `notebook` tool's actions and refusals, the digest
//! (cap, after a forced compaction, heading the orchestrator's prompt), the `agent_state` guard on
//! `orchestrator/notebook.json`. docs/orchestrator.md#notebook.

use std::path::Path;

use axum::http::StatusCode;
use common::llm::Message;
use harness::agent::{self, Runner, Turn};
use harness::policy_guard::{Refusal, VIOLATION};
use harness::run::LlmRunner;
use harness::session::RunState;
use harness::tools::background::{AgentTask, Registry};
use harness::tools::notebook::{
    self, DIGEST_HEADER, Notebook, NotebookTool, Spawn, digest, digest_cap,
};
use harness::tools::{Tool, ToolCtx, ToolError};
use serde_json::{Value, json};

use crate::agent_loop::{Reply, TestHost, connect_to, finish, frame, serve, text_reply};

/// The approved plan's Notebook example (kept only here since ROADMAP.md was folded into
/// docs/orchestrator.md#design-record), verbatim but for the elided fingerprint.
const EXAMPLE: &str = r#"{
  "version": 1,
  "task": {"title": "", "phase": "implementing", "design_doc": "docs/designs/x.md", "base_sha": "96aba64", "work_dir": "", "work_branch": ""},
  "items": [{
    "id": "W1", "title": "", "status": "in_review",
    "owner_agent": "coder-1", "reviewer_agent": "reviewer-1",
    "scope": {"write": ["crates/bot/src/x/**", "crates/bot/tests/x.rs"]},
    "revisions": 1, "review_fails": 1, "deaths": 0, "defect_fps": ["3f9a"],
    "branch": "2026-11-25-101500", "worktree": "../saengharness-wt/2026-11-25-101500",
    "last_report": {"id": "R2", "status": "done", "mismatches": 0, "verified_evidence": 3}
  }],
  "agents": [{
    "name": "coder-1", "role": "coder", "session": "agents/coder-1", "profile": "glm", "model": "",
    "cwd": "", "branch": "", "status": "idle", "items": ["W1"], "strikes": 0,
    "spawned_at": "", "last_report_at": ""
  }],
  "events": [{"ts": "", "kind": "spawn", "item": "W1", "agent": "coder-1", "detail": ""}],
  "limits": {"max_revisions": 3, "max_review_fails": 3}
}"#;

fn ctx(session: &Path) -> ToolCtx {
    ToolCtx {
        cwd: session.to_path_buf(),
        session_dir: session.to_path_buf(),
        read_allow: vec![],
        read_allow_all: true,
    }
}

async fn act(session: &Path, input: Value) -> Result<String, ToolError> {
    NotebookTool.call(input, &ctx(session)).await
}

/// The tool's `errorMessage`, or panic with the output.
fn refused(out: &str) -> String {
    let v: Value = serde_json::from_str(out).unwrap_or_else(|_| panic!("not json: {out}"));
    v["errorMessage"]
        .as_str()
        .unwrap_or_else(|| panic!("not refused: {out}"))
        .to_string()
}

fn item<'a>(nb: &'a Notebook, id: &str) -> &'a notebook::Item {
    nb.items
        .iter()
        .find(|i| i.id == id)
        .unwrap_or_else(|| panic!("no item {id}: {nb:?}"))
}

fn agent_row<'a>(nb: &'a Notebook, name: &str) -> &'a notebook::AgentRow {
    nb.agents
        .iter()
        .find(|a| a.name == name)
        .unwrap_or_else(|| panic!("no agent {name}: {nb:?}"))
}

fn spawn(name: &str) -> Spawn {
    Spawn {
        name: name.into(),
        role: "coder".into(),
        profile: "glm".into(),
        model: "glm-5".into(),
        cwd: "../wt/x".into(),
        branch: "2026-11-25-1".into(),
    }
}

#[test]
fn the_roadmap_schema_round_trips() {
    let nb: Notebook = serde_json::from_str(EXAMPLE).unwrap();
    assert_eq!(nb.version, 1);
    assert_eq!(
        item(&nb, "W1")
            .last_report
            .as_ref()
            .unwrap()
            .verified_evidence,
        3
    );
    let want: Value = serde_json::from_str(EXAMPLE).unwrap();
    assert_eq!(serde_json::to_value(&nb).unwrap(), want);
    // A fresh notebook is version 1 with the ROADMAP limits.
    let fresh = Notebook::default();
    assert_eq!(fresh.version, 1);
    assert_eq!(
        (fresh.limits.max_revisions, fresh.limits.max_review_fails),
        (3, 3)
    );
}

#[test]
fn a_save_is_atomic_and_rereads_the_same() {
    let tmp = tempfile::tempdir().unwrap();
    let nb: Notebook = serde_json::from_str(EXAMPLE).unwrap();
    notebook::save(tmp.path(), &nb).unwrap();
    notebook::save(tmp.path(), &nb).unwrap();
    assert_eq!(notebook::load(tmp.path()), nb);
    let left: Vec<String> = std::fs::read_dir(tmp.path().join("orchestrator"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(left, vec!["notebook.json"], "no temp file left");
    // A corrupt file is moved aside, never overwritten in place.
    std::fs::write(notebook::file(tmp.path()), "{not json").unwrap();
    assert_eq!(notebook::load(tmp.path()), Notebook::default());
    assert!(tmp.path().join("orchestrator/notebook.json.bad").exists());
}

fn short_child(code: i32) -> tokio::process::Child {
    let mut cmd = if cfg!(windows) {
        let mut c = tokio::process::Command::new("cmd");
        c.args(["/c", &format!("exit {code}")]);
        c
    } else {
        let mut c = tokio::process::Command::new("sh");
        c.args(["-c", &format!("exit {code}")]);
        c
    };
    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap()
}

fn long_child() -> tokio::process::Child {
    let (program, args) = if cfg!(windows) {
        ("cmd", ["/c", "ping -n 30 -w 1000 127.0.0.1 >nul"])
    } else {
        ("sh", ["-c", "sleep 30"])
    };
    tokio::process::Command::new(program)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap()
}

fn task(session: &Path, name: &str, notebook: bool) -> AgentTask {
    let dir = session.join("agents").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    AgentTask {
        name: name.into(),
        session_file: dir.join("main.json"),
        events_file: dir.join("events.jsonl"),
        notebook: notebook.then(|| session.to_path_buf()),
        brief: None,
    }
}

/// The system writes `agents[]`: spawn from `agent`, `working` on start, `idle` on exit,
/// `interrupted` on a kill; a base3 parent keeps no notebook.
#[tokio::test]
async fn the_system_records_spawn_start_exit_and_kill() {
    let tmp = tempfile::tempdir().unwrap();
    let session = tmp.path();
    notebook::on_spawn(session, "base3", &spawn("w0"));
    assert!(!notebook::file(session).exists(), "base3 keeps no notebook");

    notebook::on_spawn(session, "orchestrator", &spawn("coder-1"));
    let nb = notebook::load(session);
    let row = agent_row(&nb, "coder-1");
    assert_eq!(
        (row.role.as_str(), row.status.as_str(), row.session.as_str()),
        ("coder", "spawned", "agents/coder-1")
    );
    assert_eq!(
        (row.profile.as_str(), row.cwd.as_str(), row.branch.as_str()),
        ("glm", "../wt/x", "2026-11-25-1")
    );
    assert!(!row.spawned_at.is_empty());

    // Own registry: a parallel headless run's stop_all kills the global one's tasks.
    let registry = Registry::default();
    let id = registry.adopt(
        "agent coder-1",
        long_child(),
        Some(task(session, "coder-1", true)),
    );
    assert_eq!(
        agent_row(&notebook::load(session), "coder-1").status,
        "working"
    );
    registry.stop(&id).await.unwrap();
    let nb = notebook::load(session);
    assert_eq!(agent_row(&nb, "coder-1").status, "interrupted");

    notebook::on_message(session, "orchestrator", "coder-1");
    let id = registry.adopt(
        "agent coder-1",
        short_child(0),
        Some(task(session, "coder-1", true)),
    );
    registry
        .output(&id, std::time::Duration::from_secs(30))
        .await
        .unwrap();
    let nb = notebook::load(session);
    let row = agent_row(&nb, "coder-1");
    assert_eq!(row.status, "idle");
    assert!(!row.last_report_at.is_empty());
    let kinds: Vec<&str> = nb.events.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(kinds, ["spawn", "interrupt", "brief", "report"]);

    // A task without a notebook dir (a base3 parent) writes nothing.
    let other = tempfile::tempdir().unwrap();
    let id = registry.adopt(
        "agent w2",
        short_child(0),
        Some(task(other.path(), "w2", false)),
    );
    registry
        .output(&id, std::time::Duration::from_secs(30))
        .await
        .unwrap();
    assert!(!notebook::file(other.path()).exists());
}

/// D5: children die with the turn, so a `working` agent left by an earlier process reads
/// `interrupted` (and so does the item it worked on).
#[test]
fn a_working_agent_reads_interrupted_after_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let mut nb: Notebook = serde_json::from_str(EXAMPLE).unwrap();
    nb.agents[0].status = "working".into();
    nb.items[0].status = "working".into();
    let text = serde_json::to_string(&nb).unwrap();
    std::fs::create_dir_all(tmp.path().join("orchestrator")).unwrap();
    std::fs::write(notebook::file(tmp.path()), text).unwrap();
    let read = notebook::load(tmp.path());
    assert_eq!(agent_row(&read, "coder-1").status, "interrupted");
    assert_eq!(item(&read, "W1").status, "interrupted");
    assert_eq!(read.events.last().unwrap().kind, "interrupt");
}

#[tokio::test]
async fn each_action_updates_the_notebook_and_refuses_what_breaks_a_rule() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    // plan: add two, then edit one.
    let out = act(
        s,
        json!({"action": "plan", "items": [
            {"id": "W1", "title": "parser", "scope": ["src/parse/**"], "acceptance": ["A1"]},
            {"id": "W2", "title": "docs"}
        ]}),
    )
    .await
    .unwrap();
    assert!(out.contains("W1") && out.contains("W2"), "{out}");
    act(
        s,
        json!({"action": "plan", "items": [{"id": "W1", "title": "parser v2"}]}),
    )
    .await
    .unwrap();
    let nb = notebook::load(s);
    let w1 = item(&nb, "W1");
    assert_eq!(
        (w1.title.as_str(), w1.status.as_str()),
        ("parser v2", "planned")
    );
    assert_eq!(w1.scope.write, ["src/parse/**"]);
    assert_eq!(w1.acceptance, ["A1"]);

    // verdict accept: no reviewer pass and no override = refused, nothing changes.
    let why = refused(
        &act(
            s,
            json!({"action": "verdict", "item": "W1", "verdict": "accept"}),
        )
        .await
        .unwrap(),
    );
    assert!(why.contains("override_reason"), "{why}");
    assert_eq!(item(&notebook::load(s), "W1").status, "planned");
    // A pass without verified evidence is no pass either.
    let mut nb = notebook::load(s);
    nb.items[0].last_review = Some(notebook::Report {
        id: "R1".into(),
        status: "pass".into(),
        mismatches: 0,
        verified_evidence: 0,
    });
    notebook::save(s, &nb).unwrap();
    refused(
        &act(
            s,
            json!({"action": "verdict", "item": "W1", "verdict": "accept"}),
        )
        .await
        .unwrap(),
    );
    nb.items[0].last_review.as_mut().unwrap().verified_evidence = 2;
    notebook::save(s, &nb).unwrap();
    act(
        s,
        json!({"action": "verdict", "item": "W1", "verdict": "accept"}),
    )
    .await
    .unwrap();
    assert_eq!(item(&notebook::load(s), "W1").status, "accepted");
    // A closed item takes no verdict.
    act(s, json!({"action": "close", "item": "W2"}))
        .await
        .unwrap();
    assert_eq!(item(&notebook::load(s), "W2").status, "cancelled");
    refused(
        &act(
            s,
            json!({"action": "verdict", "item": "W2", "verdict": "revise"}),
        )
        .await
        .unwrap(),
    );

    // override, revise, reject on fresh items.
    act(
        s,
        json!({"action": "plan", "items": [{"id": "W3"}, {"id": "W4"}, {"id": "W5"}]}),
    )
    .await
    .unwrap();
    act(
        s,
        json!({"action": "verdict", "item": "W3", "verdict": "accept", "override_reason": "owner checked it"}),
    )
    .await
    .unwrap();
    act(
        s,
        json!({"action": "verdict", "item": "W4", "verdict": "revise"}),
    )
    .await
    .unwrap();
    act(
        s,
        json!({"action": "verdict", "item": "W5", "verdict": "reject"}),
    )
    .await
    .unwrap();
    let nb = notebook::load(s);
    assert_eq!(item(&nb, "W3").status, "accepted");
    assert_eq!(item(&nb, "W3").override_reason, "owner checked it");
    assert_eq!(item(&nb, "W4").status, "revising");
    // M6: a revision brief counts the revision, the verdict only sets the status.
    assert_eq!(item(&nb, "W4").revisions, 0);
    assert_eq!(item(&nb, "W5").status, "rejected");

    // note: 500 chars pass, 501 are refused; an unknown item is refused.
    act(
        s,
        json!({"action": "note", "item": "W4", "text": "x".repeat(500)}),
    )
    .await
    .unwrap();
    let why = refused(
        &act(
            s,
            json!({"action": "note", "item": "W4", "text": "x".repeat(501)}),
        )
        .await
        .unwrap(),
    );
    assert!(why.contains("500"), "{why}");
    assert_eq!(item(&notebook::load(s), "W4").notes.len(), 1);
    let why = refused(
        &act(s, json!({"action": "note", "item": "W9", "text": "hi"}))
            .await
            .unwrap(),
    );
    assert!(why.contains("W9"), "{why}");
    refused(
        &act(
            s,
            json!({"action": "verdict", "item": "W9", "verdict": "revise"}),
        )
        .await
        .unwrap(),
    );

    // close an agent: it stays listed as closed and takes no more send_message.
    notebook::on_spawn(s, "orchestrator", &spawn("coder-1"));
    assert_eq!(notebook::closed_refusal(s, "coder-1"), None);
    act(s, json!({"action": "close", "agent": "coder-1"}))
        .await
        .unwrap();
    assert_eq!(agent_row(&notebook::load(s), "coder-1").status, "closed");
    assert!(
        notebook::closed_refusal(s, "coder-1")
            .unwrap()
            .contains("closed")
    );
    refused(
        &act(s, json!({"action": "close", "agent": "nobody"}))
            .await
            .unwrap(),
    );

    // view: default = digest; filters return the matching rows only.
    let view = act(s, json!({"action": "view"})).await.unwrap();
    assert!(view.starts_with(DIGEST_HEADER), "{view}");
    let view: Value = serde_json::from_str(
        &act(s, json!({"action": "view", "item": "W4"}))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(view["items"].as_array().unwrap().len(), 1, "{view}");
    assert_eq!(view["items"][0]["id"], "W4");
    let view: Value = serde_json::from_str(
        &act(s, json!({"action": "view", "status": "accepted"}))
            .await
            .unwrap(),
    )
    .unwrap();
    let ids: Vec<&str> = view["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["W1", "W3"]);
    let view: Value = serde_json::from_str(
        &act(s, json!({"action": "view", "agent": "coder-1"}))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(view["agents"][0]["status"], "closed", "{view}");

    // Bad shapes are parameter errors, not refusals.
    for bad in [
        json!({"action": "fly"}),
        json!({}),
        json!({"action": "verdict", "item": "W4", "verdict": "maybe"}),
        json!({"action": "plan"}),
        json!({"action": "plan", "items": [{"title": "no id"}]}),
        json!({"action": "close"}),
        json!({"action": "note", "item": "W4"}),
    ] {
        assert!(
            matches!(act(s, bad.clone()).await, Err(ToolError::Invalid(_))),
            "{bad}"
        );
    }
    let kinds: Vec<String> = notebook::load(s)
        .events
        .iter()
        .map(|e| e.kind.clone())
        .collect();
    assert!(kinds.contains(&"verdict".to_string()), "{kinds:?}");
}

#[tokio::test]
async fn send_message_to_a_closed_agent_is_refused_before_it_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    let dir = s.join("agents").join("coder-1");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("agent.json"),
        r#"{"description":"d","model":"m","agent":"coder"}"#,
    )
    .unwrap();
    notebook::on_spawn(s, "orchestrator", &spawn("coder-1"));
    act(s, json!({"action": "close", "agent": "coder-1"}))
        .await
        .unwrap();
    let out = harness::tools::agents::SendMessage
        .call(json!({"to": "coder-1", "message": "one more fix"}), &ctx(s))
        .await
        .unwrap();
    let why = refused(&out);
    assert!(why.contains("coder-1") && why.contains("closed"), "{why}");
    assert!(!dir.join("events.jsonl").exists(), "nothing was started");
}

fn busy_notebook() -> Notebook {
    let mut nb: Notebook = serde_json::from_str(EXAMPLE).unwrap();
    let mut done = nb.items[0].clone();
    done.id = "W2".into();
    done.status = "accepted".into();
    done.title = "finished work".into();
    nb.items.push(done);
    let mut closed = nb.agents[0].clone();
    closed.name = "old-1".into();
    closed.status = "closed".into();
    nb.agents.push(closed);
    nb
}

#[test]
fn the_digest_lists_active_rows_and_strikes_within_the_cap() {
    let nb = busy_notebook();
    let text = digest(&nb, 2, 2000);
    assert!(text.starts_with(DIGEST_HEADER), "{text}");
    assert!(
        DIGEST_HEADER
            == "Notebook digest (authoritative, replaces anything older in this conversation)"
    );
    for part in [
        "W1",
        "in_review",
        "coder-1",
        "reviewer-1",
        "Open strikes: 2",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(
        !text.contains("finished work"),
        "accepted items are not active: {text}"
    );
    assert!(
        !text.contains("old-1"),
        "closed agents are not active: {text}"
    );
    // Capped: never longer than the cap, and it says how to read the rest.
    let mut many = nb.clone();
    for n in 0..60 {
        let mut it = nb.items[0].clone();
        it.id = format!("X{n}");
        many.items.push(it);
    }
    let capped = digest(&many, 0, 400);
    assert!(capped.chars().count() <= 400, "{}", capped.chars().count());
    assert!(capped.contains("notebook {action: \"view\"}"), "{capped}");
    assert_eq!(digest_cap(Some("500")), 500);
    for unset in [None, Some(""), Some("x"), Some("0")] {
        assert_eq!(digest_cap(unset), 2000, "{unset:?}");
    }
}

#[test]
fn digest_note_turn_prompt_and_do_instead_serve_the_orchestrator_only() {
    use harness::roles::Role;
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    let orch = Some(Role::Orchestrator);
    assert_eq!(notebook::digest_note(s, orch), None, "empty notebook");
    assert_eq!(notebook::turn_prompt(s, orch, "go".into()), "go");
    notebook::save(s, &busy_notebook()).unwrap();
    let note = notebook::digest_note(s, orch).unwrap();
    assert!(note.starts_with(DIGEST_HEADER), "{note}");
    let prompt = notebook::turn_prompt(s, orch, "go".into());
    assert!(
        prompt.starts_with(&format!("<system>{DIGEST_HEADER}")),
        "{prompt}"
    );
    assert!(prompt.ends_with("</system>\n\ngo"), "{prompt}");
    for other in [None, Some(Role::Scout), Some(Role::Coder)] {
        assert_eq!(notebook::digest_note(s, other), None);
        assert_eq!(notebook::turn_prompt(s, other, "go".into()), "go");
    }
    // do_instead names the owner of the item whose scope holds the refused path.
    let refusal = |path: &str| Refusal {
        role: Role::Orchestrator,
        tool: "str_replace".into(),
        paths: vec![path.into()],
        classes: vec![common::policy::Class::Source],
        reason: "r".into(),
        kind: None,
        layer: 2,
        restored: false,
        quarantined: false,
    };
    // M7a: both forms are the brief the orchestrator must send (a free `message`/`prompt` to a
    // role child is refused by the brief guard).
    let owned = notebook::do_instead(s, &refusal("crates/bot/src/x/mod.rs"));
    assert!(
        owned.contains(
            "send_message {to: \"coder-1\", brief: {work_item: \"W1\", kind: \"revision\""
        ),
        "{owned}"
    );
    let free = notebook::do_instead(s, &refusal("crates/other.rs"));
    assert!(
        free.contains("agent {agent: \"coder\", cwd: ") && free.contains("brief: {"),
        "{free}"
    );
    for text in [&owned, &free] {
        assert!(
            !text.contains("message: \"") && !text.contains("prompt"),
            "{text}"
        );
    }
    let none = tempfile::tempdir().unwrap();
    assert!(
        notebook::do_instead(none.path(), &refusal("crates/bot/src/x/mod.rs"))
            .starts_with("delegate.")
    );
}

/// One model response holding every `(id, tool, args)` call, in order.
fn calls_reply(calls: &[(&str, &str, Value)]) -> Reply {
    let calls: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(i, (id, name, args))| {
            json!({"index": i, "id": id, "type": "function",
                   "function": {"name": name, "arguments": args.to_string()}})
        })
        .collect();
    let mut frames = vec![frame(json!({"tool_calls": calls}), None)];
    frames.extend(finish("tool_calls"));
    Reply::Sse(frames)
}

fn overflow_reply() -> Reply {
    Reply::Status(
        StatusCode::BAD_REQUEST,
        json!({"error": {"message": "This model's maximum context length is 131072 tokens."}})
            .to_string(),
    )
}

async fn run_as(
    base: &str,
    tools: Vec<Box<dyn Tool>>,
    agent_id: &str,
    cwd: &Path,
    session_dir: &Path,
) -> RunState {
    let mut runner = LlmRunner::new(
        connect_to(base),
        tools,
        Box::new(|_: &Path, _: &str| "You are a test agent.".into()),
    );
    let agent = agent::resolve(agent_id, None).unwrap();
    runner
        .run(
            Turn {
                agent: &agent,
                prompt: "do it",
                previous: None,
                cwd,
                session_dir,
                read_allow: &[],
                read_allow_all: true,
            },
            &mut TestHost::default(),
        )
        .await
        .unwrap()
}

fn user_texts(state: &RunState) -> Vec<String> {
    state
        .messages
        .iter()
        .filter_map(|m| match m {
            Message::User(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn tool_output(state: &RunState, id: &str) -> String {
    state
        .messages
        .iter()
        .find_map(|m| match m {
            Message::Tool {
                tool_call_id,
                content,
            } if tool_call_id == id => Some(content.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no tool result {id}: {:#?}", state.messages))
}

#[tokio::test]
async fn the_digest_follows_a_forced_compaction() {
    let tmp = tempfile::tempdir().unwrap();
    let plan = json!({"action": "plan", "items": [{"id": "W7", "title": "compaction probe"}]});
    let (base, mock) = serve(vec![
        calls_reply(&[("c1", "notebook", plan)]),
        overflow_reply(),
        text_reply("Done."),
    ])
    .await;
    let state = run_as(
        &base,
        vec![Box::new(NotebookTool)],
        "orchestrator",
        tmp.path(),
        tmp.path(),
    )
    .await;
    assert_eq!(mock.calls(), 3);
    let users = user_texts(&state);
    let summary = users
        .iter()
        .position(|u| u.starts_with("<conversation_summary>"))
        .unwrap_or_else(|| panic!("no compaction: {users:#?}"));
    let digest = users
        .iter()
        .rposition(|u| u.starts_with(&format!("<system>{DIGEST_HEADER}")))
        .unwrap_or_else(|| panic!("no digest note: {users:#?}"));
    assert!(digest > summary, "the note follows the summary: {users:#?}");
    assert!(users[digest].contains("W7"), "{}", users[digest]);
}

#[tokio::test]
async fn the_digest_heads_the_orchestrator_prompt_and_leaves_base3_alone() {
    let tmp = tempfile::tempdir().unwrap();
    notebook::save(tmp.path(), &busy_notebook()).unwrap();
    let (base, _) = serve(vec![text_reply("ok"), text_reply("ok")]).await;
    let state = run_as(&base, vec![], "orchestrator", tmp.path(), tmp.path()).await;
    let first = &user_texts(&state)[0];
    assert!(
        first.starts_with(&format!("<system>{DIGEST_HEADER}")),
        "{first}"
    );
    assert!(first.ends_with("do it"), "{first}");
    let state = run_as(&base, vec![], "base3", tmp.path(), tmp.path()).await;
    assert_eq!(user_texts(&state)[0], "do it");
}

/// `agent_state` (M2 guard): a child cannot read the thread's notebook; the orchestrator's own
/// file tools cannot write it (only the `notebook` tool does).
#[tokio::test]
async fn a_child_cannot_read_the_notebook_and_file_tools_cannot_write_it() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let session = tmp.path().join("sessions").join("42");
    std::fs::create_dir_all(&repo).unwrap();
    notebook::save(&session, &busy_notebook()).unwrap();
    let path = notebook::file(&session).to_string_lossy().into_owned();
    let before = std::fs::read(&path).unwrap();
    let child = session.join("agents").join("scout-1");
    std::fs::create_dir_all(&child).unwrap();
    let (base, _) = serve(vec![
        calls_reply(&[("r1", "read_files", json!({"paths": [path]}))]),
        text_reply("Done."),
    ])
    .await;
    let state = run_as(
        &base,
        vec![Box::new(harness::tools::files::ReadFiles)],
        "scout",
        &repo,
        &child,
    )
    .await;
    assert_eq!(
        tool_output(&state, "r1"),
        format!(
            "[BLOCKED] policy: agent_state files are not readable by the scout role; authorized: [orchestrator]; next: {} [guard: file_read]",
            harness::policy_guard::REPORT_BLOCKED
        )
    );
    for (id, tool, args) in [
        ("w1", "write_file", json!({"path": path, "content": "{}"})),
        (
            "w2",
            "str_replace",
            json!({"path": path, "replacements": [{"oldString": "W1", "newString": "W9"}]}),
        ),
    ] {
        let (base, _) = serve(vec![calls_reply(&[(id, tool, args)])]).await;
        let state = run_as(
            &base,
            vec![
                Box::new(harness::tools::edit::WriteFile),
                Box::new(harness::tools::edit::StrReplace),
            ],
            "orchestrator",
            &repo,
            &session,
        )
        .await;
        let out = tool_output(&state, id);
        assert!(out.starts_with(VIOLATION), "{out}");
        assert!(out.contains("class: agent_state"), "{out}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}

/// O.M7c (docs/orchestrator.md#phase): the bot's `orchestrator/turn.json` is the Notebook `task`
/// the orchestrator reads (load, digest, `view`); a stale task stored in notebook.json loses to
/// it, and the digest heads an orchestrator turn as soon as the task alone is set.
#[test]
fn the_notebook_task_comes_from_the_bots_turn_file() {
    use harness::roles::Role;
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    assert_eq!(
        notebook::digest_note(s, Some(Role::Orchestrator)),
        None,
        "nothing yet"
    );
    let mut nb = Notebook::default();
    nb.task.phase = "stale".into();
    notebook::save(s, &nb).unwrap();
    assert_eq!(
        notebook::load(s).task.phase,
        "stale",
        "no turn file: the stored task"
    );
    let task = common::orchestrator_turn::Task {
        title: "add a login page".into(),
        phase: "design".into(),
        design_doc: "docs/designs/login.md".into(),
        base_sha: String::new(),
        ..Default::default()
    };
    common::orchestrator_turn::write(s, &task).unwrap();
    assert_eq!(notebook::load(s).task, task);
    let note =
        notebook::digest_note(s, Some(Role::Orchestrator)).expect("the task alone heads the turn");
    assert!(
        note.contains(
            "Task: add a login page (phase design, design docs/designs/login.md, base -)"
        ),
        "{note}"
    );
    assert_eq!(notebook::digest_note(s, Some(Role::Coder)), None);
}

/// D4 (docs/orchestrator.md#merge-and-handover): a handover while main was not merged reads
/// every merged item `handed_to_owner` and names the integration branch; an item still
/// `accepted` (not merged) keeps blocking it.
#[tokio::test]
async fn handover_hands_merged_items_to_the_owner_and_names_the_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    common::orchestrator_turn::write(
        s,
        &common::orchestrator_turn::Task {
            title: "t".into(),
            phase: "implementing".into(),
            work_dir: "/wt/2026-11-27-101500".into(),
            work_branch: "2026-11-27-101500".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let mut nb = Notebook::default();
    nb.items.push(notebook::Item {
        id: "W1".into(),
        status: "accepted".into(),
        owner_agent: "coder-1".into(),
        ..Default::default()
    });
    notebook::save(s, &nb).unwrap();
    let e = refused(&act(s, json!({"action": "handover"})).await.unwrap());
    assert!(e.contains("W1 is accepted: merge it"), "{e}");
    nb.items[0].status = "merged".into();
    notebook::save(s, &nb).unwrap();
    let out: Value =
        serde_json::from_str(&act(s, json!({"action": "handover"})).await.unwrap()).unwrap();
    assert_eq!(out["handover"], true, "{out}");
    let h = common::orchestrator_turn::read_handover(s).expect("written");
    assert_eq!(h.items, ["W1 handed_to_owner"]);
    assert_eq!(
        (h.branch.as_str(), h.main.as_str()),
        ("2026-11-27-101500", "owner")
    );
    assert_eq!(item(&notebook::load(s), "W1").status, "handed_to_owner");
}

/// W2: in place `verdict accept` reads `merged` (agent-owned or agentless); worktree mode `accepted`.
#[tokio::test]
async fn in_place_verdict_accept_marks_merged_and_handover_passes() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    let mut nb = Notebook::default();
    for (id, owner) in [("W1", ""), ("W2", "coder-1")] {
        nb.items.push(notebook::Item {
            id: id.into(),
            status: "in_review".into(),
            owner_agent: owner.into(),
            ..Default::default()
        });
    }
    notebook::save(s, &nb).unwrap();
    let accept = |id: &str| json!({"action": "verdict", "item": id, "verdict": "accept", "override_reason": "git-only"});
    act(s, accept("W1")).await.unwrap();
    assert_eq!(item(&notebook::load(s), "W1").status, "accepted");
    let _ip = crate::in_place_seam();
    act(s, accept("W2")).await.unwrap();
    assert_eq!(item(&notebook::load(s), "W2").status, "merged");
    nb = notebook::load(s);
    nb.items[0].status = "in_review".into();
    notebook::save(s, &nb).unwrap();
    act(s, accept("W1")).await.unwrap();
    assert_eq!(item(&notebook::load(s), "W1").status, "merged");
    let out = act(s, json!({"action": "handover"})).await.unwrap();
    assert!(!out.contains("errorMessage"), "{out}");
    assert_ne!(item(&notebook::load(s), "W1").status, "cancelled");
}

/// W1-e: a handover while the owner has not answered the merge card (`merge_request.json`) is
/// refused; once the request is gone (`keep branch` deletes it) it hands the branch over.
#[tokio::test]
async fn handover_is_refused_while_a_merge_request_is_pending() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    common::orchestrator_turn::write(
        s,
        &common::orchestrator_turn::Task {
            title: "t".into(),
            phase: "implementing".into(),
            work_dir: "/wt/2026-11-27-101500".into(),
            work_branch: "2026-11-27-101500".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let mut nb = Notebook::default();
    nb.items.push(notebook::Item {
        id: "W1".into(),
        status: "merged".into(),
        owner_agent: "coder-1".into(),
        ..Default::default()
    });
    notebook::save(s, &nb).unwrap();
    let request = s.join("orchestrator").join("merge_request.json");
    std::fs::write(
        &request,
        json!({"branch": "2026-11-27-101500", "head": "abc", "asked_at": 1}).to_string(),
    )
    .unwrap();
    let e = refused(&act(s, json!({"action": "handover"})).await.unwrap());
    assert_eq!(
        e,
        "[BLOCKED] handover: the owner has not answered the merge card yet; end your turn [guard: merge]"
    );
    assert!(common::orchestrator_turn::read_handover(s).is_none());
    std::fs::remove_file(&request).unwrap();
    std::fs::write(
        s.join("orchestrator").join("merge_declined.json"),
        json!({"branch": "2026-11-27-101500", "head": "abc", "at": 2}).to_string(),
    )
    .unwrap();
    let out: Value =
        serde_json::from_str(&act(s, json!({"action": "handover"})).await.unwrap()).unwrap();
    assert_eq!(out["handover"], true, "{out}");
    let h = common::orchestrator_turn::read_handover(s).expect("written");
    assert_eq!(h.main, "owner");
}

/// A revision brief of W1 to its owner coder-1, with `reason` when given.
fn revision(reason: Option<&str>) -> harness::brief::Brief {
    let mut v = json!({
        "work_item": "W1",
        "kind": "revision",
        "specialty": "backend",
        "goal": "Cover the empty-input branch.",
        "files": {"read": ["src/lib.rs"], "write": ["src/x/**"]},
        "acceptance": [{"id": "A1", "criterion": "x parses", "verify": "cargo test x::"}],
        "report": {"required": ["modified", "evidence"]},
        "revision": {"of_report": "R3", "defects": [
            {"id": "D1", "where": "src/x/mod.rs:12", "what": "uncovered", "evidence": "E1"}]}
    });
    if let Some(r) = reason {
        v["reason"] = json!(r);
    }
    harness::brief::parse(&v, "coder").unwrap_or_else(|e| panic!("{e}: {v}"))
}

/// A session where coder-1 owns W1 at the cap (`revisions` 3 of 3) with `status`.
fn at_cap(s: &Path, status: &str) {
    notebook::on_spawn(s, "orchestrator", &spawn("coder-1"));
    let mut nb = notebook::load(s);
    nb.items.push(notebook::Item {
        id: "W1".into(),
        status: status.into(),
        owner_agent: "coder-1".into(),
        revisions: 3,
        review_fails: 2,
        ..Default::default()
    });
    nb.agents[0].items = vec!["W1".into()];
    notebook::save(s, &nb).unwrap();
}

/// W5 (docs/orchestrator.md#revision-loops): at the cap, one more revision to the same owner
/// with `reason`, once per item; it spends the re-planned cycle and shows at handover.
#[tokio::test]
async fn a_capped_item_takes_one_extra_revision_with_reason_then_only_the_owner() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    at_cap(s, "revising");
    let err = notebook::brief_check(s, Some("coder-1"), "coder", &revision(None)).unwrap_err();
    for w in [
        "max_revisions 3",
        "one more revision to coder-1 with reason",
        "once per item",
    ] {
        assert!(err.contains(w), "{w:?} not in {err}");
    }
    let blank = revision(Some("  "));
    notebook::brief_check(s, Some("coder-1"), "coder", &blank).unwrap_err();
    let extra = revision(Some("small coverage follow-up; coder-1 has the context"));
    notebook::brief_check(s, Some("coder-1"), "coder", &extra).unwrap();
    notebook::on_brief(s, "orchestrator", "coder-1", "coder", &extra);
    let nb = notebook::load(s);
    let w1 = item(&nb, "W1");
    assert_eq!((w1.revisions, w1.replanned), (4, true));
    assert_eq!(w1.status, "revising");
    let err = notebook::brief_check(s, Some("coder-1"), "coder", &extra).unwrap_err();
    assert!(
        err.contains("after its re-planned cycle") && !err.contains("one more revision"),
        "{err}"
    );
    // Handover lists the extra revision with its reason.
    common::orchestrator_turn::write(
        s,
        &common::orchestrator_turn::Task {
            title: "t".into(),
            phase: "implementing".into(),
            work_dir: "/wt/2026-11-28-101500".into(),
            work_branch: "2026-11-28-101500".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let mut nb = notebook::load(s);
    nb.items[0].status = "merged".into();
    notebook::save(s, &nb).unwrap();
    let out: Value =
        serde_json::from_str(&act(s, json!({"action": "handover"})).await.unwrap()).unwrap();
    assert_eq!(out["handover"], true, "{out}");
    let h = common::orchestrator_turn::read_handover(s).expect("written");
    assert_eq!(
        h.overrides,
        ["W1: extra revision: small coverage follow-up; coder-1 has the context"]
    );
}

// ---- P3: worktree cleanup on close and handover (docs/designs/worktree-lifecycle.md) ----

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn commit(dir: &Path, file: &str) {
    std::fs::write(dir.join(file), file).unwrap();
    git(dir, &["add", file]);
    git(dir, &["commit", "-q", "-m", file]);
}

/// `<repo>-wt/<name>` on a new branch `<name>` from main.
fn add_wt(main: &Path, name: &str) -> std::path::PathBuf {
    let wt = common::worktree_gc::wt_root(main).join(name);
    git(
        main,
        &[
            "worktree",
            "add",
            "-q",
            wt.to_str().unwrap(),
            "-b",
            name,
            "main",
        ],
    );
    wt
}

/// Set `dir`'s mtime `secs` into the past (older than the orphan sweep's age floor).
fn age(dir: &Path, secs: u64) {
    let mut open = std::fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_WRITE_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS (a directory handle).
        open.access_mode(0x100).custom_flags(0x0200_0000);
    }
    #[cfg(not(windows))]
    open.read(true);
    let at = std::time::SystemTime::now() - std::time::Duration::from_secs(secs);
    open.open(dir).unwrap().set_modified(at).unwrap();
}

struct Repo {
    _tmp: tempfile::TempDir,
    main: std::path::PathBuf,
    /// The integration worktree on `int`: the orchestrator's cwd.
    int: std::path::PathBuf,
    session: std::path::PathBuf,
}

impl Repo {
    fn ctx(&self) -> ToolCtx {
        ToolCtx {
            cwd: self.int.clone(),
            session_dir: self.session.clone(),
            read_allow: vec![],
            read_allow_all: true,
        }
    }
    async fn act(&self, input: Value) -> Value {
        let out = NotebookTool.call(input, &self.ctx()).await.unwrap();
        serde_json::from_str(&out).unwrap_or_else(|_| panic!("{out}"))
    }
    /// A recorded child `name` in its own worktree with one commit; `merged` merges it into `int`.
    fn child(&self, name: &str, merged: bool) -> std::path::PathBuf {
        let wt = add_wt(&self.main, name);
        commit(&wt, &format!("{name}.txt"));
        if merged {
            git(&self.int, &["merge", "-q", "--no-ff", "--no-edit", name]);
        }
        notebook::on_spawn(
            &self.session,
            "orchestrator",
            &Spawn {
                name: name.into(),
                role: "coder".into(),
                profile: String::new(),
                model: String::new(),
                cwd: wt.to_string_lossy().into_owned(),
                branch: name.into(),
            },
        );
        wt
    }
    fn has_branch(&self, name: &str) -> bool {
        !git(&self.main, &["branch", "--list", name]).is_empty()
    }
}

fn repo() -> Repo {
    let tmp = tempfile::tempdir().unwrap();
    let main = tmp.path().join("repo");
    std::fs::create_dir_all(&main).unwrap();
    git(&main, &["init", "-q", "-b", "main"]);
    git(&main, &["config", "core.autocrlf", "false"]);
    commit(&main, "a.txt");
    let int = add_wt(&main, "int");
    let session = tmp.path().join("sessions").join("7");
    std::fs::create_dir_all(&session).unwrap();
    Repo {
        _tmp: tmp,
        main,
        int,
        session,
    }
}

/// D4 (docs/designs/cpp-feedback-guards.md): with no task `work_branch`, the first `plan` records
/// the cwd's work branch as `into_branch`; a later plan on another branch keeps it; a task with a
/// `work_branch` records nothing.
#[tokio::test]
async fn the_first_plan_records_the_cwds_branch_as_into_branch() {
    let r = repo();
    let plan = json!({"action": "plan", "items": [{"id": "W1"}]});
    r.act(plan.clone()).await;
    assert_eq!(notebook::load(&r.session).into_branch, "int");
    git(&r.int, &["switch", "-q", "-c", "other"]);
    r.act(plan.clone()).await;
    assert_eq!(notebook::load(&r.session).into_branch, "int", "kept");
    let fresh = repo();
    common::orchestrator_turn::write(
        &fresh.session,
        &common::orchestrator_turn::Task {
            work_branch: "int".into(),
            ..Default::default()
        },
    )
    .unwrap();
    fresh.act(plan).await;
    assert_eq!(notebook::load(&fresh.session).into_branch, "");
}

/// P3-A3: close of a merged child removes its worktree and branch; of an unmerged child keeps it
/// and names why; with cleanup off nothing is removed.
#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn close_removes_a_merged_childs_worktree_and_keeps_an_unmerged_one() {
    let _g = crate::merge::cleanup_lock();
    let r = repo();
    let done = r.child("c-done", true);
    let open = r.child("c-open", false);
    let out = r.act(json!({"action": "close", "agent": "c-done"})).await;
    assert_eq!(out["cleanup"], "removed", "{out}");
    assert!(!done.exists() && !r.has_branch("c-done"));
    let row = agent_row(&notebook::load(&r.session), "c-done").clone();
    assert_eq!((row.status.as_str(), row.cwd.as_str()), ("closed", ""));
    let out = r.act(json!({"action": "close", "agent": "c-open"})).await;
    assert_eq!(out["status"], "closed", "{out}");
    assert_eq!(out["cleanup"], "kept: unmerged into int", "{out}");
    assert!(open.exists() && r.has_branch("c-open"));
    // Cleanup off: a merged child is kept as well.
    let off = r.child("c-off", true);
    unsafe { std::env::set_var(common::worktree_gc::CLEANUP_ENV, "0") };
    let out = r.act(json!({"action": "close", "agent": "c-off"})).await;
    unsafe { std::env::remove_var(common::worktree_gc::CLEANUP_ENV) };
    assert_eq!(out["cleanup"], "kept: cleanup off", "{out}");
    assert!(off.exists() && r.has_branch("c-off"));
}

/// D3: close of a merged child keeps its worktree while another running agent of this process
/// works inside it (`kept: running in <names>`); once that agent ends, close removes it.
#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn close_keeps_a_merged_worktree_another_running_agent_works_in() {
    let _g = crate::merge::cleanup_lock();
    let r = repo();
    let done = r.child("c-busy", true);
    let name = "reviewer-d3-close";
    let dir = harness::tools::agents::agents_dir(&r.session).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("agent.json"),
        json!({"description": "d", "model": "m", "agent": "reviewer", "cwd": done.to_string_lossy()})
            .to_string(),
    )
    .unwrap();
    let registry = harness::tools::background::global();
    let id = registry.adopt(
        "agent reviewer",
        long_child(),
        Some(task(&r.session, name, false)),
    );
    let out = r.act(json!({"action": "close", "agent": "c-busy"})).await;
    registry.stop(&id).await.unwrap();
    assert_eq!(out["cleanup"], format!("kept: running in {name}"), "{out}");
    assert!(done.exists() && r.has_branch("c-busy"));
    let out = r.act(json!({"action": "close", "agent": "c-busy"})).await;
    assert_eq!(out["cleanup"], "removed", "{out}");
    assert!(!done.exists());
}

/// P3-A3: handover removes merged rows and old merged orphans, skips a young orphan, and writes
/// every kept one (never the integration tree) into `leftovers`.
#[tokio::test]
#[allow(
    clippy::await_holding_lock,
    reason = "serializes tests sharing process-wide env; each tokio::test has its own runtime"
)]
async fn handover_sweeps_rows_and_old_orphans_and_records_leftovers() {
    let _g = crate::merge::cleanup_lock();
    let r = repo();
    let done = r.child("c-done", true);
    let open = r.child("c-open", false);
    let orphan = add_wt(&r.main, "orphan");
    let stale = add_wt(&r.main, "stale");
    commit(&stale, "s.txt");
    let young = add_wt(&r.main, "young");
    for dir in [&orphan, &stale, &done, &open, &r.int] {
        age(dir, 3600);
    }
    let out = r.act(json!({"action": "handover"})).await;
    assert_eq!(out["handover"], true, "{out}");
    assert!(!done.exists() && !r.has_branch("c-done"));
    assert!(!orphan.exists() && !r.has_branch("orphan"));
    assert!(young.exists() && open.exists() && stale.exists() && r.int.exists());
    let mut want = vec![
        format!("{} c-open: unmerged into int", open.display()),
        format!("{} stale: unmerged into main", stale.display()),
    ];
    let h = common::orchestrator_turn::read_handover(&r.session).expect("written");
    let mut got = h.leftovers.clone();
    // `worktree list` prints `/` separators: compare paths loosely.
    let norm = |v: &mut Vec<String>| {
        for s in v.iter_mut() {
            *s = s.replace('\\', "/").to_lowercase();
        }
        v.sort();
    };
    norm(&mut got);
    norm(&mut want);
    assert_eq!(got, want, "{out}");
    assert_eq!(out["leftovers"], json!(h.leftovers));
    assert_eq!(
        agent_row(&notebook::load(&r.session), "c-done").status,
        "closed"
    );
}

/// W5: a stuck item (the same defect twice) never takes the extra revision, reason or not.
#[test]
fn a_stuck_item_refuses_the_extra_revision_even_with_reason() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    at_cap(s, "stuck");
    let extra = revision(Some("one more try"));
    let err = notebook::brief_check(s, Some("coder-1"), "coder", &extra).unwrap_err();
    assert!(
        err.contains("stuck") && !err.contains("one more revision"),
        "{err}"
    );
    assert!(!item(&notebook::load(s), "W1").replanned);
}

fn stored_record(session: &Path, name: &str, head: &str) {
    let dir = session.join("agents").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let record = harness::brief::BriefRecord {
        brief: harness::brief::parse(
            &json!({"work_item": "W1", "kind": "new", "goal": "g",
                "files": {"write": ["src/**"]},
                "acceptance": [{"id": "A1", "criterion": "c", "verify": "v"}]}),
            "coder",
        )
        .unwrap(),
        role: "coder".into(),
        seq: 2,
        report_head: head.into(),
        ..Default::default()
    };
    harness::brief::write_record(&dir, &record);
}

/// D3: accept notes the reviewer's verified evidence ids and the branch head.
#[tokio::test]
async fn accept_notes_the_reviewer_evidence_and_head() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    act(s, json!({"action": "plan", "items": [{"id": "W1"}]}))
        .await
        .unwrap();
    stored_record(s, "coder-1", "5b68f3f5aabbccdd");
    let mut nb = notebook::load(s);
    nb.items[0].owner_agent = "coder-1".into();
    nb.items[0].review_evidence = vec!["E2".into(), "E5".into()];
    nb.items[0].last_review = Some(notebook::Report {
        id: "R1".into(),
        status: "pass".into(),
        mismatches: 0,
        verified_evidence: 2,
    });
    notebook::save(s, &nb).unwrap();
    act(
        s,
        json!({"action": "verdict", "item": "W1", "verdict": "accept"}),
    )
    .await
    .unwrap();
    let it = item(&notebook::load(s), "W1").clone();
    assert_eq!(it.status, "accepted");
    assert_eq!(it.notes.last().unwrap().text, "accepted: E2,E5 @ 5b68f3f5");
}

/// B4: a commit-only revision after `accepted` (no file content change vs the reviewed head) keeps
/// `accepted`; a content change goes back to `reported`.
#[tokio::test]
async fn accepted_survives_a_content_free_report_but_not_a_changed_one() {
    let r = repo();
    r.act(json!({"action": "plan", "items": [{"id": "W1"}]}))
        .await;
    let wt = r.child("c1", false);
    let reviewed = git(&wt, &["rev-parse", "HEAD"]);
    for (changed, want) in [(false, "accepted"), (true, "reported")] {
        let mut nb = notebook::load(&r.session);
        nb.items[0].status = "accepted".into();
        nb.items[0].owner_agent = "c1".into();
        notebook::save(&r.session, &nb).unwrap();
        if changed {
            commit(&wt, "more.txt");
        } else {
            git(&wt, &["commit", "-q", "--allow-empty", "-m", "msg only"]);
        }
        let head = git(&wt, &["rev-parse", "HEAD"]);
        let dir = r.session.join("agents").join("c1");
        std::fs::create_dir_all(&dir).unwrap();
        harness::brief::write_record(
            &dir,
            &harness::brief::BriefRecord {
                role: "coder".into(),
                base: reviewed.clone(),
                report_head: head,
                tree: wt.to_string_lossy().into_owned(),
                seq: 2,
                ..Default::default()
            },
        );
        let a = harness::brief::Attestation {
            work_item: "W1".into(),
            report_id: "R2".into(),
            status: "done".into(),
            ..Default::default()
        };
        notebook::on_report(&r.session, "orchestrator", "c1", "coder", &a, &[]);
        assert_eq!(item(&notebook::load(&r.session), "W1").status, want);
    }
}

/// D3: `view agent=<name>` shows the stored result's path and digest; `full: true` its text.
#[tokio::test]
async fn view_agent_full_returns_the_stored_result() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    stored_record(s, "coder-1", "");
    let text = "Did it.\n\nSAENGHARNESS_REPORT {\"work_item\":\"W1\",\"status\":\"done\"}";
    std::fs::write(s.join("agents/coder-1/result-R2.md"), text).unwrap();
    let v: Value = serde_json::from_str(
        &act(s, json!({"action": "view", "agent": "coder-1"}))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(v["result"]["file"], "agents/coder-1/result-R2.md");
    assert!(
        v["result"]["digest"]
            .as_str()
            .unwrap()
            .contains("status done")
    );
    assert!(v["result"].get("text").is_none());
    let v: Value = serde_json::from_str(
        &act(
            s,
            json!({"action": "view", "agent": "coder-1", "full": true}),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(v["result"]["text"], text);
}
