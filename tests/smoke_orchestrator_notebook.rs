//! Live smoke S11.272 (docs/smoke-checks.md, docs/orchestrator.md#notebook, ROADMAP M5,
//! TODO.md O.M5): the real `saengharness harness run --headless --json --agent orchestrator` binary
//! against a local scripted provider. Run 1: `notebook {action: plan}` adds W1, `agent` starts a
//! real `scout-1` child (the system records it), then the provider answers a context overflow:
//! the forced compaction's retried request carries the Notebook digest after the summary. Run 2
//! (`--force-new`, as a rollover starts a new session in the same dir): the first request is
//! headed by the digest, and `send_message` to `scout-1` resumes its session (its request holds
//! run 1's exchange). Since M6 phase 2 a role child takes a `brief` (S11.277), so both calls send
//! an `investigate` brief for W1.
//! Run: `cargo test --test all smoke_orchestrator_notebook:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::{Value, json};

use crate::smoke_harness_background::{call, scripted_provider, tool_result};

/// The scout's `investigate` brief for W1 (`goal` = the probe the scripted child answers).
fn probe(goal: &str) -> Value {
    json!({"work_item": "W1", "kind": "investigate", "goal": goal,
           "report": {"required": ["evidence"]}})
}

const HEADER: &str =
    "Notebook digest (authoritative, replaces anything older in this conversation)";

fn orchestrator_run(base: &str, dir: &Path, prompt: &str, force_new: bool) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_saengharness"));
    cmd.args([
        "harness",
        "run",
        "--headless",
        "--json",
        "--session-id",
        "main",
    ])
    .arg("--session-dir")
    .arg(dir)
    .arg("--cwd")
    .arg(dir)
    .args([
        "--agent",
        "orchestrator",
        "--model",
        "scripted-model",
        "--prompt",
        prompt,
    ]);
    if force_new {
        cmd.arg("--force-new");
    }
    cmd.envs(bot::harness::profile_env(base, Some("x"), None))
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .env_remove("SAENGHARNESS_AGENT_PROFILES")
        .env_remove("SAENGHARNESS_AGENT_DEFAULT_PROFILE")
        .env_remove("SAENGHARNESS_UNLOCKED_TOOLS")
        .env_remove("SAENGHARNESS_POLICY_SCOPE")
        .env_remove("SAENGHARNESS_NOTEBOOK_DIGEST_CHARS")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn ok(out: &std::process::Output) -> String {
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    stdout
}

/// Every user message text of a captured request, in order.
fn user_texts(body: &Value) -> Vec<String> {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user")
        .map(|m| match &m["content"] {
            Value::String(s) => s.clone(),
            Value::Array(parts) => parts
                .iter()
                .filter_map(|p| p["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            other => other.to_string(),
        })
        .collect()
}

#[test]
#[ignore = "live: real saengharness binary + a real child harness; run with --ignored"]
fn the_digest_follows_a_compaction_and_a_rollover_resumes_the_same_child() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let overflow =
        json!({"error": {"message": "This model's maximum context length is 131072 tokens."}});
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("n1", "notebook", json!({"action": "plan", "items": [
            {"id": "W1", "title": "notebook smoke item", "scope": ["src/**"]}
        ]}))]}),
        json!({"tool_calls": [call("a1", "agent", json!({
            "description": "probe", "brief": probe("Reply CHILD-1"), "name": "scout-1", "agent": "scout"
        }))]}),
        json!({"content": "CHILD-1"}),
        json!({"status": 400, "body": overflow.to_string()}),
        json!({"content": "RUN1-OK"}),
    ]);
    let stdout = ok(&orchestrator_run(&base, dir, "plan and probe", false));
    assert!(stdout.contains("RUN1-OK"), "{stdout}");
    let run1 = bodies.lock().unwrap().clone();
    assert_eq!(run1.len(), 5, "{run1:#?}");
    assert!(tool_result(&run1, "n1").to_string().contains("W1"));
    let a1 = tool_result(&run1, "a1");
    assert_eq!(a1["result"], "CHILD-1", "{a1}");
    // No SAENGHARNESS_REPORT line: the attestation says so (the child answered free text).
    assert!(
        a1["attestation"]
            .as_str()
            .is_some_and(|a| a.contains("no report")),
        "{a1}"
    );
    let names: Vec<&str> = run1[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["function"]["name"].as_str())
        .collect();
    assert!(names.contains(&"notebook"), "{names:?}");
    // Request 4 hit the overflow; request 5 is the compacted retry: summary, then the digest.
    let retried = user_texts(&run1[4]);
    let summary = retried
        .iter()
        .position(|u| u.contains("<conversation_summary>"))
        .unwrap_or_else(|| panic!("no summary: {retried:#?}"));
    let digest = retried
        .iter()
        .rposition(|u| u.contains(HEADER))
        .unwrap_or_else(|| panic!("no digest: {retried:#?}"));
    assert!(digest > summary, "{retried:#?}");
    assert!(
        retried[digest].contains("W1") && retried[digest].contains("scout-1"),
        "{}",
        retried[digest]
    );
    let nb: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("orchestrator/notebook.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(nb["version"], 1);
    assert_eq!(nb["items"][0]["id"], "W1");
    assert_eq!(nb["agents"][0]["name"], "scout-1");
    assert_eq!(nb["agents"][0]["role"], "scout");
    assert_eq!(nb["agents"][0]["status"], "idle", "{nb}");
    let run1_ms = started.elapsed().as_millis();

    // Run 2: a new session in the same dir (rollover / bot restart).
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("s1", "send_message", json!({"to": "scout-1", "brief": probe("Reply CHILD-2")}))]}),
        json!({"content": "CHILD-2"}),
        json!({"content": "RUN2-OK"}),
    ]);
    let stdout = ok(&orchestrator_run(&base, dir, "continue", true));
    assert!(stdout.contains("RUN2-OK"), "{stdout}");
    let run2 = bodies.lock().unwrap().clone();
    assert_eq!(run2.len(), 3, "{run2:#?}");
    let first = user_texts(&run2[0]);
    assert_eq!(first.len(), 1, "a fresh session: {first:#?}");
    assert!(
        first[0].contains(HEADER) && first[0].contains("W1"),
        "{}",
        first[0]
    );
    assert!(first[0].ends_with("continue"), "{}", first[0]);
    assert_eq!(tool_result(&run2, "s1")["result"], "CHILD-2");
    // The child's request carries its run-1 exchange: the same session resumed.
    let child = run2[1].to_string();
    assert!(
        child.contains("Reply CHILD-1") && child.contains("Reply CHILD-2"),
        "{child}"
    );
    let nb = std::fs::read_to_string(dir.join("orchestrator/notebook.json")).unwrap();
    assert!(nb.contains("\"brief\""), "{nb}");
    eprintln!(
        "smoke_orchestrator_notebook: run 1 {run1_ms} ms, both runs {} ms",
        started.elapsed().as_millis()
    );
}
