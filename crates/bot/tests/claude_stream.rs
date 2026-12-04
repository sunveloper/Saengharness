//! Claude stream-json parser tests: follow-up strip (claude-reachable parts), watch partial
//! (claude cases), resume rejected / result errors, the pure rollover parts (last-call
//! prefix, turn pushed, compact notice), plus the
//! recorded fixture `tests/fixtures/claude/stream_tool_use.jsonl`.

use bot::claude::stream::{
    FollowupChip, claude_result_errors, claude_resume_rejected, compact_notice, compacted,
    is_error_result, is_git_push, last_call_prefix_tokens, parse_claude_result,
    scan_stream_json_result, split_bare_followups, stream_json_text, strip_and_extract_followups,
    turn_pushed,
};
use serde_json::{Value, json};

fn lines(events: &[Value]) -> String {
    let mut out: Vec<String> = events.iter().map(Value::to_string).collect();
    out.push(String::new());
    out.join("\n")
}

fn text_event(text: &str) -> Value {
    json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}})
}

fn chip(prompt: &str, label: &str) -> FollowupChip {
    FollowupChip {
        prompt: prompt.into(),
        label: label.into(),
    }
}

fn labels(chips: &[FollowupChip]) -> Vec<&str> {
    chips.iter().map(|c| c.label.as_str()).collect()
}

const SID: &str = "4910f21e-f0b8-4d8b-9a4c-c659b538ea94";

// ── fixture ────────────────────────────────────────────────────────────

fn fixture() -> String {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/claude/stream_tool_use.jsonl"
    );
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn fixture_parses_to_the_final_answer() {
    let stdout = fixture();
    let parsed = parse_claude_result(&stdout, "");
    assert_eq!(parsed.reply, "HERON");
    assert!(parsed.chips.is_empty());
    assert!(parsed.finished);
    assert_eq!(
        parsed.session_id.as_deref(),
        Some("4dbbb969-d591-4d9b-9450-dfad33982ec3")
    );
    let usage = parsed.usage.unwrap();
    assert_eq!(usage["input_tokens"], 4);
    assert_eq!(usage["cache_creation_input_tokens"], 20238);
    assert_eq!(usage["cache_read_input_tokens"], 57921);
    assert_eq!(usage["output_tokens"], 244);
}

#[test]
fn fixture_last_call_prefix_and_no_push() {
    let stdout = fixture();
    assert_eq!(last_call_prefix_tokens(&stdout), Some(39222));
    assert!(!turn_pushed(&stdout));
    assert!(!compacted(&stdout));
    let scan = scan_stream_json_result(&stdout);
    assert!(scan.saw_json && !scan.is_error);
    assert_eq!(scan.reconnect_count, 0);
}

#[test]
fn fixture_rate_limits_in_the_usage_api_shape() {
    let expected = json!({
        "five_hour": {"utilization": 4.0, "resets_at": "2026-10-20T10:00:00+00:00"},
        "seven_day": {"utilization": 61.0, "resets_at": "2026-10-21T20:00:00+00:00"},
    });
    assert_eq!(
        scan_stream_json_result(&fixture()).rate_limits,
        Some(expected.clone())
    );
    assert_eq!(
        parse_claude_result(&fixture(), "").rate_limits,
        Some(expected)
    );
}

#[test]
fn last_rate_limit_event_wins_and_one_without_windows_is_skipped() {
    let event = |five: f64| {
        json!({"type": "rate_limit_event", "rate_limit_info": {"unifiedWindows": {
            "five_hour": {"utilization": five, "resetsAt": 1792490400}}}})
    };
    let bare = json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed"}});
    let scan = scan_stream_json_result(&lines(&[event(0.1), event(0.25), bare]));
    assert_eq!(
        scan.rate_limits,
        Some(json!({"five_hour": {"utilization": 25.0, "resets_at": "2026-10-20T10:00:00+00:00"}}))
    );
    assert_eq!(
        scan_stream_json_result(&lines(&[text_event("hi")])).rate_limits,
        None
    );
}

// ── parse_claude_result ───────────────────────────────────────────────

#[test]
fn empty_stdout_says_no_reply() {
    assert_eq!(
        parse_claude_result("  ", "").reply,
        "⚠️ Claude ไม่ส่งข้อความอะไรกลับมา"
    );
    assert_eq!(
        parse_claude_result("", " boom \n").reply,
        "⚠️ Claude ไม่ส่งข้อความอะไรกลับมา: boom"
    );
}

