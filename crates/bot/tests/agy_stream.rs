//! The agy stream parse rules, plus the usage-sum
//! and `transcript_full.jsonl` rules (S2 spike, `tests/fixtures/agy/`).

use bot::agy::stream::{
    Usage, no_reply, parse_result, parse_stream_result, read_transcript, transcript_path,
};
use std::path::{Path, PathBuf};

const CONV: &str = "cc080635-ab15-4a4f-a983-b476b50fc181";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/agy")
        .join(name)
}

fn stream_ok() -> String {
    [
        r#"{"event":"init","conversation_id":"conv-1"}"#,
        r#"{"event":"step_update","step_update":{"step_index":1,"state":"ACTIVE","step_type":"agent_response","text_delta":"Hel"}}"#,
        r#"{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"lo","usage":{"input_tokens":10,"output_tokens":2,"thinking_tokens":1,"cache_read_tokens":4,"total_tokens":13}}}"#,
        r#"{"event":"result","result":{"conversation_id":"conv-1","status":"SUCCESS","response":"Hello\n","usage":{"input_tokens":10,"output_tokens":2,"thinking_tokens":1,"cache_read_tokens":4,"total_tokens":13}}}"#,
    ]
    .join("\n")
}

#[test]
fn result_event_gives_reply_usage_and_conversation() {
    let r = parse_stream_result(&stream_ok(), "");
    assert_eq!(r.text, "Hello");
    assert_eq!(r.conversation_id.as_deref(), Some("conv-1"));
    assert_eq!(
        r.usage,
        Some(Usage {
            input_tokens: 10,
            output_tokens: 2,
            thinking_tokens: 1,
            cache_read_tokens: 4,
            total_tokens: 13
        })
    );
    assert_eq!(parse_result(&stream_ok(), ""), "Hello");
}

#[test]
fn recorded_turn_parses() {
    let stdout = std::fs::read_to_string(fixture("stream_turn1.txt")).unwrap();
    let r = parse_stream_result(&stdout, "");
    assert_eq!(r.text, "OK");
    assert_eq!(r.conversation_id.as_deref(), Some(CONV));
    let u = r.usage.unwrap();
    assert_eq!(
        (u.input_tokens, u.output_tokens, u.total_tokens),
        (17595, 1, 17596)
    );
}

