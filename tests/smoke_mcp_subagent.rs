//! Live smoke S11.59 (docs/smoke-checks.md): `saengharness mcp subagent` (`bot::mcp_subagent`) as a
//! real subprocess, the way claude spawns it through `--mcp-config`. JSON-RPC frames go on its
//! stdin (initialize, tools/list, two tools/call, garbage); the agy it runs is a real child
//! process (a stand-in `agy.cmd` that records its stdin and prints stream-json), so the whole
//! spawn, stdin feed, pipe capture, parse and conversation-file path runs without an LLM.
//! Asserts: the replies, the agy argv (model, timeout, resume on the second call), the prompt
//! agy read on stdin, and the saved conversation id.
//! Run: `cargo test --test all smoke_mcp_subagent:: -- --ignored --nocapture`.
//! Unit-level log assertions: `crates/bot/tests/mcp_subagent.rs` (global `fake::log_sink()` first).

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::{Value, json};

#[test]
#[ignore = "live: real saengharness mcp subagent process spawning a stand-in agy"]
#[cfg(windows)]
fn the_mcp_server_runs_agy_and_resumes_its_conversation() {
    let tmp = tempfile::tempdir().unwrap();
    let session = tmp.path().join("session");
    let fake = tmp.path().join("agy.cmd");
    std::fs::write(
        &fake,
        "@echo off\r\nmore >\"%~dp0stdin.txt\"\r\n\
         echo {\"event\":\"init\",\"conversation_id\":\"smoke-conv\"}\r\n\
         echo {\"event\":\"result\",\"result\":{\"response\":\"agy saw: %*\"}}\r\n",
    )
    .unwrap();

    let call = |id: u32, prompt: &str| {
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":"gemini_subagent","arguments":{"prompt":prompt}}})
    };
    let frames = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        call(3, "first question"),
        call(4, "second question"),
        call(5, "   "),
    ];
    let mut input = frames.iter().map(Value::to_string).collect::<Vec<_>>();
    input.insert(3, "not json".into());
    let input = input.join("\n") + "\n";

    let started = Instant::now();
    let mut child = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args(["mcp", "subagent"])
        .current_dir(tmp.path())
        .env("AGY_COMMAND", &fake)
        .env("AGY_MODEL", "smoke-model")
        .env("AGY_SUBAGENT_TIMEOUT_S", "60")
        .env("SAENGHARNESS_SUBAGENT_SESSION_DIR", &session)
        .env_remove("SAENGHARNESS_CONFIG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    println!(
        "--- {:.1}s {}\n{stdout}",
        started.elapsed().as_secs_f64(),
        out.status
    );
    assert_eq!(out.status.code(), Some(0));

    let replies: Vec<Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies.len(), 5, "{stdout}");
    assert_eq!(
        replies[0]["result"]["serverInfo"]["name"],
        bot::mcp_subagent::SERVER_NAME
    );
    assert_eq!(replies[1]["result"]["tools"][0]["name"], "gemini_subagent");
    let first = replies[2]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        first.starts_with("agy saw: --input-format stream-json"),
        "{first}"
    );
    assert!(first.contains("--print-timeout 60s"), "{first}");
    assert!(first.contains("--model smoke-model"), "{first}");
    assert!(!first.contains("--conversation"), "{first}");
    assert_eq!(replies[2]["result"]["isError"], false);
    let second = replies[3]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(second.contains("--conversation smoke-conv"), "{second}");
    assert_eq!(replies[4]["result"]["isError"], true);
    assert_eq!(
        replies[4]["result"]["content"][0]["text"],
        "prompt is required"
    );

    let stdin = std::fs::read_to_string(tmp.path().join("stdin.txt")).unwrap();
    assert_eq!(
        stdin.trim(),
        r#"{"event":"user","message":{"content":"second question"}}"#
    );
    let saved = session.join(bot::mcp_subagent::CONVERSATION_FILE);
    assert_eq!(std::fs::read_to_string(saved).unwrap(), "smoke-conv");
}