#[test]
fn non_json_stdout_is_returned_as_is() {
    let parsed = parse_claude_result("plain text\n", "");
    assert_eq!(parsed.reply, "plain text");
    assert!(!parsed.finished && parsed.session_id.is_none());
}

#[test]
fn stream_cut_before_result_returns_the_main_agent_text() {
    let stdout = lines(&[
        json!({"type": "system", "subtype": "init", "session_id": "s1"}),
        text_event("ส่วนแรก"),
        json!({"type": "assistant", "parent_tool_use_id": "t1",
               "message": {"content": [{"type": "text", "text": "sub-agent"}]}}),
        json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "t2", "name": "Bash", "input": {}}]}}),
        text_event("ส่วนสอง"),
    ]);
    let parsed = parse_claude_result(&stdout, "");
    assert_eq!(parsed.reply, "ส่วนแรก\n\nส่วนสอง");
    assert!(!parsed.finished);
    assert_eq!(parsed.session_id.as_deref(), Some("s1"));
    assert_eq!(stream_json_text(&stdout), "ส่วนแรก\n\nส่วนสอง");
}

#[test]
fn stream_cut_with_no_text_says_so() {
    let stdout = lines(&[json!({"type": "system", "subtype": "init", "session_id": "s1"})]);
    assert_eq!(
        parse_claude_result(&stdout, "boom").reply,
        "⚠️ Claude ไม่ส่งข้อความอะไรกลับมา: boom"
    );
}

#[test]
fn result_event_marks_the_turn_finished() {
    let stdout = lines(&[
        json!({"type": "system", "subtype": "init", "session_id": "s1"}),
        text_event("เสร็จแล้ว"),
        json!({"type": "result", "result": "เสร็จแล้ว", "is_error": false}),
    ]);
    let parsed = parse_claude_result(&stdout, "");
    assert_eq!(parsed.reply, "เสร็จแล้ว");
    assert!(parsed.finished);
}

#[test]
fn error_result_reports_the_errors_list_not_raw_json() {
    let stdout = lines(&[
        json!({"type": "result", "subtype": "error_during_execution",
        "is_error": true, "session_id": SID,
        "errors": [format!("No conversation found with session ID: {SID}")]}),
    ]);
    assert_eq!(
        parse_claude_result(&stdout, "").reply,
        format!("⚠️ Claude error: No conversation found with session ID: {SID}")
    );
}

#[test]
fn error_result_prefers_result_text() {
    let stdout = lines(&[json!({"type": "result", "is_error": true, "result": "rate limited"})]);
    let parsed = parse_claude_result(&stdout, "");
    assert_eq!(parsed.reply, "⚠️ Claude error: rate limited");
    assert!(is_error_result(&parsed.reply));
}

#[test]
fn result_text_followups_become_chips() {
    let result = "คำตอบปกติ\n<raise>\n<suggest_followups>\n<followups>\n{\"prompt\":\"p1\",\"label\":\"L1\"}\n</followups>\n</suggest_followups>";
    let stdout = lines(&[json!({"type": "result", "is_error": false, "result": result})]);
    let parsed = parse_claude_result(&stdout, "");
    assert_eq!(parsed.reply, "คำตอบปกติ");
    assert_eq!(parsed.chips, vec![chip("p1", "L1")]);
}

#[test]
fn is_error_result_prefixes() {
    for s in ["❌ x", "⚠️ x", "⏱️ x"] {
        assert!(is_error_result(s), "{s}");
    }
    assert!(!is_error_result("ok ⚠️"));
    assert!(!is_error_result("🔄 notice"));
}

// ── resume rejected / errors ──────────────────────────────────────────

#[test]
fn stale_resume_detected_from_the_error_results_errors_list() {
    let stdout = json!({"type": "result", "subtype": "error_during_execution", "is_error": true,
        "session_id": SID, "errors": [format!("No conversation found with session ID: {SID}")]})
    .to_string();
    assert!(claude_resume_rejected(&stdout, "", SID));
    assert!(!claude_resume_rejected(&stdout, "", "another-id"));
    assert!(!claude_resume_rejected(&stdout, "", ""));
}