#[test]
fn usage_is_this_turn_not_the_cumulative_result() {
    // Turn 2 of a resumed conversation: `result.usage` is cumulative (S2: 35152 = 17595 +
    // 17557); the DONE step carries the real turn figure.
    let stdout = [
        format!(r#"{{"event":"init","conversation_id":"{CONV}"}}"#),
        format!(
            r#"{{"event":"step_update","step_update":{{"conversation_id":"{CONV}","step_index":4,"state":"DONE","step_type":"agent_response","text_delta":"OSPREY-88","usage":{{"input_tokens":17557,"output_tokens":6,"thinking_tokens":0,"cache_read_tokens":0,"total_tokens":17563}}}}}}"#
        ),
        format!(
            r#"{{"event":"result","result":{{"conversation_id":"{CONV}","status":"SUCCESS","response":"OSPREY-88","num_turns":2,"usage":{{"input_tokens":35152,"output_tokens":7,"thinking_tokens":0,"cache_read_tokens":0,"total_tokens":35159}}}}}}"#
        ),
    ]
    .join("\n");
    let u = parse_stream_result(&stdout, "").usage.unwrap();
    assert_eq!(
        (u.input_tokens, u.output_tokens, u.total_tokens),
        (17557, 6, 17563)
    );
}

#[test]
fn usage_sums_every_done_step() {
    let stdout = [
        r#"{"event":"step_update","step_update":{"state":"DONE","step_type":"agent_response","usage":{"input_tokens":5,"output_tokens":1,"total_tokens":6}}}"#,
        r#"{"event":"step_update","step_update":{"state":"ACTIVE","step_type":"agent_response","usage":{"input_tokens":99,"output_tokens":99,"total_tokens":198}}}"#,
        r#"{"event":"step_update","step_update":{"state":"DONE","step_type":"tool_call","usage":{"input_tokens":7,"output_tokens":2,"total_tokens":9}}}"#,
        r#"{"event":"result","result":{"response":"x","usage":{"input_tokens":1000}}}"#,
    ]
    .join("\n");
    let u = parse_stream_result(&stdout, "").usage.unwrap();
    assert_eq!(
        (u.input_tokens, u.output_tokens, u.total_tokens),
        (12, 3, 15)
    );
}

#[test]
fn no_step_usage_means_none() {
    let stdout = r#"{"event":"result","result":{"response":"x","usage":{"input_tokens":3}}}"#;
    assert_eq!(parse_stream_result(stdout, "").usage, None);
}

#[test]
fn error_result_with_reply_prefers_the_reply() {
    let stdout = r#"{"event":"result","result":{"status":"ERROR","response":"Answer","error":"tool failed"}}"#;
    assert_eq!(parse_result(stdout, ""), "Answer");
}

#[test]
fn error_result_without_reply_reports_error() {
    let stdout = r#"{"event":"result","result":{"conversation_id":"c9","status":"ERROR","error":"quota exceeded"}}"#;
    let r = parse_stream_result(stdout, "");
    assert_eq!(r.text, "⚠️ Gemini error: quota exceeded");
    assert_eq!(r.conversation_id.as_deref(), Some("c9"));
}

#[test]
fn empty_result_is_no_reply() {
    let stdout = r#"{"event":"result","result":{"status":"SUCCESS","response":"  "}}"#;
    assert_eq!(parse_result(stdout, ""), no_reply());
    assert_eq!(no_reply(), "(Gemini ไม่ส่งข้อความอะไรกลับมา)");
}

#[test]
fn cut_run_delivers_streamed_partial() {
    let stdout = [
        r#"{"event":"init","conversation_id":"c2"}"#,
        r#"{"event":"step_update","step_update":{"step_type":"agent_response","text_delta":"part one "}}"#,
        r#"{"event":"step_update","step_update":{"step_type":"tool_call","text_delta":"IGNORED"}}"#,
        r#"{"event":"step_update","step_update":{"step_type":"agent_response","text_delta":"two"}}"#,
    ]
    .join("\n");
    let r = parse_stream_result(&stdout, "boom");
    assert_eq!(r.text, "part one two");
    assert_eq!(r.conversation_id.as_deref(), Some("c2"));
}

#[test]
fn nothing_streamed_falls_back_to_stderr_then_stdout_tail() {
    assert_eq!(
        parse_result("", "  agy crashed \n"),
        "⚠️ Gemini error:\nagy crashed"
    );
    assert_eq!(parse_result("not json at all\n", ""), "not json at all");
    assert_eq!(parse_result("", ""), no_reply());
}

#[test]
fn garbage_lines_are_skipped() {
    let stdout = format!("[1,2]\n{{torn\n\n{}", stream_ok());
    assert_eq!(parse_result(&stdout, ""), "Hello");
}

#[test]
fn transcript_path_is_the_full_one() {
    let p = transcript_path(Path::new("B"), "id1");
    assert_eq!(
        p,
        Path::new("B")
            .join("id1")
            .join(".system_generated")
            .join("logs")
            .join("transcript_full.jsonl")
    );
}

#[test]
fn transcript_reads_entries_and_skips_torn_lines() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.jsonl");
    let mut body = std::fs::read_to_string(fixture("transcript.jsonl")).unwrap();
    body.push_str("[\"not a dict\"]\n{\"type\":\"PLANNER_RESP");
    std::fs::write(&path, body).unwrap();
    let entries = read_transcript(&path);
    assert_eq!(entries.len(), 5);
    assert_eq!(entries[4]["content"], "OSPREY-88");
    assert!(read_transcript(&dir.path().join("missing.jsonl")).is_empty());
}
