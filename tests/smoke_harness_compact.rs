//! Live smoke: a real DeepSeek turn on the real `saengharness harness run` binary compacts its
//! context when `SAENGHARNESS_CONTEXT_TOKENS` is tiny (docs/harness.md#context-compaction);
//! the bot's notice parser reads the real log line. Needs `[provider_zai]` in
//! `.dev/config.toml` (`dev_keys::live_env` / `pin_live`). Run:
//! `cargo test --test all smoke_harness_compact:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::{Command, Output, Stdio};

fn turn(dir: &Path, max_context: Option<&str>, prompt: &str) -> Output {
    use std::io::Write;
    let session = dir.to_string_lossy().into_owned();
    let mut command = Command::new(env!("CARGO_BIN_EXE_saengharness"));
    command
        .args(["harness", "run", "--headless", "--session-dir", &session])
        .args(["--session-id", "s1"])
        .env("HARNESS_LOG_LEVEL", "debug")
        .args(["--model", crate::dev_keys::LIVE_MODEL])
        .envs(crate::dev_keys::live_env())
        .env_remove(bot::harness::CONTEXT_TOKENS_ENV)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(max) = max_context {
        command.env(bot::harness::CONTEXT_TOKENS_ENV, max);
    }
    let mut child = command.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(prompt.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    println!(
        "--- turn (max {max_context:?}): {}\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

#[test]
#[ignore = "live: real z.ai GLM turn; run with --ignored"]
fn tiny_context_budget_compacts_and_the_turn_still_answers() {
    let tmp = tempfile::tempdir().unwrap();
    let first = turn(
        tmp.path(),
        None,
        "Remember the code word MANGO. Reply with only: ok\n",
    );
    assert_eq!(first.status.code(), Some(0));
    assert!(!String::from_utf8_lossy(&first.stderr).contains("Context compaction completed"));

    let second = turn(
        tmp.path(),
        Some("2000"),
        "What code word did I give you earlier? Reply with only the code word.\n",
    );
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert_eq!(second.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains(r#""trigger_reason":"context_limit""#),
        "{stderr}"
    );
    // Owner 2026-11-03: budgets are window shares rounded to whole thousands, floor 1000.
    for budget in [
        r#""user_budget":1000"#,
        r#""assistant_tool_budget":1000"#,
        r#""cache_expiry_min_tokens":1000"#,
    ] {
        assert!(stderr.contains(budget), "{budget} missing: {stderr}");
    }
    let notice = bot::harness::compact_notice(&stderr).expect("compaction notice");
    assert!(
        notice.starts_with("🗜️ Anvil compact context แล้ว "),
        "{notice}"
    );
    assert!(
        String::from_utf8_lossy(&second.stdout)
            .to_uppercase()
            .contains("MANGO")
    );
}

/// S5.30: a cold cache (previous turn 2 h old) is weighed before step 1 only. Turn 1 leaves a
/// history of ~115k estimated tokens (under the 140000 cache-expiry floor); turn 2's step 1
/// runs `seq 1 9000` (~36k more), so step 2 crosses the floor on a cache step 1 just warmed:
/// no compaction may fire. Run:
/// `cargo test --test all smoke_harness_compact::old_cache_gap -- --ignored --nocapture`.
#[test]
#[ignore = "live: real z.ai GLM turns (~250k input tokens); run with --ignored"]
fn old_cache_gap_does_not_compact_a_later_step() {
    let tmp = tempfile::tempdir().unwrap();
    let filler = " word".repeat(78_000);
    let first = turn(
        tmp.path(),
        None,
        &format!("Ignore this filler:{filler}\nReply with only: ok\n"),
    );
    assert_eq!(first.status.code(), Some(0));
    assert!(!String::from_utf8_lossy(&first.stderr).contains("Context compaction completed"));

    // Age the saved turn by 2 h: the next turn starts on a cold prompt cache.
    let file = tmp.path().join("s1.json");
    let mut state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let ended = state["ended_at"].as_i64().expect("ended_at saved");
    state["ended_at"] = serde_json::json!(ended - 2 * 3_600_000);
    std::fs::write(&file, state.to_string()).unwrap();

    let started = std::time::Instant::now();
    let second = turn(
        tmp.path(),
        None,
        "Call run_terminal_command exactly once with exactly this command: `seq 1 9000`. \
         Then reply with only: done\n",
    );
    let stderr = String::from_utf8_lossy(&second.stderr);
    println!("--- turn 2 in {} ms", started.elapsed().as_millis());
    assert_eq!(second.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains("Start agent"), "{stderr}");
    assert!(
        stderr.matches("Start agent").count() >= 2,
        "the model made no tool call"
    );
    assert!(
        !stderr.contains("Context compaction completed"),
        "a later step compacted on the old gap"
    );
}

/// S11.67: the real `saengharness harness run` binary against a local scripted provider. Turn 1
/// answers; turn 2 runs under `SAENGHARNESS_CONTEXT_TOKENS=2000`, so the saved history is compacted
/// before the request: the provider sees `[<conversation_summary>, turn 1 kept verbatim as the 16% tail, live prompt]`
/// and stderr holds the `context_limit` compaction line. No API key.
/// Run: `cargo test --test all smoke_harness_compact::scripted -- --ignored --nocapture`.
#[test]
#[ignore = "live: real saengharness binary against a local scripted provider; run with --ignored"]
fn scripted_provider_sees_the_summary_after_a_tiny_context_compaction() {
    use crate::smoke_harness_background::scripted_provider;
    use serde_json::json;

    let tmp = tempfile::tempdir().unwrap();
    let (base, bodies) =
        scripted_provider(vec![json!({"content": "ok"}), json!({"content": "MANGO"})]);
    let run = |max: Option<&str>, prompt: &str| {
        let dir = tmp.path().to_string_lossy().into_owned();
        let mut command = Command::new(env!("CARGO_BIN_EXE_saengharness"));
        command
            .args(["harness", "run", "--headless", "--session-dir", &dir])
            .args(["--session-id", "s1", "--prompt", prompt])
            .env("HARNESS_LOG_LEVEL", "debug")
            .envs(bot::harness::profile_env(&base, Some("x"), None))
            .env_remove(bot::harness::CONTEXT_TOKENS_ENV)
            .current_dir(tmp.path())
            .stdin(Stdio::null());
        if let Some(max) = max {
            command.env(bot::harness::CONTEXT_TOKENS_ENV, max);
        }
        let out = command.output().unwrap();
        println!(
            "--- turn (max {max:?}): {}
stdout: {}
stderr: {}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        out
    };
    let started = std::time::Instant::now();
    let first = run(None, "Remember the code word MANGO.");
    assert_eq!(first.status.code(), Some(0));
    assert!(!String::from_utf8_lossy(&first.stderr).contains("Context compaction completed"));

    let second = run(Some("2000"), "What was the code word?");
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert_eq!(second.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains(r#""trigger_reason":"context_limit""#),
        "{stderr}"
    );
    assert!(bot::harness::compact_notice(&stderr).is_some(), "{stderr}");

    assert!(
        stderr.contains(r#""verbatim_tail_message_count":2"#),
        "{stderr}"
    );
    let bodies = bodies.lock().unwrap().clone();
    let sent: Vec<String> = bodies.last().unwrap()["messages"]
        .as_array()
        .unwrap()
        .iter()
        .skip(1)
        .map(|m| m["content"].to_string())
        .collect();
    // [summary, verbatim tail (turn 1: prompt + answer), live prompt]: the rewrite went to the wire.
    assert_eq!(sent.len(), 4, "{sent:?}");
    assert!(sent[0].contains("<conversation_summary>"), "{sent:?}");
    assert!(
        sent[1].contains("Remember the code word MANGO."),
        "{sent:?}"
    );
    assert!(sent[2].contains("ok"), "{sent:?}");
    assert!(sent[3].contains("What was the code word?"), "{sent:?}");
    println!(
        "scripted compaction smoke: {} ms",
        started.elapsed().as_millis()
    );
}