#[test]
fn stale_resume_ignores_quoted_phrase_in_tool_results() {
    let stdout = lines(&[
        json!({"type": "user", "message": {"content": [{"type": "tool_result",
            "content": format!("No conversation found with session ID: {SID}")}]}}),
        json!({"type": "result", "is_error": false, "result": "No conversation found with session ID"}),
    ]);
    assert!(!claude_resume_rejected(&stdout, "", SID));
}

#[test]
fn stale_resume_from_stderr_and_plain_stdout() {
    let msg = format!(
        "No conversation found with session ID: {}",
        SID.to_uppercase()
    );
    assert!(claude_resume_rejected("", &msg, SID));
    assert!(claude_resume_rejected(&format!("{msg}\n"), "", SID));
    assert!(claude_resume_rejected(
        "",
        "no conversation found with session id",
        SID
    ));
}

#[test]
fn claude_result_errors_returns_the_message_itself() {
    let stdout = json!({"type": "result", "is_error": true,
        "errors": [format!("No conversation found with session ID: {SID}")]})
    .to_string();
    assert_eq!(
        claude_result_errors(&stdout).as_deref(),
        Some(format!("No conversation found with session ID: {SID}").as_str())
    );
    assert_eq!(
        claude_result_errors(&json!({"type": "result", "is_error": false}).to_string()),
        None
    );
    let two = lines(&[
        json!({"type": "result", "is_error": true, "errors": ["a", "", "b"]}),
        json!({"type": "result", "is_error": true, "errors": ["c"]}),
    ]);
    assert_eq!(claude_result_errors(&two).as_deref(), Some("c"));
}

// ── follow-up chips ───────────────────────────────────────────────────

const SAMPLE: &str = "คำตอบปกติ\n<raise>\n<suggest_followups>\n<followups>\n{\"prompt\":\"ทดสอบ dist_new/utility.exe แล้วสลับทับ dist/utility.exe ถ้าใช้ได้\",\"label\":\"สลับไป exe ใหม่\"}\n{\"prompt\":\"Push ทุก commit ที่รอขึ้น origin/main\",\"label\":\"Push ขึ้น origin\"}\n</followups>\n</suggest_followups>";

#[test]
fn strips_markup_and_returns_chips() {
    let (text, chips) = strip_and_extract_followups(SAMPLE);
    assert_eq!(text, "คำตอบปกติ");
    assert_eq!(
        chips,
        vec![
            chip(
                "ทดสอบ dist_new/utility.exe แล้วสลับทับ dist/utility.exe ถ้าใช้ได้",
                "สลับไป exe ใหม่"
            ),
            chip("Push ทุก commit ที่รอขึ้น origin/main", "Push ขึ้น origin"),
        ]
    );
}

#[test]
fn plain_text_passes_through_without_chips() {
    assert_eq!(
        strip_and_extract_followups("คำตอบปกติ"),
        ("คำตอบปกติ".to_string(), vec![])
    );
}

#[test]
fn only_block_gives_chips_and_empty_text() {
    let only = &SAMPLE["คำตอบปกติ\n".len()..];
    let (text, chips) = strip_and_extract_followups(only);
    assert_eq!(text, "");
    assert_eq!(chips.len(), 2);
}

#[test]
fn followups_json_directly_inside_tag() {
    let raw = "<suggest_followups>{\"followups\":[{\"prompt\":\"รัน suite\",\"label\":\"รัน suite เต็ม\"},{\"prompt\":\"git init\",\"label\":\"git init + commit\"}]}</suggest_followups>";
    let (text, chips) = strip_and_extract_followups(&format!("เสร็จแล้ว\n{raw}"));
    assert_eq!(text, "เสร็จแล้ว");
    assert_eq!(labels(&chips), ["รัน suite เต็ม", "git init + commit"]);
    let (text, chips) = strip_and_extract_followups(raw);
    assert!(!text.contains("suggest_followups"));
    assert_eq!(chips.len(), 2);
}

