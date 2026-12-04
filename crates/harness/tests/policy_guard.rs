//! Pre-call file guard (`harness::policy_guard` in `run.rs` `dispatch`, ROADMAP M2) against
//! the mock provider of `agent_loop`: an orchestrator write of a source file stops the turn
//! (exit 5), a docs write runs, a coder outside its scope is refused and its turn stops (M6), a
//! scout cannot read the session, `base3` has no policy. docs/orchestrator.md#guard-engine.
//! P1 soft block (docs/designs/anvil-soft-block-and-approval.md): below the strike limit the
//! turn goes on; `soft_block = false` keeps the hard stop the older tests pin.

use common::llm::ToolDef;
use futures_util::future::BoxFuture;
use std::path::Path;

use harness::agent::{self, Runner, Turn};
use harness::cli::{self, EXIT_POLICY_VIOLATION};
use harness::events::Event;
use harness::policy_guard::{NOT_RUN, SKIPPED, VIOLATION, violations_file};
use harness::run::LlmRunner;
use harness::session::{self, Output, RunState};
use harness::tools::edit::{StrReplace, WriteFile};
use harness::tools::files::ReadFiles;
use harness::tools::{Tool, ToolCtx, ToolError};
use serde_json::{Value, json};

use crate::agent_loop::{Reply, TestHost, connect_to, finish, frame, serve, text_reply};

/// One model response holding every `(id, tool, args)` call, in order.
pub(crate) fn calls_reply(calls: &[(&str, &str, Value)]) -> Reply {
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

fn file_tools() -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(WriteFile),
        Box::new(StrReplace),
        Box::new(ReadFiles),
    ]
}

/// Soft blocking on, as `from_env` sets it when `SAENGHARNESS_POLICY_SOFT` is unset.
pub(crate) fn runner(base: &str) -> LlmRunner {
    let mut r = LlmRunner::new(
        connect_to(base),
        file_tools(),
        Box::new(|_: &Path, _: &str| "You are a test agent.".into()),
    );
    r.soft_block = true;
    r
}

/// `[orchestrator] soft_block = false` (env `SAENGHARNESS_POLICY_SOFT=0`): every refusal stops.
pub(crate) fn hard_runner(base: &str) -> LlmRunner {
    let mut r = runner(base);
    r.soft_block = false;
    r
}

/// `stop_background` counts its calls.
pub(crate) fn counted(r: &mut LlmRunner) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
    let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = n.clone();
    r.stop_background = Box::new(move || {
        seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        0
    });
    n
}

/// The JSON of a `[POLICY_VIOLATION] {json} (strike n) [guard: id]` payload.
pub(crate) fn payload(output: &str) -> Value {
    let body = output
        .strip_prefix("[POLICY_VIOLATION] ")
        .and_then(|b| b.rsplit_once(" (strike "))
        .map(|(json, _)| json)
        .unwrap_or_else(|| panic!("not a payload: {output}"));
    serde_json::from_str(body).unwrap_or_else(|e| panic!("{e}: {output}"))
}

/// A repo dir with a committed-looking `src/lib.rs` and a separate session dir.
struct Rig {
    _tmp: tempfile::TempDir,
    repo: std::path::PathBuf,
    session: std::path::PathBuf,
}

const LIB: &str = "pub fn one() -> u8 {\r\n    1\r\n}\r\n";

fn rig() -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let session = tmp.path().join("sessions").join("42");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    std::fs::write(repo.join("src").join("lib.rs"), LIB).unwrap();
    Rig {
        _tmp: tmp,
        repo,
        session,
    }
}

pub(crate) async fn run_as(
    runner: &mut LlmRunner,
    agent_id: &str,
    cwd: &Path,
    session_dir: &Path,
) -> (RunState, TestHost) {
    let agent = agent::resolve(agent_id, None).unwrap();
    let mut host = TestHost::default();
    let state = runner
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
            &mut host,
        )
        .await
        .unwrap();
    (state, host)
}

