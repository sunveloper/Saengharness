//! Live smoke S11.268 (docs/smoke-checks.md, docs/orchestrator.md#language-guard, D11/D12,
//! TODO.md O.R2): a non-English
//! sub-agent brief is refused before any child starts; a child's non-English answer is sent back
//! for rewrite, then flagged. Real `saengharness harness run --headless` against a local scripted
//! OpenAI-compatible provider.
//! Run: `cargo test --test all smoke_orchestrator_language:: -- --ignored --nocapture`.

use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::json;

use crate::smoke_harness_background::{call, scripted_provider, tool_result};

/// Thai "sawasdee", built from escapes (no Thai literal in source).
const THAI: &str = "\u{0E2A}\u{0E27}\u{0E31}\u{0E2A}\u{0E14}\u{0E35}";

fn run_cmd(base: &str, dir: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_saengharness"));
    cmd.args([
        "harness",
        "run",
        "--headless",
        "--json",
        "--session-id",
        "lang",
        "--session-dir",
        dir,
        "--cwd",
        dir,
        "--model",
        "scripted-model",
        "--prompt",
        "do the task",
    ])
    .envs(bot::harness::profile_env(base, Some("x"), None))
    .env_remove("SAENGHARNESS_AGENT_DEPTH")
    .env_remove("SAENGHARNESS_AGENT_PROFILES")
    .env_remove("SAENGHARNESS_UNLOCKED_TOOLS")
    .stdin(Stdio::null());
    cmd
}

#[test]
#[ignore = "live: real saengharness binary + scripted provider; run with --ignored"]
fn a_non_english_brief_is_refused_and_a_childs_answer_is_rewritten() {
    let started = Instant::now();

    // (a) top level: `agent` with a Thai brief is refused, no agent folder.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("c1", "agent", json!({
            "description": "translate", "prompt": format!("Translate {THAI} now"),
            "name": "w1", "read_only": true}))]}),
        json!({"content": "BRIEF-REFUSED-OK"}),
    ]);
    let out = run_cmd(&base, &dir).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("BRIEF-REFUSED-OK"), "{stdout}");
    let bodies = bodies.lock().unwrap().clone();
    let result = tool_result(&bodies, "c1").to_string();
    assert!(result.contains("[BLOCKED] language"), "{result}");
    assert!(
        !tmp.path().join("agents").join("w1").exists(),
        "a refused brief left agents/w1"
    );
    let a_ms = started.elapsed().as_millis();

    // (b) nested run (a child): a Thai answer gets a rewrite note, the English one passes.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let (base, bodies) = scripted_provider(vec![
        json!({"content": format!("Done: {THAI}")}),
        json!({"content": "CHILD-ENGLISH-OK"}),
    ]);
    let out = run_cmd(&base, &dir)
        .env("SAENGHARNESS_AGENT_DEPTH", "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("CHILD-ENGLISH-OK"), "{stdout}");
    assert!(!stdout.contains("[NOT_ENGLISH]"), "{stdout}");
    let bodies = bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2, "{bodies:#?}");
    let second = bodies[1]["messages"].to_string();
    assert!(second.contains("reads English only"), "{second}");
    eprintln!(
        "smoke_orchestrator_language: brief refusal {a_ms} ms, rewrite {} ms total",
        started.elapsed().as_millis()
    );
}