#[test]
fn followups_object_inside_top_level_followups_tag() {
    // Live harness reply shape (2026-10-27): the wrapper object sits in a bare <followups> tag.
    for body in [
        "{\"followups\":[{\"prompt\":\"A\",\"label\":\"a\"},{\"prompt\":\"B\",\"label\":\"b\"}]}",
        "{\"followups\":[\n{\"prompt\":\"A\",\"label\":\"a\"},\n{\"prompt\":\"B\",\"label\":\"b\"}\n]}",
    ] {
        let (text, chips) =
            strip_and_extract_followups(&format!("answer\n\n<followups>\n{body}\n</followups>"));
        assert_eq!(text, "answer");
        assert_eq!(labels(&chips), ["a", "b"]);
    }
}

#[test]
fn a_bare_array_inside_followups_tag_gives_chips() {
    // Job 98a95b41 (deepseek, 2026-11-01): `<followups>[{..},{..}]</followups>` reached Discord as text.
    for body in [
        "[{\"prompt\":\"A\",\"label\":\"a\"},{\"prompt\":\"B\",\"label\":\"b\"}]",
        "[\n{\"prompt\":\"A\",\"label\":\"a\"},\n{\"prompt\":\"B\",\"label\":\"b\"}\n]",
    ] {
        let (text, chips) =
            strip_and_extract_followups(&format!("answer\n\n<followups>{body}</followups>"));
        assert_eq!(text, "answer");
        assert_eq!(labels(&chips), ["a", "b"]);
    }
}

#[test]
fn a_bare_array_inside_suggest_followups_gives_chips() {
    // Smoke S11.83 (deepseek, 2026-11-12): `<suggest_followups>[{..},{..}]</suggest_followups>`
    // gave no chip and the block stayed in the reply; only `<followups>` read arrays.
    let (text, chips) = strip_and_extract_followups(
        "answer\n\n<suggest_followups>[{\"prompt\":\"A\",\"label\":\"a\"},{\"prompt\":\"B\"}]</suggest_followups>",
    );
    assert_eq!(text, "answer");
    assert_eq!(labels(&chips), ["a", "B"]);
}

#[test]
fn a_nested_followups_tag_around_an_array_gives_chips_and_leaves_no_tag() {
    // Thread TH10 (deepseek-v4.1-flash, 2026-11-13):
    // `<followups><followups>[{..},{..}]</followups></followups>` reached Discord as text.
    let (text, chips) = strip_and_extract_followups(
        "answer\n<followups><followups>[{\"prompt\":\"A\",\"label\":\"a\"},{\"prompt\":\"B\",\"label\":\"b\"}]</followups></followups>",
    );
    assert_eq!(labels(&chips), ["a", "b"]);
    assert_eq!(text, "answer");
}

#[test]
fn followup_tags_inside_followups_give_chips() {
    // Job 1e88117c (2026-10-28): one `<followup>{..}</followup>` tag per chip.
    let reply = "answer\n\n<followups>\n<followup>{\"prompt\": \"A\", \"label\": \"a\"}</followup>\n<followup>{\"prompt\": \"B\", \"label\": \"b\"}</followup>\n</followups>";
    let (text, chips) = strip_and_extract_followups(reply);
    assert_eq!(text, "answer");
    assert_eq!(labels(&chips), ["a", "b"]);
}

#[test]
fn an_empty_followups_block_is_stripped() {
    // Job 18ee8145 (deepseek, 2026-10-30): nested empty tags reached Discord as text.
    let reply = "ล้างความจำแล้ว — พร้อมรับคำสั่งใหม่\n\n<followups>\n<followups>\n<followups>\n</followups>\n</followups>\n</followups>";
    let (text, chips) = strip_and_extract_followups(reply);
    assert_eq!(text, "ล้างความจำแล้ว — พร้อมรับคำสั่งใหม่");
    assert!(chips.is_empty());
    for empty in [
        "a\n<followups></followups>",
        "a\n<followups>\n \n</followups>",
    ] {
        assert_eq!(strip_and_extract_followups(empty).0, "a");
    }
    // A block with text that gave no chip is kept: never drop the model's words silently.
    let kept = "a\n<followups>run the suite</followups>";
    assert_eq!(strip_and_extract_followups(kept).0, kept);
}

#[test]
fn malformed_lines_are_skipped() {
    let text = "คำตอบ\n<raise>\n<suggest_followups>\n<followups>\n{\"prompt\":\"ok\",\"label\":\"OK\"}\nnot json\n{\"label\":\"missing prompt\"}\n</followups>\n</suggest_followups>";
    assert_eq!(strip_and_extract_followups(text).1, vec![chip("ok", "OK")]);
}

