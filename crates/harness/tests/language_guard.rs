//! English-only LLM<->LLM guard (ROADMAP D11/D12, TODO.md O.R2): `agent`/`send_message` text
//! refused before a child starts, a child's final answer sent back for rewrite (at most
//! `MAX_LANGUAGE_REWRITES`), then passed flagged `[NOT_ENGLISH]`. A top-level run answering the
//! owner is never checked. docs/orchestrator.md#language-guard; live smoke S11.268.

use std::path::Path;

use common::llm::Message;
use harness::agent::{self, Runner, Turn};
use harness::run::{LlmRunner, MAX_LANGUAGE_REWRITES};
use harness::session::{Output, RunState};
use harness::tools::agents::{self, AgentTool, SendMessage};
use harness::tools::{Tool, ToolCtx};
use serde_json::json;

use crate::agent_loop::{TestHost, connect_to, serve, text_reply};

/// Thai "sawasdee", built from escapes (no Thai literal in source).
const THAI: &str = "\u{0E2A}\u{0E27}\u{0E31}\u{0E2A}\u{0E14}\u{0E35}";

fn ctx(root: &Path) -> ToolCtx {
    ToolCtx {
        cwd: root.join("repo"),
        session_dir: root.join("s"),
        read_allow: vec![root.join("s")],
        read_allow_all: false,
    }
}

#[tokio::test]
async fn a_non_english_brief_is_refused_and_no_agent_folder_exists() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    let out = AgentTool
        .call(
            json!({"description": "d", "prompt": format!("Translate {THAI} now"), "name": "w1", "read_only": true}),
            &c,
        )
        .await
        .unwrap();
    assert!(out.contains("[BLOCKED] language"), "{out}");
    assert!(out.contains("backticks"), "{out}");
    assert!(out.contains("[guard: language]"), "{out}");
    // Design role-guidebook D3: only the orchestrator writes non-English, to the owner.
    assert!(out.contains("authorized: [orchestrator]; next: "), "{out}");
    assert!(
        !agents::agents_dir(&c.session_dir).join("w1").exists(),
        "a refused brief left an agent folder"
    );
    // A quoted string the task needs passes the guard (refused later only by other checks).
    let out = AgentTool
        .call(
            json!({"description": "d", "prompt": format!("Set the label to `{THAI}`."), "name": "w1", "profile": "nope"}),
            &c,
        )
        .await
        .unwrap();
    assert!(!out.contains("[BLOCKED] language"), "{out}");
}

#[tokio::test]
async fn a_non_english_message_to_an_existing_agent_is_refused_before_it_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let c = ctx(tmp.path());
    let d = agents::agents_dir(&c.session_dir).join("w1");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(
        d.join("agent.json"),
        json!({"description": "job", "profile": "", "model": "m1", "agent": "base3"}).to_string(),
    )
    .unwrap();
    let out = SendMessage
        .call(json!({"to": "w1", "message": format!("{THAI} again")}), &c)
        .await
        .unwrap();
    assert!(out.contains("[BLOCKED] language"), "{out}");
    assert!(
        !d.join("main.json").exists() && !d.join(agents::EVENTS_FILE).exists(),
        "the child ran"
    );
}

fn runner(base: &str, nested: bool) -> LlmRunner {
    let mut runner = LlmRunner::new(
        connect_to(base),
        vec![],
        Box::new(|_cwd: &Path, model: &str| format!("You are a test agent on {model}.")),
    );
    runner.nested = nested;
    runner
}

async fn turn(runner: &mut LlmRunner, dir: &Path) -> (RunState, TestHost) {
    let agent = agent::resolve("base3", None).unwrap();
    let mut host = TestHost::default();
    let state = runner
        .run(
            Turn {
                agent: &agent,
                prompt: "do it",
                previous: None,
                cwd: dir,
                session_dir: dir,
                read_allow: &[],
                read_allow_all: false,
            },
            &mut host,
        )
        .await
        .unwrap();
    (state, host)
}

fn notes(state: &RunState) -> Vec<String> {
    state
        .messages
        .iter()
        .filter_map(|m| match m {
            Message::User(t) if t.contains("reads English only") => Some(t.clone()),
            _ => None,
        })
        .collect()
}

fn text(state: &RunState) -> String {
    match &state.output {
        Output::Text { text } => text.clone(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_nested_non_english_answer_is_sent_back_once_then_the_english_one_passes() {
    let tmp = tempfile::tempdir().unwrap();
    let (base, mock) = serve(vec![
        text_reply(&format!("Done: {THAI}")),
        text_reply("Done in English."),
    ])
    .await;
    let (state, _host) = turn(&mut runner(&base, true), tmp.path()).await;
    assert_eq!(text(&state), "Done in English.");
    assert_eq!(mock.calls(), 2);
    let notes = notes(&state);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].starts_with("<system>"), "{}", notes[0]);
    assert!(
        notes[0].contains(THAI) && notes[0].contains("backticks"),
        "{}",
        notes[0]
    );
}

#[tokio::test]
async fn a_nested_answer_still_not_english_after_two_notes_passes_flagged() {
    let tmp = tempfile::tempdir().unwrap();
    let thai = format!("Done: {THAI}");
    let (base, mock) = serve(vec![
        text_reply(&thai),
        text_reply(&thai),
        text_reply(&thai),
    ])
    .await;
    let (state, _host) = turn(&mut runner(&base, true), tmp.path()).await;
    let out = text(&state);
    assert!(out.starts_with("[NOT_ENGLISH] "), "{out}");
    assert!(out.ends_with(&thai), "{out}");
    assert_eq!(out.lines().count(), 2, "{out}");
    assert_eq!(mock.calls(), 1 + MAX_LANGUAGE_REWRITES as usize);
    assert_eq!(notes(&state).len(), MAX_LANGUAGE_REWRITES as usize);
}

#[tokio::test]
async fn a_top_level_answer_to_the_owner_is_never_checked() {
    let tmp = tempfile::tempdir().unwrap();
    let thai = format!("Done: {THAI}");
    let (base, mock) = serve(vec![text_reply(&thai)]).await;
    let (state, _host) = turn(&mut runner(&base, false), tmp.path()).await;
    assert_eq!(text(&state), thai);
    assert_eq!(mock.calls(), 1);
    assert!(notes(&state).is_empty());
}
