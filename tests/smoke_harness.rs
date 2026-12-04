//! Live smoke: the real `saengharness harness run` binary, its exit contract and session file
//! handling (docs/harness.md). Run:
//! `cargo test --test all smoke_harness:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::{Command, Output, Stdio};

fn harness(dir: &Path, args: &[&str], stdin: &str) -> Output {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("harness")
        .args(args)
        .envs(bot::harness::profile_env(
            bot::harness::DEEPSEEK_BASE_URL,
            std::env::var("DEEPSEEK_API_KEY").ok().as_deref(),
            None,
        ))
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    println!(
        "--- harness {args:?}: {}\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

#[test]
#[ignore = "live: real saengharness binary; run with --ignored"]
fn headless_cli_exit_contract_on_the_real_binary() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let base = ["run", "--headless", "--session-dir", dir.as_str()];

    let bare = harness(tmp.path(), &["run"], "");
    assert_eq!(bare.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&bare.stderr).starts_with("saengharness harness run --headless")
    );

    let help = harness(tmp.path(), &["run", "--help"], "");
    assert_eq!(help.status.code(), Some(0));

    let no_prompt = harness(
        tmp.path(),
        &[&base[..], &["--session-id", "s1"]].concat(),
        "  \n",
    );
    assert_eq!(no_prompt.status.code(), Some(2));

    std::fs::write(tmp.path().join("s1.json"), "{broken").unwrap();
    let corrupt = harness(
        tmp.path(),
        &[&base[..], &["--session-id", "s1"]].concat(),
        "hi\n",
    );
    assert_eq!(corrupt.status.code(), Some(3));
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("s1.json")).unwrap(),
        "{broken"
    );

    // A real DeepSeek turn (needs DEEPSEEK_API_KEY): the root AGENTS.md reaches the model through
    // the system prompt; exit 0, events, usage marker, saved session with the frozen prompt.
    std::fs::write(
        tmp.path().join("AGENTS.md"),
        "The code word is PINEAPPLE. When asked for the code word, reply with only the code word.",
    )
    .unwrap();
    let args = [&base[..], &["--session-id", "s1", "--force-new", "--json"]].concat();
    let turn = harness(
        tmp.path(),
        &args,
        "What is the code word?
",
    );
    let stderr = String::from_utf8_lossy(&turn.stderr);
    let stdout = String::from_utf8_lossy(&turn.stdout);
    assert!(stderr.contains("discarding existing session"));
    assert_eq!(turn.status.code(), Some(0), "{stderr}");
    assert!(
        stderr
            .lines()
            .any(|l| l.starts_with("SAENGHARNESS_USAGE {")),
        "{stderr}"
    );
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines[0]["type"], "start");
    let result = lines.last().unwrap();
    assert_eq!(result["type"], "run_result");
    assert!(
        result["output"]["text"]
            .as_str()
            .unwrap()
            .to_uppercase()
            .contains("PINEAPPLE"),
        "{result}"
    );
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(tmp.path().join("s1.json")).unwrap())
            .unwrap();
    let system = saved["system"].as_str().unwrap();
    assert!(system.contains("Current date: {{HARNESS_CURRENT_DATE}}."));
    assert!(system.contains(
        "```AGENTS.md
The code word is PINEAPPLE."
    ));
    assert_eq!(saved["messages"][1]["role"], "assistant", "{saved}");
}

/// S5.40: with only the retired provider envs set (no profile base URL), the real binary refuses
/// before any request, naming `SAENGHARNESS_LLM_BASE_URL`.
#[test]
#[ignore = "live: real saengharness binary; run with --ignored"]
fn retired_provider_envs_are_refused_by_the_real_binary() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let started = std::time::Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--session-dir",
            dir.as_str(),
        ])
        .args([
            "--session-id",
            "retired",
            "--model",
            "openrouter/x",
            "--prompt",
            "hi",
        ])
        .env_remove(bot::harness::BASE_URL_ENV)
        .env("DEEPSEEK_API_KEY", "k")
        .env("LLAMACPP_BASE_URL", "http://127.0.0.1:9")
        .current_dir(tmp.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_ne!(out.status.code(), Some(0), "{all}");
    assert!(
        all.contains("SAENGHARNESS_LLM_BASE_URL is not set"),
        "{all}"
    );
    println!("refused in {} ms: {all}", started.elapsed().as_millis());
}