const BARE_TAIL: &str = "เสร็จครบ — รายงาน\n\nSAENGHARNESS_GOAL {\"met\": [\"a2\"]}\n\n{\"followups\":[{\"prompt\":\"Commit ทั้งงาน PBI-02-06 พร้อม bump APP_VERSION\",\"label\":\"Commit PBI\"},{\"prompt\":\"รัน curl smoke 3 errorCode ซ้ำหลัง boot heal ยืนยันอีกรอบ\",\"label\":\"Smoke ซ้ำ\"},{\"prompt\":\"ทำ Bruno folder ของ PBI-02-06 เมื่อได้เลข ticket\",\"label\":\"ทำ Bruno\"}]}";

#[test]
fn bare_followups_json_at_end_becomes_chips() {
    let (text, chips) = strip_and_extract_followups(BARE_TAIL);
    assert_eq!(
        text,
        "เสร็จครบ — รายงาน\n\nSAENGHARNESS_GOAL {\"met\": [\"a2\"]}"
    );
    assert_eq!(labels(&chips), ["Commit PBI", "Smoke ซ้ำ", "ทำ Bruno"]);
}

#[test]
fn bare_followups_json_in_code_fence_is_stripped() {
    let text = "คำตอบ\n```json\n{\"followups\":[{\"prompt\":\"p\",\"label\":\"L\"}]}\n```";
    assert_eq!(
        strip_and_extract_followups(text),
        ("คำตอบ".to_string(), vec![chip("p", "L")])
    );
}

#[test]
fn suggest_followups_wrapper_with_suffix() {
    let raw = "คำตอบ\n<suggest_followups_params_example>{\"followups\": [{\"prompt\":\"p\",\"label\":\"L\"}]}</suggest_followups_params_example>";
    assert_eq!(
        strip_and_extract_followups(raw),
        ("คำตอบ".to_string(), vec![chip("p", "L")])
    );
}

#[test]
fn suggest_close_tag_matches_case_insensitively() {
    let raw = "คำตอบ\n<Suggest_Followups>{\"followups\": [{\"prompt\":\"p\"}]}</SUGGEST_FOLLOWUPS>\nafter";
    let (text, chips) = strip_and_extract_followups(raw);
    assert_eq!(text, "คำตอบ\n\nafter");
    assert_eq!(chips, vec![chip("p", "p")]);
}

#[test]
fn unclosed_tag_is_cut_to_the_end() {
    let (text, chips) = strip_and_extract_followups("answer\n<raise>\n<suggest_followups>\n<foll");
    assert_eq!(text, "answer");
    assert!(chips.is_empty());
}

const OBJECT_BODY: &str = "{\"followups\":[{\"prompt\":\"A\",\"label\":\"a\"}]}";

#[test]
fn any_tag_name_holding_followup_is_a_block() {
    // Owner 2026-11-21: a model that invents a tag name must not leak its block into Discord.
    for tag in [
        "suggest_followups",
        "followups",
        "followup",
        "next_followups",
        "suggest_followup",
        "followups_v2",
        "FOLLOWUP-next-2",
    ] {
        let raw = format!("answer\n<{tag}>{OBJECT_BODY}</{tag}>");
        let (text, chips) = strip_and_extract_followups(&raw);
        assert_eq!(text, "answer", "{tag}");
        assert_eq!(labels(&chips), ["a"], "{tag}");
    }
}

#[test]
fn a_close_tag_named_differently_from_the_open_tag_closes_the_block() {
    // A mismatched pair (`<suggest_followups> … </followups>`) is still one block.
    let (text, chips) = strip_and_extract_followups(&format!(
        "answer\n<suggest_followups>{OBJECT_BODY}</followups>\nafter"
    ));
    assert_eq!(text, "answer\n\nafter");
    assert_eq!(chips, vec![chip("A", "a")]);
}

#[test]
fn one_chip_per_tag_under_an_invented_wrapper() {
    let reply = "answer\n<next_followups>\n<followup>{\"prompt\": \"A\", \"label\": \"a\"}</followup>\n<followup>{\"prompt\": \"B\", \"label\": \"b\"}</followup>\n</next_followups>";
    let (text, chips) = strip_and_extract_followups(reply);
    assert_eq!(text, "answer");
    assert_eq!(labels(&chips), ["a", "b"]);
}

