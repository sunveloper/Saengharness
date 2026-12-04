//! `harness` pure helpers (the harness result parser,
//! stderr diagnostics, the usage markers and the CLI argv) on recorded event lines.

use std::path::Path;

use bot::harness::{
    Usage, argv, compact_notice, no_reply_mark, parse_result, stderr_diagnostics, turn_stats,
    usage_totals,
};
use serde_json::{Value, json};

fn lines(events: &[Value]) -> String {
    events
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

fn run_text(text: &str) -> Value {
    json!({"type": "run_result", "sessionId": "main", "sessionFile": "x/main.json",
        "output": {"type": "text", "text": text}})
}

#[test]
fn final_reply_wins_over_streamed_text() {
    let out = lines(&[
        json!({"type": "start", "agentId": "base3", "messageHistoryLength": 0}),
        json!({"type": "text", "text": "fn main() { /* whole file echoed */ }"}),
        json!({"type": "tool_call", "toolCallId": "t1", "toolName": "read_files", "input": {}}),
        run_text("<think>plan</think>แก้ไฟล์แล้ว"),
    ]);
    assert_eq!(parse_result(&out, ""), "แก้ไฟล์แล้ว");
}

#[test]
fn a_marker_only_final_reply_keeps_the_earlier_text_tail() {
    // job 99ed2fe2: the model wrote the answer, called write_todos, then ended with only the
    // `SAENGHARNESS_GATE` line. The final text is marker-only, so the mid-turn text is the reply.
    let gate = "SAENGHARNESS_GATE {\"question\": \"q?\", \"options\": [\"A\"]}";
    let out = lines(&[
        json!({"type": "text", "text": "design section one"}),
        json!({"type": "tool_call", "toolCallId": "t1", "toolName": "write_todos", "input": {}}),
        json!({"type": "text", "text": gate}),
        run_text(gate),
    ]);
    let out = parse_result(&out, "");
    assert!(
        out.contains("design section one"),
        "lost the mid-turn text: {out}"
    );
    assert!(
        out.contains("SAENGHARNESS_GATE"),
        "lost the gate marker: {out}"
    );
}

#[test]
fn a_real_final_reply_still_beats_the_streamed_text() {
    // The 99ed2fe2 fallback must not swallow the normal case: the final text wins whole.
    let out = lines(&[
        json!({"type": "text", "text": "mid-turn echo of a whole file"}),
        run_text("คำตอบสุดท้าย"),
    ]);
    assert_eq!(parse_result(&out, ""), "คำตอบสุดท้าย");
}

#[test]
fn error_output_is_an_error_reply() {
    let out = lines(&[json!({"type": "run_result", "sessionId": "main",
        "output": {"type": "error", "message": "boom"}})]);
    assert_eq!(parse_result(&out, ""), "⚠️ Anvil error: boom");
}

#[test]
fn policy_violation_output_is_a_short_stop_line() {
    let out = lines(&[json!({"type": "run_result", "sessionId": "main",
        "output": {"type": "policy_violation", "message": "x"}})]);
    let stderr = "[t] [harness:error] policy: violation {\"role\":\"orchestrator\"}";
    let reply = parse_result(&out, stderr);
    assert!(reply.contains('x'), "{reply}");
    assert!(!reply.starts_with(no_reply_mark()), "{reply}");
    assert!(!reply.contains("harness:error"), "{reply}");
    // streamed visible text keeps winning
    let with_text = lines(&[
        json!({"type": "text", "text": "partial"}),
        json!({"type": "run_result", "sessionId": "main",
            "output": {"type": "policy_violation", "message": "x"}}),
    ]);
    assert_eq!(parse_result(&with_text, ""), "partial");
}

#[test]
fn no_run_result_falls_back_to_text_then_errors() {
    let text = lines(&[
        json!({"type": "error", "message": "tool failed", "source": "tool"}),
        json!({"type": "text", "text": "a"}),
        json!({"type": "text", "text": "b<think>cut off"}),
    ]);
    assert_eq!(parse_result(&text, ""), "a\nb");
    let errors = lines(&[
        json!({"type": "error", "message": "x"}),
        json!({"type": "error", "message": "y"}),
    ]);
    assert_eq!(parse_result(&errors, ""), "⚠️ Anvil error: x; y");
}

#[test]
fn unsupported_field_warnings_sit_above_the_reply() {
    let warn = |feature: &str| {
        json!({"type": "error", "source": "unsupported",
            "message": format!("⚠️ deepseek: {feature} not supported (HTTP 400)")})
    };
    let out = lines(&[
        warn("reasoning_effort"),
        warn("image input"),
        run_text("Done."),
    ]);
    assert_eq!(
        parse_result(&out, ""),
        "⚠️ deepseek: reasoning_effort not supported (HTTP 400)\n⚠️ deepseek: image input not supported (HTTP 400)\n\nDone."
    );
    let failed = lines(&[
        warn("reasoning_effort"),
        json!({"type": "run_result", "sessionId": "main",
            "output": {"type": "error", "message": "boom"}}),
    ]);
    assert_eq!(
        parse_result(&failed, ""),
        "⚠️ deepseek: reasoning_effort not supported (HTTP 400)\n\n⚠️ Anvil error: boom"
    );
}

#[test]
fn ask_turn_keeps_the_streamed_context_and_appends_the_block() {
    let ask = json!({"type": "ask_user", "id": "q1",
        "questions": [{"question": "Which file?", "options": [{"label": "a.rs"}]}]});
    let out = lines(&[
        json!({"type": "text", "text": "พบสองไฟล์"}),
        ask.clone(),
        run_text("รอคำตอบ"),
    ]);
    let reply = parse_result(&out, "");
    let block = bot::cards::format_ask_user_block(&[ask]);
    assert!(!block.is_empty());
    assert_eq!(reply, format!("พบสองไฟล์\n\nรอคำตอบ\n\n{block}"));
}

#[test]
fn reasoning_only_stream_is_never_posted_raw() {
    let out = lines(&[json!({"type": "reasoning_chunk", "agentId": "base3", "chunk": "hmm"})]);
    let stderr = "[2026-10-23T00:00:00Z] [harness:debug] noise\nSAENGHARNESS_USAGE {\"input\":1}\npanic: kaboom";
    assert_eq!(
        parse_result(&out, stderr),
        format!("{}: panic: kaboom", no_reply_mark())
    );
    assert_eq!(parse_result("plain words", ""), "plain words");
    assert_eq!(parse_result("", ""), no_reply_mark());
}

#[test]
fn diagnostics_drop_chatty_lines_and_keep_the_tail() {
    let long = "e".repeat(2000);
    let stderr = format!(
        "[t] [harness:info] start\n[t] [harness:warn] slow\nSAENGHARNESS_USAGE_LIVE {{\"output\":3}}\n{long}"
    );
    let kept = stderr_diagnostics(&stderr);
    assert_eq!(kept.chars().count(), 1500);
    assert!(stderr_diagnostics("[t] [harness:warn] slow").contains("slow"));
    assert_eq!(stderr_diagnostics("[t] [harness:debug] x\r\n"), "");
}

#[test]
fn diagnostics_hide_the_efficiency_lines() {
    let stderr =
        "SAENGHARNESS_EFFICIENCY {\"tool\":\"read_files\",\"raw\":5,\"sent\":5,\"stages\":[]}
panic: kaboom";
    assert_eq!(stderr_diagnostics(stderr), "panic: kaboom");
}

#[test]
fn usage_sums_every_call_marker_and_skips_live_lines() {
    let stderr = "SAENGHARNESS_USAGE {\"input\":10,\"output\":2,\"cache_hit\":4}\r\n\
        SAENGHARNESS_USAGE_LIVE {\"output\":99}\n\
        junk\n\
        SAENGHARNESS_USAGE {\"input\":5,\"output\":1}\n\
        SAENGHARNESS_USAGE {broken";
    let u = usage_totals(stderr);
    assert_eq!((u.calls, u.input, u.output, u.cache_hit), (2, 15, 3, 4));
}

#[test]
fn turn_stats_split_uncached_input_output_cache_read_and_write() {
    let stats = turn_stats(&Usage {
        calls: 3,
        input: 800_000,
        output: 7_100,
        cache_hit: 778_800,
        cache_write: 1_200,
        ..Usage::default()
    })
    .expect("stats");
    // input counts both cache parts; the uncached rest is what the card shows as ⬆️🔥.
    let t = stats.tokens;
    assert_eq!(
        (t.input, t.output, t.cache_read, t.cache_write_5m),
        (20_000, 7_100, 778_800, 1_200)
    );
    assert_eq!(stats.cost, None, "the ledger adds the cost");
    assert_eq!(turn_stats(&Usage::default()), None, "no marker, no stats");
}

#[test]
fn argv_carries_session_agent_and_optional_flags() {
    let dir = Path::new("s/77");
    let base = argv(dir, "base3", "deepseek-v4-flash", None, false);
    assert_eq!(
        base,
        [
            "harness",
            "run",
            "--headless",
            "--session-id",
            "main",
            "--session-dir",
            "s/77",
            "--agent",
            "base3",
            "--json",
            // Owner 2026-11-16 (gate B): the gitignore read guard is off on every turn; the
            // `.env` secret rule and the 10 MB cap stay in the harness.
            "--read-allow-all",
            "--model",
            "deepseek-v4-flash"
        ]
    );
    // The profile's model goes as is: no provider prefix is stripped.
    let all = argv(dir, "base3", "openai/gpt-x", Some(Path::new("r")), true);
    assert_eq!(
        &all[base.len() - 2..],
        ["--model", "openai/gpt-x", "--cwd", "r", "--force-new"]
    );
    // O.M7b: the agent is the thread's mode (`orchestrator::Mode::agent`), passed through.
    let orchestrator = argv(dir, "orchestrator", "deepseek-v4-flash", None, false);
    let at = orchestrator.iter().position(|a| a == "--agent").unwrap();
    assert_eq!(orchestrator[at + 1], "orchestrator");
    assert_eq!(orchestrator.len(), base.len());
}

fn compaction_line(n: u64) -> String {
    format!(
        r#"[2026-10-14T08:48:46.364Z] [harness:info] Context compaction completed {{"axiomEvent":"context_compaction_completed","trigger_reason":"context_limit","context_token_count":{n},"max_context_length":100000}}"#
    )
}

#[test]
fn compactions_add_notice_with_count_and_last_size() {
    let stderr = [
        compaction_line(103_951),
        "[harness:debug] noise".into(),
        compaction_line(100_630),
    ]
    .join("\n");
    assert_eq!(
        compact_notice(&stderr).as_deref(),
        Some("🗜️ Anvil compact context แล้ว 2 ครั้ง (~101k tokens) — รายละเอียดเก่าถูกสรุป")
    );
}

#[test]
fn no_compaction_no_notice() {
    assert_eq!(compact_notice("[harness:debug] Start agent base"), None);
}

#[test]
fn quoted_compaction_marker_is_ignored() {
    // Headless tees `[thinking]` to stderr; a turn reading this code quotes the text.
    let stderr =
        "[thinking] grep for 'Context compaction completed' in stderr \"context_token_count\":5";
    assert_eq!(compact_notice(stderr), None);
}

#[test]
fn agent_profiles_env_maps_each_profile_to_its_model_and_env() {
    let rows = vec![
        bot::harness::ProfileRow {
            name: "cc".into(),
            model: "claude-x".into(),
            env: vec![(
                bot::harness::BASE_URL_ENV.to_string(),
                "http://h/v1".to_string(),
            )],
            provider: "cc".into(),
            display: "Opus".into(),
            tier: Some(3),
            efforts: vec!["low".into(), "high".into()],
        },
        bot::harness::ProfileRow {
            name: "ds".into(),
            model: "deepseek-v4-pro".into(),
            provider: "deepseek".into(),
            display: "V4 Pro".into(),
            ..Default::default()
        },
    ];
    let (name, value) = bot::harness::agent_profiles_env(&rows);
    assert_eq!(name, "SAENGHARNESS_AGENT_PROFILES");
    let parsed: Value = serde_json::from_str(&value).unwrap();
    assert_eq!(
        parsed,
        json!({"cc": {"model": "claude-x", "env": {"SAENGHARNESS_LLM_BASE_URL": "http://h/v1"},
                      "provider": "cc", "display": "Opus", "tier": 3, "efforts": ["low", "high"]},
               "ds": {"model": "deepseek-v4-pro", "env": {}, "provider": "deepseek",
                      "display": "V4 Pro", "tier": null, "efforts": []}})
    );
}