pub(crate) fn tool_output(state: &RunState, id: &str) -> String {
    state
        .messages
        .iter()
        .find_map(|m| match m {
            common::llm::Message::Tool {
                tool_call_id,
                content,
            } if tool_call_id == id => Some(content.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no tool result {id}: {:#?}", state.messages))
}

pub(crate) fn violations(session: &Path) -> Vec<Value> {
    std::fs::read_to_string(violations_file(session))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

pub(crate) fn policy_events(host: &TestHost) -> Vec<Value> {
    host.events
        .iter()
        .filter(|e| matches!(e, Event::PolicyViolation { .. }))
        .map(|e| serde_json::to_value(e).unwrap())
        .collect()
}

fn edit_lib() -> Value {
    json!({"path": "src/lib.rs", "replacements": [{"oldString": "1", "newString": "2"}]})
}

#[tokio::test]
async fn an_orchestrator_source_edit_stops_the_turn_and_writes_nothing() {
    let rig = rig();
    let (base, mock) = serve(vec![calls_reply(&[
        ("c1", "str_replace", edit_lib()),
        (
            "c2",
            "write_file",
            json!({"path": "docs/after.md", "content": "x"}),
        ),
    ])])
    .await;
    let (state, host) = run_as(
        &mut hard_runner(&base),
        "orchestrator",
        &rig.repo,
        &rig.session,
    )
    .await;
    // Not written, and the rest of the response not run.
    assert_eq!(
        std::fs::read(rig.repo.join("src/lib.rs")).unwrap(),
        LIB.as_bytes()
    );
    assert!(!rig.repo.join("docs/after.md").exists());
    assert_eq!(
        mock.calls(),
        1,
        "the turn must stop after the violating response"
    );
    let first = tool_output(&state, "c1");
    assert!(first.starts_with(VIOLATION), "{first}");
    // O.R3: the refusal names the guard its rule is tagged with.
    assert!(first.ends_with(" [guard: file_write]"), "{first}");
    assert!(
        first.contains("src/lib.rs") && first.contains("class: source"),
        "{first}"
    );
    assert_eq!(tool_output(&state, "c2"), NOT_RUN);
    let Output::PolicyViolation { message } = &state.output else {
        panic!("{:?}", state.output);
    };
    assert!(message.contains("str_replace on src/lib.rs"), "{message}");
    // The warning note closes the saved history.
    let Some(common::llm::Message::User(note)) = state.messages.last() else {
        panic!("{:#?}", state.messages);
    };
    assert!(
        note.starts_with(&format!(
            "<system>[POLICY VIOLATION — strike 1 of {}]",
            harness::policy_guard::strikes_before_owner()
        )),
        "{note}"
    );
    assert!(
        note.contains("Blocked: str_replace on src/lib.rs (class: source)"),
        "{note}"
    );
    assert!(note.contains("Detected by: pre-call file guard. State: nothing was written."));
    assert!(note.contains("agent {agent: \"coder\", cwd: "), "{note}");
    assert!(note.contains("brief: {"), "{note}");
    // One violation line, one event, same strike.
    let lines = violations(&rig.session);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let line = &lines[0];
    assert_eq!(line["role"], "orchestrator");
    assert_eq!(line["agent"], "orchestrator");
    assert_eq!(line["layer"], 2);
    assert_eq!(line["tool"], "str_replace");
    assert_eq!(line["paths"], json!(["src/lib.rs"]));
    assert_eq!(line["classes"], json!(["source"]));
    assert_eq!(line["restored"], false);
    assert_eq!(line["strike"], 1);
    assert!(line["input"].as_str().unwrap().contains("src/lib.rs"));
    assert!(line["ts"].as_str().is_some());
    let events = policy_events(&host);
    assert_eq!(events.len(), 1);
    let fingerprint = events[0]["fingerprint"].as_str().unwrap().to_owned();
    assert_eq!(fingerprint.len(), 12, "{fingerprint}");
    assert_eq!(
        events[0],
        json!({"type": "policy_violation", "role": "orchestrator", "tool": "str_replace",
               "paths": ["src/lib.rs"], "classes": ["source"], "layer": 2, "strike": 1,
               "restored": false, "quarantined": false, "soft": false,
               "fingerprint": fingerprint, "repeat": 1,
               "of": harness::policy_guard::strikes_before_owner()})
    );
    // A second violation in the same session is strike 2.
    let (base, _) = serve(vec![calls_reply(&[(
        "c3",
        "write_file",
        json!({"path": "Cargo.toml", "content": "[package]"}),
    )])])
    .await;
    let (state, _) = run_as(
        &mut hard_runner(&base),
        "orchestrator",
        &rig.repo,
        &rig.session,
    )
    .await;
    assert!(tool_output(&state, "c3").contains("class: build"));
    assert_eq!(violations(&rig.session)[1]["strike"], 2);
}

/// P1: below the strike limit a refusal is a soft block: the payload, the rest of the response
/// skipped, the next LLM step runs, no background task killed, a normal output.
#[tokio::test]
async fn an_orchestrator_source_edit_below_the_limit_is_a_soft_block() {
    let rig = rig();
    let (base, mock) = serve(vec![
        calls_reply(&[
            ("c1", "str_replace", edit_lib()),
            (
                "c2",
                "write_file",
                json!({"path": "docs/after.md", "content": "x"}),
            ),
        ]),
        text_reply("Delegated."),
    ])
    .await;
    let mut r = runner(&base);
    let stops = counted(&mut r);
    let (state, host) = run_as(&mut r, "orchestrator", &rig.repo, &rig.session).await;
    assert_eq!(
        std::fs::read(rig.repo.join("src/lib.rs")).unwrap(),
        LIB.as_bytes()
    );
    let first = tool_output(&state, "c1");
    assert!(
        first.ends_with(" (strike 1) [guard: file_write]"),
        "{first}"
    );
    let p = payload(&first);
    assert_eq!(p["status"], "guard_blocked", "{first}");
    assert_eq!(p["tool"], "str_replace");
    assert_eq!(p["targets"], json!(["src/lib.rs"]));
    assert_eq!(p["class"], "source");
    assert_eq!(p["state"], "nothing was written");
    assert_eq!(
        (p["strike"].as_u64(), p["of"].as_u64()),
        (
            Some(1),
            Some(u64::from(harness::policy_guard::strikes_before_owner()))
        )
    );
    assert_eq!(p["repeat"], 1);
    assert_eq!(p["retry"], "never_same_target");
    assert_eq!(p["turn"], "continues");
    assert!(
        p["do_instead"]
            .as_str()
            .unwrap()
            .contains("agent {agent: \"coder\"")
    );
    assert!(p.get("warning").is_none(), "{first}");
    // Design role-guidebook D3: who may write source, and the delegation to the first of them.
    assert_eq!(p["authorized"], json!(["coder"]), "{first}");
    assert!(
        p["next"]
            .as_str()
            .unwrap()
            .starts_with("delegate. For new work: agent {agent: \"coder\", cwd: \"new\""),
        "{first}"
    );
    assert_eq!(tool_output(&state, "c2"), SKIPPED);
    assert!(SKIPPED.starts_with("[NOT_RUN] {\"status\":\"skipped\""));
    assert!(!rig.repo.join("docs/after.md").exists());
    assert_eq!(mock.calls(), 2, "the next LLM step runs");
    assert_eq!(
        state.output,
        Output::Text {
            text: "Delegated.".into()
        }
    );
    assert_eq!(stops.load(std::sync::atomic::Ordering::SeqCst), 0);
    let events = policy_events(&host);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["soft"], true);
    assert_eq!(events[0]["repeat"], 1);
    assert_eq!(events[0]["fingerprint"].as_str().unwrap().len(), 12);
    assert_eq!(violations(&rig.session).len(), 1);
}

/// The refusal just below the limit says one more ends the turn (`of - 1` of `of`).
#[tokio::test]
async fn a_repeat_refusal_warns_that_the_next_one_ends_the_turn() {
    let rig = rig();
    // One refusal per model step up to the strike just below the limit.
    let of = harness::policy_guard::strikes_before_owner();
    let ids: Vec<String> = (1..of).map(|i| format!("c{i}")).collect();
    let replies: Vec<Reply> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            // Distinct arguments per step: the loop guard refuses 8 identical calls, while the
            // strike fingerprint hashes the targets only, so `repeat` still counts up.
            let args = json!({"path": "src/lib.rs",
                "replacements": [{"oldString": "1", "newString": i.to_string()}]});
            calls_reply(&[(id.as_str(), "str_replace", args)])
        })
        .chain([text_reply("ok")])
        .collect();
    let (base, mock) = serve(replies).await;
    let (state, host) = run_as(&mut runner(&base), "orchestrator", &rig.repo, &rig.session).await;
    assert_eq!(mock.calls(), usize::try_from(of).unwrap());
    let last = payload(&tool_output(&state, ids.last().unwrap()));
    assert_eq!(last["repeat"], of - 1, "{last}");
    assert_eq!(last["strike"], of - 1);
    assert_eq!(last["warning"], "one more refusal this turn ends the turn");
    let events = policy_events(&host);
    assert_eq!(events[0]["fingerprint"], events[1]["fingerprint"]);
    assert!(matches!(state.output, Output::Text { .. }));
}

#[tokio::test]
async fn the_headless_cli_exits_0_after_a_soft_block() {
    let rig = rig();
    let (base, _) = serve(vec![
        calls_reply(&[("c1", "str_replace", edit_lib())]),
        text_reply("Delegated."),
    ])
    .await;
    let mut r = runner(&base);
    let (session, repo) = (
        rig.session.to_string_lossy().into_owned(),
        rig.repo.to_string_lossy().into_owned(),
    );
    let args: Vec<String> = [
        "run",
        "--headless",
        "--json",
        "--session-id",
        "main",
        "--session-dir",
        &session,
        "--cwd",
        &repo,
        "--agent",
        "orchestrator",
        "--prompt",
        "edit lib",
    ]
    .map(String::from)
    .into();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = cli::run_headless(&args, || Ok(String::new()), &mut out, &mut err, &mut r).await;
    let (out, err) = (
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    );
    assert_eq!(code, cli::EXIT_OK, "{err}");
    assert!(out.contains(r#""type":"policy_violation""#), "{out}");
    assert!(out.contains(r#""soft":true"#), "{out}");
    assert!(
        !out.contains(r#""output":{"type":"policy_violation""#),
        "{out}"
    );
}

#[test]
fn the_soft_switch_is_on_unless_0_or_false() {
    use harness::policy_guard::parse_soft;
    for (raw, soft) in [
        (None, true),
        (Some("1"), true),
        (Some("true"), true),
        (Some(""), true),
        (Some("0"), false),
        (Some(" false "), false),
        (Some("FALSE"), false),
    ] {
        assert_eq!(parse_soft(raw), soft, "{raw:?}");
    }
}

#[tokio::test]
async fn an_orchestrator_docs_write_runs() {
    let rig = rig();
    let (base, _) = serve(vec![
        calls_reply(&[(
            "c1",
            "write_file",
            json!({"path": "docs/x.md", "content": "notes\n"}),
        )]),
        text_reply("Done."),
    ])
    .await;
    let (state, host) = run_as(&mut runner(&base), "orchestrator", &rig.repo, &rig.session).await;
    assert_eq!(
        std::fs::read_to_string(rig.repo.join("docs/x.md")).unwrap(),
        "notes\n"
    );
    assert!(
        matches!(state.output, Output::Text { .. }),
        "{:?}",
        state.output
    );
    assert!(policy_events(&host).is_empty());
    assert!(!violations_file(&rig.session).exists());
}

#[tokio::test]
async fn an_orchestrator_unknown_class_write_runs() {
    // Design orchestrator-open-shell D3: `unknown` is open to the orchestrator (only the code
    // classes, secret and agent_state stay refused).
    let rig = rig();
    let (base, _) = serve(vec![
        calls_reply(&[(
            "c1",
            "write_file",
            json!({"path": "Procfile", "content": "web: run\n"}),
        )]),
        text_reply("Done."),
    ])
    .await;
    let (state, host) = run_as(&mut runner(&base), "orchestrator", &rig.repo, &rig.session).await;
    assert_eq!(
        std::fs::read_to_string(rig.repo.join("Procfile")).unwrap(),
        "web: run\n"
    );
    assert!(
        matches!(state.output, Output::Text { .. }),
        "{:?}",
        state.output
    );
    assert!(policy_events(&host).is_empty());
    assert!(!violations_file(&rig.session).exists());
}

#[tokio::test]
async fn an_orchestrator_test_and_secret_writes_are_refused() {
    for (path, class) in [("tests/a.rs", "test"), (".env", "secret")] {
        let rig = rig();
        let (base, _) = serve(vec![
            calls_reply(&[("c1", "write_file", json!({"path": path, "content": "x\n"}))]),
            text_reply("Done."),
        ])
        .await;
        let (state, host) =
            run_as(&mut runner(&base), "orchestrator", &rig.repo, &rig.session).await;
        let refused = tool_output(&state, "c1");
        assert!(refused.starts_with(VIOLATION), "`{path}`: {refused}");
        assert_eq!(payload(&refused)["class"], json!(class), "`{path}`");
        assert!(!rig.repo.join(path).exists(), "`{path}` was not written");
        assert_eq!(policy_events(&host).len(), 1, "`{path}` struck");
    }
}

#[tokio::test]
async fn a_coder_outside_its_scope_is_refused_and_its_turn_stops() {
    let rig = rig();
    let (base, mock) = serve(vec![
        calls_reply(&[
            ("c1", "str_replace", edit_lib()),
            (
                "c2",
                "write_file",
                json!({"path": "src/new.rs", "content": "x"}),
            ),
        ]),
        text_reply("Done."),
    ])
    .await;
    let mut r = hard_runner(&base);
    r.scope = Some(common::policy::Scope::parse(r#"{"write": ["src/new.rs"]}"#).unwrap());
    let child = rig.session.join("agents").join("coder-1");
    std::fs::create_dir_all(&child).unwrap();
    let (state, host) = run_as(&mut r, "coder", &rig.repo, &child).await;
    assert_eq!(
        std::fs::read(rig.repo.join("src/lib.rs")).unwrap(),
        LIB.as_bytes()
    );
    let refused = tool_output(&state, "c1");
    assert!(refused.starts_with(VIOLATION), "{refused}");
    assert!(refused.contains("outside the write scope"), "{refused}");
    // M6: a child's violation ends its turn too: the rest of the response is not run.
    assert_eq!(tool_output(&state, "c2"), NOT_RUN);
    assert!(!rig.repo.join("src/new.rs").exists());
    assert_eq!(mock.calls(), 1);
    let Output::PolicyViolation { message } = &state.output else {
        panic!("{:?}", state.output);
    };
    assert!(message.contains("str_replace on src/lib.rs"), "{message}");
    // The child's warning names its own rule, not the orchestrator's delegate advice.
    let Some(common::llm::Message::User(note)) = state.messages.last() else {
        panic!("{:#?}", state.messages);
    };
    assert!(
        note.starts_with(&format!(
            "<system>[POLICY VIOLATION — strike 1 of {}]",
            harness::policy_guard::child_strikes()
        )),
        "{note}"
    );
    assert!(note.contains("Role: coder."), "{note}");
    assert!(note.contains("outside the write scope"), "{note}");
    assert!(note.contains("your caller"), "{note}");
    assert!(!note.contains("the orchestrator never changes"), "{note}");
    // The line lands in the child's own session dir, not the parent's.
    assert_eq!(violations(&child).len(), 1);
    assert_eq!(violations(&child)[0]["role"], "coder");
    assert!(!violations_file(&rig.session).exists());
    assert_eq!(policy_events(&host).len(), 1);
}

#[tokio::test]
async fn a_scout_cannot_read_the_parent_session() {
    let rig = rig();
    std::fs::write(rig.session.join("main.json"), r#"{"secret":"owner chat"}"#).unwrap();
    let child = rig.session.join("agents").join("scout-1");
    std::fs::create_dir_all(&child).unwrap();
    let parent_main = rig.session.join("main.json").to_string_lossy().into_owned();
    let (base, _) = serve(vec![
        calls_reply(&[
            ("c1", "read_files", json!({"paths": [parent_main]})),
            ("c2", "read_files", json!({"paths": ["src/lib.rs"]})),
        ]),
        text_reply("Done."),
    ])
    .await;
    let (state, host) = run_as(&mut runner(&base), "scout", &rig.repo, &child).await;
    let blocked = tool_output(&state, "c1");
    assert_eq!(
        blocked,
        format!(
            "[BLOCKED] policy: agent_state files are not readable by the scout role; authorized: [orchestrator]; next: {} [guard: file_read]",
            harness::policy_guard::REPORT_BLOCKED
        )
    );
    assert!(tool_output(&state, "c2").contains("pub fn one"));
    assert!(policy_events(&host).is_empty());
    assert!(!violations_file(&child).exists());
    // The orchestrator reads its own session.
    let (base, _) = serve(vec![
        calls_reply(&[(
            "c3",
            "read_files",
            json!({"paths": [rig.session.join("main.json").to_string_lossy()]}),
        )]),
        text_reply("Done."),
    ])
    .await;
    let (state, _) = run_as(&mut runner(&base), "orchestrator", &rig.repo, &rig.session).await;
    assert!(tool_output(&state, "c3").contains("owner chat"));
}

#[tokio::test]
async fn base3_has_no_policy() {
    let rig = rig();
    let (base, _) = serve(vec![
        calls_reply(&[("c1", "str_replace", edit_lib())]),
        text_reply("ok"),
    ])
    .await;
    let (state, host) = run_as(&mut runner(&base), "base3", &rig.repo, &rig.session).await;
    assert!(
        std::fs::read_to_string(rig.repo.join("src/lib.rs"))
            .unwrap()
            .contains('2')
    );
    assert!(!tool_output(&state, "c1").starts_with(VIOLATION));
    assert!(policy_events(&host).is_empty());
}

#[tokio::test]
async fn the_headless_cli_exits_5_and_saves_the_warning() {
    let rig = rig();
    let (base, _) = serve(vec![calls_reply(&[("c1", "str_replace", edit_lib())])]).await;
    let mut r = hard_runner(&base);
    let (session, repo) = (
        rig.session.to_string_lossy().into_owned(),
        rig.repo.to_string_lossy().into_owned(),
    );
    let args: Vec<String> = [
        "run",
        "--headless",
        "--json",
        "--session-id",
        "main",
        "--session-dir",
        &session,
        "--cwd",
        &repo,
        "--agent",
        "orchestrator",
        "--prompt",
        "edit lib",
    ]
    .map(String::from)
    .into();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = cli::run_headless(&args, || Ok(String::new()), &mut out, &mut err, &mut r).await;
    let (out, err) = (
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    );
    assert_eq!(code, EXIT_POLICY_VIOLATION, "{err}");
    assert!(
        err.contains("error: policy violation: str_replace on src/lib.rs (class: source)"),
        "{err}"
    );
    assert!(out.contains(r#""type":"policy_violation""#), "{out}");
    assert!(out.contains(r#""type":"run_result""#), "{out}");
    let saved = session::load(&session::file_path(&rig.session, "main"))
        .unwrap()
        .unwrap();
    assert!(matches!(saved.output, Output::PolicyViolation { .. }));
    assert!(matches!(
        saved.messages.last(),
        Some(common::llm::Message::User(n)) if n.contains(&format!(
            "[POLICY VIOLATION — strike 1 of {}]",
            harness::policy_guard::strikes_before_owner()
        ))
    ));
    assert_eq!(violations(&rig.session).len(), 1);
}

#[test]
fn the_env_secret_rule_matches_the_read_files_rule() {
    for name in [
        ".env",
        "a/.env",
        ".ENV.local",
        ".env. ",
        ".env:stream",
        "C:.env",
        r"dir\.env.prod",
        "../.env",
        ".env.example",
        ".env.sample",
        "x/.env.template",
        "x/.environment",
        "env",
        ".envrc",
        "",
    ] {
        assert_eq!(
            common::policy::is_sensitive_env(name),
            harness::tools::ignore::is_sensitive_env(name),
            "{name:?}"
        );
    }
}

fn refusal(
    role: common::policy::Role,
    path: &str,
    class: common::policy::Class,
) -> harness::policy_guard::Refusal {
    harness::policy_guard::Refusal {
        role,
        tool: "write_file".into(),
        paths: vec![path.into()],
        classes: vec![class],
        reason: "r".into(),
        kind: None,
        layer: 2,
        restored: false,
        quarantined: false,
    }
}

/// Design role-guidebook D3: every file/shell refusal names who may do it and the next step.
#[test]
fn a_refusal_routes_docs_to_writer_source_to_coder_child_to_report_and_secret_to_a_gap() {
    use common::policy::{Class, Role};
    use harness::policy_guard::{REPORT_BLOCKED, guard_blocked, refusal_output, refusal_route};
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    let docs = refusal_route(
        &refusal(Role::Orchestrator, "docs/a.md", Class::Docs),
        Some(s),
    );
    assert_eq!(docs.ids(), ["writer", "coder", "orchestrator"]);
    assert!(
        docs.next.starts_with(
            "delegate. For new work: agent {agent: \"writer\", cwd: \"new\", brief: {"
        ),
        "{}",
        docs.next
    );
    let src = refusal(Role::Orchestrator, "src/lib.rs", Class::Source);
    let p = payload(&guard_blocked(&src, 1, 3, 1, s));
    assert_eq!(p["authorized"], json!(["coder"]), "{p}");
    assert!(
        p["next"]
            .as_str()
            .unwrap()
            .contains("agent {agent: \"coder\", cwd: \"new\""),
        "{p}"
    );
    assert_eq!(p["do_instead"], p["next"], "{p}");
    let child = refusal(Role::Writer, "src/lib.rs", Class::Source);
    let p = payload(&guard_blocked(&child, 1, 5, 1, s));
    assert_eq!(p["authorized"], json!(["coder"]), "{p}");
    assert_eq!(p["next"], REPORT_BLOCKED, "{p}");
    assert!(REPORT_BLOCKED.starts_with("report_blocked"));
    let secret = refusal_route(&refusal(Role::Orchestrator, ".env", Class::Secret), Some(s));
    assert_eq!(secret.ids(), ["owner"]);
    assert!(
        secret
            .next
            .starts_with("capability_gap: no role may do `write:secret`")
            && secret
                .next
                .contains("SAENGHARNESS_GATE line of kind capability_gap"),
        "{}",
        secret.next
    );
    // agent_state is written by the Notebook tool only.
    let state = refusal_route(
        &refusal(Role::Orchestrator, "s/notebook.json", Class::AgentState),
        Some(s),
    );
    assert_eq!(
        (state.ids(), state.next.as_str()),
        (vec!["tool:notebook".to_owned()], "use notebook")
    );
    // Shell refusals route by their guard kind.
    let mut push = refusal(Role::Coder, "work", Class::Vcs);
    push.layer = 3;
    push.tool = "run_terminal_command".into();
    push.reason = "the coder role never pushes; its caller merges its branch".into();
    assert_eq!(refusal_route(&push, None).ids(), ["orchestrator"]);
    let mut force = push.clone();
    force.role = Role::Orchestrator;
    force.reason = "full_shell: never force-pushes, mirrors, prunes or deletes main/master".into();
    let r = refusal_route(&force, None);
    assert_eq!(r.ids(), ["owner"]);
    assert!(
        r.next
            .starts_with("capability_gap: no role may do `shell:force_push`"),
        "{}",
        r.next
    );
    let out = refusal_output(&force, 1);
    assert!(
        out.contains("Authorized: [owner]; next: capability_gap"),
        "{out}"
    );
    assert!(out.ends_with(" [guard: shell]"), "{out}");
    // symbolic-ref HEAD main has its own owner-only kind, not force_push.
    let git = |args: &[&str]| -> Option<String> {
        Some(
            if args.join(" ") == "rev-parse --abbrev-ref HEAD" {
                "feat\n"
            } else {
                ""
            }
            .into(),
        )
    };
    let class = |_: &str| Class::Vcs;
    let ctx = common::rule_hook::R7Ctx {
        role: Role::Orchestrator,
        class_of: &class,
        git: &git,
    };
    let mut sym = force.clone();
    sym.reason = common::rule_hook::shell_write_hit("git symbolic-ref HEAD refs/heads/main", &ctx)
        .expect("symbolic-ref HEAD main is refused")
        .reason;
    assert_eq!(
        harness::policy_guard::refusal_action(&sym).key(),
        "shell:symbolic_ref"
    );
    let r = refusal_route(&sym, None);
    assert_eq!(r.ids(), ["owner"]);
    assert!(
        r.next
            .starts_with("capability_gap: no role may do `shell:symbolic_ref`"),
        "{}",
        r.next
    );
}

/// The orchestrator's refusal of a path an active item's scope holds keeps the revision line.
#[test]
fn a_refused_path_an_active_item_owns_routes_to_its_owner_agent() {
    use common::policy::{Class, Role};
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    let nb = json!({"items": [{"id": "W1", "status": "working", "owner_agent": "coder-1",
                               "scope": {"write": ["src/**"]}}]});
    let file = harness::tools::notebook::file(s);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, nb.to_string()).unwrap();
    let r = harness::policy_guard::refusal_route(
        &refusal(Role::Orchestrator, "src/lib.rs", Class::Source),
        Some(s),
    );
    assert_eq!(r.ids(), ["coder"]);
    assert!(
        r.next.starts_with("work item W1 owns these files: send its owner a revision with send_message {to: \"coder-1\""),
        "{}",
        r.next
    );
}

#[test]
fn a_30_path_refusal_caps_text_and_payload_targets() {
    let r = harness::policy_guard::Refusal {
        role: common::policy::Role::Orchestrator,
        tool: "run_terminal_command".into(),
        paths: (0..30).map(|i| format!("f{i}.rs")).collect(),
        classes: vec![common::policy::Class::Source],
        reason: "r".into(),
        kind: None,
        layer: 4,
        restored: true,
        quarantined: false,
    };
    let out = harness::policy_guard::refusal_output(&r, 1);
    assert!(
        out.contains("f19.rs (+10 more)") && !out.contains("f20.rs"),
        "{out}"
    );
    let p = harness::policy_guard::guard_blocked(&r, 1, 3, 1, std::path::Path::new("."));
    assert!(
        p.contains("\"targets_more\":10") && !p.contains("f20.rs"),
        "{p}"
    );
}

#[test]
fn soft_blocks_cap_the_paths_but_the_record_keeps_them_all() {
    let tmp = tempfile::tempdir().unwrap();
    let r = harness::policy_guard::Refusal {
        role: common::policy::Role::Coder,
        tool: "write_file".into(),
        paths: (0..30).map(|i| format!("f{i}.rs")).collect(),
        classes: vec![common::policy::Class::Source],
        reason: "outside the write scope".into(),
        kind: None,
        layer: 2,
        restored: false,
        quarantined: false,
    };
    harness::policy_guard::record_soft(tmp.path(), &r, 1, 2, 1);
    let lines = harness::policy_guard::soft_blocks(tmp.path());
    assert!(
        lines[0].contains("f19.rs (+10 more)") && !lines[0].contains("f20.rs"),
        "{lines:?}"
    );
    let raw = std::fs::read_to_string(harness::policy_guard::soft_file(tmp.path())).unwrap();
    assert!(raw.contains("f29.rs"), "{raw}");
}

/// RG.8: a refusal routes by the kind id r7 set, whatever its reason says; without a kind the
/// reason wording still routes.
#[test]
fn refusal_action_routes_by_kind_before_reason_wording() {
    use common::policy::{Class, Role};
    let mut r = refusal(Role::Coder, "work", Class::Vcs);
    r.layer = 3;
    r.reason = "reworded: nothing the wording match knows".into();
    assert_eq!(harness::policy_guard::refusal_action(&r).key(), "write:vcs");
    r.kind = Some("shell:child_push");
    assert_eq!(
        harness::policy_guard::refusal_action(&r).key(),
        "shell:child_push"
    );
    r.kind = None;
    r.reason = "the coder role never pushes; its caller merges its branch".into();
    assert_eq!(
        harness::policy_guard::refusal_action(&r).key(),
        "shell:child_push"
    );
    // The r7 hit itself carries the kind.
    let git = |_: &[&str]| -> Option<String> { Some("feat\n".into()) };
    let class = |_: &str| Class::Vcs;
    let ctx = common::rule_hook::R7Ctx {
        role: Role::Coder,
        class_of: &class,
        git: &git,
    };
    let hit = common::rule_hook::shell_write_hit("git push origin feat", &ctx).unwrap();
    assert_eq!(hit.kind, Some("shell:child_push"));
}

/// A stand-in `agent` tool: no `brief` is the real tool's error result, a `brief` starts the child.
struct FakeAgent;

impl Tool for FakeAgent {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "agent".into(),
            description: Some("Start a sub-agent.".into()),
            parameters: json!({"type": "object", "properties": {"agent": {"type": "string"}, "brief": {"type": "string"}}, "additionalProperties": false}),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            Ok(match input.get("brief") {
                Some(_) => json!({"status": "started"}).to_string(),
                None => json!({"errorMessage": "agent: the task is missing"}).to_string(),
            })
        })
    }
}

/// [`runner`] with the stand-in `agent` tool.
fn agent_runner(base: &str) -> LlmRunner {
    let mut tools = file_tools();
    tools.push(Box::new(FakeAgent));
    let mut r = LlmRunner::new(
        connect_to(base),
        tools,
        Box::new(|_: &Path, _: &str| "You are a test agent.".into()),
    );
    r.soft_block = true;
    r
}

/// Item 29 #5: one refusal's `next` is the delegation line, whatever the turn's agent calls did
/// below [`harness::policy_guard::AGENT_FAILS_GAP`] (a started agent is not a failure).
#[tokio::test]
async fn a_turn_below_the_agent_fail_gap_keeps_the_delegation_route() {
    let rig = rig();
    let (base, _mock) = serve(vec![
        calls_reply(&[("a1", "agent", json!({"agent": "coder"}))]),
        calls_reply(&[("a2", "agent", json!({"agent": "coder", "brief": "do it"}))]),
        calls_reply(&[("a3", "agent", json!({"agent": "writer"}))]),
        calls_reply(&[("c4", "str_replace", edit_lib())]),
        text_reply("Delegated."),
    ])
    .await;
    let (state, _) = run_as(
        &mut agent_runner(&base),
        "orchestrator",
        &rig.repo,
        &rig.session,
    )
    .await;
    let p = payload(&tool_output(&state, "c4"));
    let next = p["next"].as_str().unwrap();
    assert!(
        next.starts_with("delegate. For new work: agent {agent: \"coder\", cwd: \"new\""),
        "{p}"
    );
    assert!(!next.contains("capability_gap"), "{p}");
}

/// Item 29 #5: at the gap the soft block routes the orchestrator to the capability_gap gate: the
/// delegation is not credible once its own agent calls failed this often.
#[tokio::test]
async fn a_turn_at_the_agent_fail_gap_routes_the_soft_block_to_the_capability_gap() {
    let rig = rig();
    let gap = harness::policy_guard::AGENT_FAILS_GAP;
    assert_eq!(gap, 3);
    let mut replies: Vec<Reply> = (0..gap)
        .map(|i| {
            let agent = ["coder", "writer", "scout"][i as usize];
            calls_reply(&[(format!("a{i}").as_str(), "agent", json!({"agent": agent}))])
        })
        .collect();
    replies.push(calls_reply(&[("c4", "str_replace", edit_lib())]));
    replies.push(text_reply("Delegated."));
    let (base, _mock) = serve(replies).await;
    let (state, _) = run_as(
        &mut agent_runner(&base),
        "orchestrator",
        &rig.repo,
        &rig.session,
    )
    .await;
    let p = payload(&tool_output(&state, "c4"));
    let next = p["next"].as_str().unwrap();
    assert!(
        next.starts_with("capability_gap: no role may do `write:source`")
            && next.contains(&format!("this turn's agent calls failed {gap} times")),
        "{p}"
    );
    assert_eq!(p["authorized"], json!(["coder"]), "{p}");
    assert_eq!(p["do_instead"], p["next"], "{p}");
}

/// Item 29 #5 review: an `agent` call whose arguments never parsed counts too (`run.rs`
/// `Dispatch::Invalid`), so `AGENT_FAILS_GAP` of them then a soft block reaches the gate.
#[tokio::test]
async fn invalid_agent_calls_count_toward_the_agent_fail_gap() {
    let rig = rig();
    let gap = harness::policy_guard::AGENT_FAILS_GAP;
    let mut replies: Vec<Reply> = (0..gap)
        .map(|i| {
            let args = Value::String(format!("garbage {i}"));
            calls_reply(&[(format!("a{i}").as_str(), "agent", args)])
        })
        .collect();
    replies.push(calls_reply(&[("c9", "str_replace", edit_lib())]));
    replies.push(text_reply("Delegated."));
    let (base, _mock) = serve(replies).await;
    let (state, _) = run_as(
        &mut agent_runner(&base),
        "orchestrator",
        &rig.repo,
        &rig.session,
    )
    .await;
    let p = payload(&tool_output(&state, "c9"));
    let next = p["next"].as_str().unwrap();
    assert!(
        next.starts_with("capability_gap: no role may do `write:source`")
            && next.contains(&format!("this turn's agent calls failed {gap} times")),
        "{p}"
    );
}

/// Item 29 #5 is the orchestrator's: a child keeps its `report_blocked` route.
#[test]
fn a_childs_soft_block_keeps_report_blocked_after_failed_agent_calls() {
    use harness::policy_guard::{REPORT_BLOCKED, soft_block};
    let tmp = tempfile::tempdir().unwrap();
    let child = refusal(
        common::policy::Role::Writer,
        "src/lib.rs",
        common::policy::Class::Source,
    );
    let p = payload(&soft_block(&child, 1, 5, 1, tmp.path(), 99));
    assert_eq!(p["next"], REPORT_BLOCKED, "{p}");
}