#[test]
fn an_invented_tag_in_code_stays_text() {
    // The code-fence guard (job 1e55a78f) covers an invented tag too.
    let reply = "the `<next_followups>` and `<followups_v2>` shapes\n```\n<next_followups>x\n```\nend\n<next_followups>{\"followups\":[{\"prompt\":\"p\",\"label\":\"L\"}]}</next_followups>";
    let (text, chips) = strip_and_extract_followups(reply);
    assert_eq!(
        text,
        "the `<next_followups>` and `<followups_v2>` shapes\n```\n<next_followups>x\n```\nend"
    );
    assert_eq!(chips, vec![chip("p", "L")]);
}

#[test]
fn a_malformed_body_in_an_invented_tag_is_stripped_without_chips() {
    let (text, chips) =
        strip_and_extract_followups("answer\n<next_followups>{\"prompt\": </next_followups>");
    assert_eq!(text, "answer");
    assert!(chips.is_empty());
}

#[test]
fn a_prose_body_in_an_invented_tag_is_kept() {
    // Never drop the model's words: a block with prose and no chip stays.
    let kept = "a\n<next_followups>run the suite</next_followups>";
    assert_eq!(strip_and_extract_followups(kept).0, kept);
}

#[test]
fn an_unclosed_invented_tag_is_cut_to_the_end() {
    let (text, chips) = strip_and_extract_followups("answer\n<next_followups>{\"prompt\": \"p\"}");
    assert_eq!(text, "answer");
    assert!(chips.is_empty());
}

#[test]
fn a_stray_close_tag_leaves_no_tag() {
    let (text, chips) = strip_and_extract_followups(&format!(
        "answer\n<followups>{OBJECT_BODY}</followups>\n</followups>"
    ));
    assert_eq!(text, "answer");
    assert_eq!(labels(&chips), ["a"]);
}

#[test]
fn a_tag_named_in_code_is_text_not_a_block() {
    // Job 1e55a78f (2026-11-01): the answer named `<suggest_followups>` in inline code before the
    // real block; the open tag paired with the real close and the reply was cut at the mention.
    let reply = "fixed `<suggest_followups>` and `<followups>` and `<raise>` shapes\n```\n<suggest_followups>x\n```\nend\n\n<suggest_followups>{\"followups\":[{\"prompt\":\"p `<b>`\",\"label\":\"L\"}]}</suggest_followups>";
    let (text, chips) = strip_and_extract_followups(reply);
    assert_eq!(
        text,
        "fixed `<suggest_followups>` and `<followups>` and `<raise>` shapes\n```\n<suggest_followups>x\n```\nend"
    );
    assert_eq!(chips, vec![chip("p `<b>`", "L")]);
    // An unclosed backtick is no code span: the tag after it is real.
    let (text, _) = strip_and_extract_followups("a ` b\n<raise>\n<suggest_followups>\n<foll");
    assert_eq!(text, "a ` b");
}

#[test]
fn followups_json_mid_text_is_left_alone() {
    let text = "ตัวอย่าง payload: {\"followups\":[{\"prompt\":\"p\",\"label\":\"L\"}]} แล้วอธิบายต่อ";
    assert_eq!(
        strip_and_extract_followups(text),
        (text.to_string(), vec![])
    );
}

#[test]
fn truncated_bare_followups_json_is_left_alone() {
    let text = "คำตอบ\n{\"followups\":[{\"prompt\":\"p\",\"lab";
    assert_eq!(split_bare_followups(text), (text.to_string(), vec![]));
    assert_eq!(
        strip_and_extract_followups(text),
        (text.to_string(), vec![])
    );
}

#[test]
fn chip_without_label_falls_back_to_prompt() {
    let long_prompt = format!("รัน smoke ซ้ำหลัง boot heal {}", "y".repeat(120));
    let text = format!(
        "คำตอบ\n{{\"followups\":[{{\"prompt\":\"{long_prompt}\"}},{{\"prompt\":\"p\",\"label\":\"L\"}}]}}"
    );
    let (out, chips) = strip_and_extract_followups(&text);
    assert_eq!(out, "คำตอบ");
    assert_eq!(chips[0].prompt, long_prompt);
    let cut: String = long_prompt.chars().take(79).collect();
    assert_eq!(chips[0].label, format!("{cut}…"));
    assert_eq!(chips[1], chip("p", "L"));
}

