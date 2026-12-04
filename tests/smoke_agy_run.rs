//! Live smoke (docs/agy.md): `agy::run::run_turn_cli` with the real runner (`run_cli`, process
//! tree, stdout file polling) and the real `StallHooks` stall watch. The unit-level log assertions on the same
//! paths live in `crates/bot/tests/agy_turn.rs` (global `fake::log_sink()` first, 2026-10-30
//! flake fix, docs/dev-scripts.md). Two cases:
//! - a real agy CLI turn (the owner's login), `Reply with exactly PONG`;
//! - a scripted fake `agy.cmd` that streams an `init` event, then hangs while the brain
//!   transcript holds a 503 followed by a final reply: the stall watch must kill the tree after
//!   its real 15 s quiet window and the reply must come from the transcript.
//!
//! The real agy needs a fresh login (the CLI's OAuth token expires); when its reply is an agy
//! error the real test fails loudly and the scripted one still drives the same code path.
//! Run: `cargo test --test all smoke_agy_run:: -- --ignored --nocapture`.

use std::path::Path;
use std::time::{Duration, Instant};

use bot::agy::run::{Turn, run_turn_cli, tool_dirs_from_env};
use bot::agy::{CONVERSATION_FILE, read_conversation_id, stdin_line};
use bot::kill_job::JobProcs;
use bot::runner::{RunLimits, cli_env};
use common::process::ProgramInputs;

fn turn(dir: &Path, inputs: ProgramInputs, prompt: &str) -> Turn {
    Turn {
        session_dir: dir.to_path_buf(),
        inputs,
        cli_path: "agy".into(),
        timeout_ms: 300_000,
        flags: Vec::new(),
        badge: String::new(),
        stdin: stdin_line(prompt),
        conversation_id: read_conversation_id(dir),
        env: cli_env(std::env::vars(), &[], &tool_dirs_from_env(), false),
        job_id: Some("smoke-s11-56".into()),
        show_tool_consoles: false,
        limits: RunLimits {
            poll: Duration::from_millis(500),
            ..RunLimits::default()
        },
    }
}

#[test]
#[ignore = "live: spends one real agy CLI turn; needs a fresh agy login"]
fn real_agy_turn_saves_its_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let home = std::env::var_os("USERPROFILE").map(std::path::PathBuf::from);
    let brain = bot::agy::watch::default_brain_dir(home.as_deref().expect("USERPROFILE"));
    let inputs = ProgramInputs {
        agy_command: bot::agy::resolve_agy_command(None, None, home.as_deref()),
        ..ProgramInputs::default()
    };
    let t = turn(
        dir.path(),
        inputs,
        "Reply with exactly PONG and nothing else.",
    );
    let started = Instant::now();
    let reply = run_turn_cli(&t, &JobProcs::default(), &brain, &mut |_| {}).expect("agy ran");
    println!("real agy reply ({:?}): {}", started.elapsed(), reply.text);
    assert!(
        reply.text.to_ascii_uppercase().contains("PONG"),
        "agy replied: {}",
        reply.text
    );
    let id = read_conversation_id(dir.path()).expect("conversation id saved");
    assert_eq!(reply.conversation_id.as_deref(), Some(id.as_str()));
    assert!(dir.path().join(CONVERSATION_FILE).is_file());
}

/// Scripted `agy.cmd`: eats stdin, streams `init`, then hangs like an agy that never emits its
/// result after a 503; the transcript in the brain dir holds the retry's reply.
#[cfg(windows)]
#[test]
#[ignore = "smoke: scripted fake agy, real processes and the real 15 s stall window"]
fn stalled_scripted_agy_is_killed_and_the_transcript_reply_delivered() {
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("agy.cmd");
    std::fs::write(
        &fake,
        "@echo off\r\nmore >\"%~dp0stdin.txt\"\r\necho {\"event\":\"init\",\"conversation_id\":\"conv-smoke\"}\r\nping -n 120 -w 1000 127.0.0.1 >\"%~dp0ping.txt\"\r\n",
    )
    .unwrap();
    let brain = dir.path().join("brain");
    let logs = brain
        .join("conv-smoke")
        .join(".system_generated")
        .join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let entries = [
        r#"{"type":"USER_INPUT","content":"hi"}"#,
        r#"{"type":"ERROR_MESSAGE","error":"503"}"#,
        r#"{"type":"PLANNER_RESPONSE","content":"ตอบจาก transcript"}"#,
    ];
    std::fs::write(
        logs.join("transcript_full.jsonl"),
        entries.join("\n") + "\n",
    )
    .unwrap();

    let inputs = ProgramInputs {
        agy_command: Some(fake.display().to_string()),
        ..ProgramInputs::default()
    };
    let t = turn(dir.path(), inputs, "hello");
    let started = Instant::now();
    let reply = run_turn_cli(&t, &JobProcs::default(), &brain, &mut |_| {}).unwrap();
    let took = started.elapsed();
    println!("scripted agy stalled turn: {:?} -> {}", took, reply.text);
    assert_eq!(reply.text, "ตอบจาก transcript");
    assert!(
        took >= Duration::from_secs(14) && took < Duration::from_secs(60),
        "the watch kills after its quiet window, not at the 120 s hang: {took:?}"
    );
    assert_eq!(
        read_conversation_id(dir.path()).as_deref(),
        Some("conv-smoke")
    );
}