/// S5.45: the real binary in human mode over a real SSE stream (scripted local provider):
/// the last `[thinking]` stderr line is every `reasoning_chunk` of the run (copied by
/// `--events-file`) joined, whitespace folded - no word glued where a delta ended in a space.
#[test]
#[ignore = "live: real saengharness binary over a local SSE provider; run with --ignored"]
fn human_mode_thinking_line_folds_the_real_reasoning_deltas() {
    let (base, _) = crate::smoke_harness_background::scripted_provider(vec![serde_json::json!({
        "deltas": [
            {"reasoning_content": "Add the "},
            {"reasoning_content": "tens:"},
            {"reasoning_content": " 10 +  20, "},
            {"reasoning_content": "then the ones."},
            {"content": "42"}
        ]
    })]);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let events = tmp.path().join("events.jsonl");
    let events_arg = events.to_string_lossy().into_owned();
    let args = [
        "run",
        "--headless",
        "--session-dir",
        dir.as_str(),
        "--session-id",
        "s1",
        "--events-file",
        events_arg.as_str(),
    ];
    let turn = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("harness")
        .args(args)
        .arg("--prompt")
        .arg("What is 17 + 25?")
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .current_dir(tmp.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&turn.stderr);
    assert_eq!(turn.status.code(), Some(0), "{stderr}");
    let chunks: String = std::fs::read_to_string(&events)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|e| e["type"] == "reasoning_chunk")
        .map(|e| e["chunk"].as_str().unwrap().to_string())
        .collect();
    let last = stderr.lines().rfind(|l| l.starts_with("[thinking]"));
    assert_eq!(chunks, "Add the tens: 10 +  20, then the ones.");
    let folded = chunks.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(
        last,
        Some(format!("[thinking] {folded}").as_str()),
        "{stderr}"
    );
    assert_eq!(String::from_utf8_lossy(&turn.stdout), "42\n");
    println!("{last:?}");
}

/// S11.165 (job 784974bf, 2026-11-13): the real binary against a scripted provider that answers
/// 503 four times in a row (`with_retries` exhausted: 2 s + 4 s + 8 s backoff), then a text
/// reply. The exhausted `Retry` is a provider-error recovery, not the end of the run: the events
/// file holds one `error` with `source: provider-error` naming the 503 body, and the turn
/// answers from the fifth request with exit 0.
#[test]
#[ignore = "live: real saengharness binary over a local 503 outage (about 15 s); run with --ignored"]
fn exhausted_503_retries_recover_on_the_real_binary() {
    let outage = (0..4).map(|_| {
        serde_json::json!({"status": 503, "body": r#"{"error":{"message":"credential validation failed","type":"api_error"}}"#})
    });
    let steps = outage
        .chain([serde_json::json!({"content": "RECOVERED"})])
        .collect();
    let (base, bodies) = crate::smoke_harness_background::scripted_provider(steps);
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_string_lossy().into_owned();
    let events = tmp.path().join("events.jsonl");
    let events_arg = events.to_string_lossy().into_owned();
    let started = std::time::Instant::now();
    let turn = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("harness")
        .args([
            "run",
            "--headless",
            "--session-dir",
            dir.as_str(),
            "--session-id",
            "s1",
            "--events-file",
            events_arg.as_str(),
            "--prompt",
            "Say RECOVERED.",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .current_dir(tmp.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&turn.stderr);
    assert_eq!(turn.status.code(), Some(0), "{stderr}");
    assert_eq!(
        String::from_utf8_lossy(&turn.stdout),
        "RECOVERED
"
    );
    assert_eq!(bodies.lock().unwrap().len(), 5);
    let errors: Vec<serde_json::Value> = std::fs::read_to_string(&events)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|e| e["type"] == "error")
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0]["source"], "provider-error");
    assert!(
        errors[0]["message"]
            .as_str()
            .unwrap()
            .contains("credential validation failed"),
        "{errors:?}"
    );
    println!(
        "recovered after 4 x 503 in {} ms: {}",
        started.elapsed().as_millis(),
        errors[0]["message"]
    );
}