// ── last-call prefix ──────────────────────────────────────────────────

#[test]
fn last_call_prefix_tokens_uses_last_assistant_event() {
    let stdout = [
        json!({"type": "assistant", "message": {"usage": {"input_tokens": 100,
            "cache_read_input_tokens": 50, "cache_creation_input_tokens": 25}}})
        .to_string(),
        json!({"type": "assistant", "message": {"usage": {"input_tokens": 200,
            "cache_read_input_tokens": 10, "cache_creation_input_tokens": 5, "output_tokens": 7}}})
        .to_string(),
        json!({"type": "result", "usage": {"input_tokens": 100_000}}).to_string(),
        "not json at all".to_string(),
        String::new(),
    ]
    .join("\n");
    assert_eq!(last_call_prefix_tokens(&stdout), Some(215));
}

#[test]
fn last_call_prefix_tokens_none_without_usage() {
    assert_eq!(last_call_prefix_tokens(""), None);
    assert_eq!(last_call_prefix_tokens("garbage\n{not json}"), None);
    assert_eq!(
        last_call_prefix_tokens(
            &json!({"type": "result", "usage": {"input_tokens": 5}}).to_string()
        ),
        None
    );
    assert_eq!(
        last_call_prefix_tokens(&json!({"type": "assistant", "message": {}}).to_string()),
        None
    );
    assert_eq!(
        last_call_prefix_tokens(
            &json!({"type": "assistant", "message": {"usage": {"input_tokens": "many"}}})
                .to_string()
        ),
        Some(0)
    );
}

// ── git push detection ────────────────────────────────────────────────

fn tool_turn(command: &str, is_error: bool, name: &str) -> String {
    [
        json!({"type": "assistant", "message": {"usage": {}, "content": [
            {"type": "tool_use", "id": "t1", "name": name, "input": {"command": command}}]}}),
        json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t1", "is_error": is_error, "content": "ok"}]}}),
        json!({"type": "result", "usage": {"input_tokens": 1}}),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n")
}

#[test]
fn turn_pushed_detects_successful_git_push() {
    assert!(turn_pushed(&tool_turn("git push", false, "Bash")));
    assert!(turn_pushed(&tool_turn(
        "git commit -m \"x\" && git push origin main",
        false,
        "Bash"
    )));
    assert!(turn_pushed(&tool_turn(
        "git -C repo push",
        false,
        "PowerShell"
    )));
}

#[test]
fn turn_pushed_false_cases() {
    assert!(!turn_pushed(&tool_turn("git push", true, "Bash")));
    assert!(!turn_pushed(&tool_turn(
        "git commit -m \"push the fix\"",
        false,
        "Bash"
    )));
    assert!(!turn_pushed(&tool_turn("git status", false, "Bash")));
    assert!(!turn_pushed(&tool_turn("git push", false, "Read")));
    assert!(!turn_pushed(""));
    assert!(!turn_pushed("garbage\n{not json}"));
    let first_line = tool_turn("git push", false, "Bash");
    assert!(!turn_pushed(first_line.split('\n').next().unwrap()));
}

#[test]
fn is_git_push_handles_paths_and_quotes() {
    assert!(is_git_push("C:\\Git\\bin\\git.exe push"));
    // A whitespace split cuts an unquoted path with a space: the first word is not git.
    assert!(!is_git_push("C:\\Program Files\\Git\\bin\\git.exe push"));
    assert!(is_git_push("/usr/bin/GIT push"));
    assert!(is_git_push("cd x; git push"));
    assert!(!is_git_push("echo 'git push'"));
    assert!(!is_git_push("gitk push"));
}

// ── compaction ────────────────────────────────────────────────────────

#[test]
fn compact_notice_uses_last_pre_tokens_rounded_half_even() {
    let stdout = lines(&[
        json!({"type": "system", "subtype": "compact_boundary", "compact_metadata": {"pre_tokens": 1000}}),
        json!({"type": "system", "subtype": "compact_boundary", "compact_metadata": {"preTokens": 90000}}),
    ]);
    assert!(compacted(&stdout));
    assert_eq!(
        compact_notice(&stdout),
        "🗜️ Claude CLI compact context แล้ว (~90k tokens) — รายละเอียดเก่าถูกสรุป"
    );
    assert!(compact_notice("\"pre_tokens\": 2500").contains("(~2k tokens)"));
    assert!(compact_notice("\"pre_tokens\": 3500").contains("(~4k tokens)"));
    assert!(compact_notice("\"pre_tokens\": 3501").contains("(~4k tokens)"));
    assert!(compact_notice("{}").contains("(~?k tokens)"));
}

// ── follow-up block variants (2026-11-27: `<suggest_followings>` left the raw tag in Discord) ──

const ONE_CHIP: &str = r#"{"followups":[{"prompt":"A","label":"a"}]}"#;

/// `(case, raw reply, stripped text)`; every row must yield exactly the chip `A`/`a`.
fn variant_rows() -> Vec<(&'static str, String, &'static str)> {
    let mut rows: Vec<(&'static str, String, &'static str)> = vec![];
    for tag in [
        "suggest_followups",
        "suggest_followings",
        "followups",
        "follow_ups",
        "follow-ups",
        "suggested_follow_ups",
        "FollowUps",
    ] {
        rows.push((
            "tag name",
            format!("answer\n<{tag}>{ONE_CHIP}</{tag}>"),
            "answer",
        ));
    }
    for (open, close) in [
        (r#"<suggest_followups type="json">"#, "</suggest_followups>"),
        ("< suggest_followups >", "</ suggest_followups>"),
    ] {
        rows.push((
            "tag attributes",
            format!("answer\n{open}{ONE_CHIP}{close}"),
            "answer",
        ));
    }
    rows.push((
        "unclosed open tag",
        format!("answer\n<suggest_followups>{ONE_CHIP}"),
        "answer",
    ));
    rows.push((
        "unclosed open tag, array",
        r#"answer <followups>[{"prompt":"A","label":"a"}]"#.into(),
        "answer",
    ));
    rows.push((
        "bare + close tag",
        format!("answer\n{ONE_CHIP}</suggest_followups>"),
        "answer",
    ));
    rows.push((
        "bare + fence + close tags",
        format!("answer\n```json\n{ONE_CHIP}\n```\n</followups></suggest_followups>"),
        "answer",
    ));
    for key in [
        "followups",
        "follow_ups",
        "followUps",
        "follow-ups",
        "suggestions",
        "next_steps",
        "Next-Steps",
    ] {
        let obj = format!(r#"{{"{key}":[{{"prompt":"A","label":"a"}}]}}"#);
        rows.push(("list key, bare", format!("answer\n{obj}"), "answer"));
        rows.push((
            "list key, tagged",
            format!("answer\n<followups>{obj}</followups>"),
            "answer",
        ));
    }
    rows.push((
        "chip key aliases",
        r#"answer <followups>{"followups":[{"task":"A","title":"a"}]}</followups>"#.into(),
        "answer",
    ));
    rows.push((
        "fence inside tag",
        format!("answer <followups>\n```json\n{ONE_CHIP}\n```\n</followups>"),
        "answer",
    ));
    rows.push((
        "trailing commas",
        r#"answer <followups>{"followups":[{"prompt":"A","label":"a",},],}</followups>"#.into(),
        "answer",
    ));
    rows.push((
        "curly quotes",
        "answer <followups>{“followups”:[{“prompt”:“A”,“label”:“a”}]}</followups>".into(),
        "answer",
    ));
    rows
}

#[test]
fn every_followup_variant_gives_the_chip_and_strips_the_block() {
    for (case, raw, want_text) in variant_rows() {
        let (text, chips) = strip_and_extract_followups(&raw);
        assert_eq!(
            (text.as_str(), chips.clone()),
            (want_text, vec![chip("A", "a")]),
            "{case}: {raw}"
        );
    }
}

#[test]
fn followup_words_without_a_block_stay_text() {
    for raw in [
        "Follow the steps, then follow up tomorrow.",
        "I will suggest followups later: no JSON here.",
        "use `<suggest_followings>{\"followups\":[{\"prompt\":\"A\"}]}</suggest_followings>` as the tag",
        "<suggest_followings>please follow these words</suggest_followings>",
    ] {
        let (text, chips) = strip_and_extract_followups(raw);
        assert!(chips.is_empty(), "{raw}");
        assert_eq!(text, raw, "{raw}");
    }
}
