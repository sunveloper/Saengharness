// From claude-mem (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Observer prompt tests (observation prompt,
//! summary prompt, field truncation, image stripping, framing split).

use chrono::NaiveDate;
use memory::observer::{
    Mode, OBS_PROMPT_FIELD_MAX_CHARS, ToolEvent, build_continuation_prompt, build_init_prompt,
    build_observation_prompt, build_summary_prompt, split_framing_prompt,
    strip_image_payloads_from_field, wrap_prior_context,
};
use serde_json::{Value, json};

const REDACTION_HINT: &str = "If you see a \"<redacted type='...'/>\" marker";

fn day(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

fn event(tool: &str, input: &str, output: &str) -> ToolEvent {
    ToolEvent {
        tool_name: tool.to_string(),
        tool_input: input.to_string(),
        tool_output: output.to_string(),
        created_at_epoch_ms: 1_790_000_000_123,
        cwd: Some("/repo".to_string()),
    }
}

fn obs_prompt(tool: &str, input: Value, output: Value) -> String {
    build_observation_prompt(
        &event(tool, &input.to_string(), &output.to_string()),
        OBS_PROMPT_FIELD_MAX_CHARS,
        false,
    )
}

fn has_run(s: &str, c: char, n: usize) -> bool {
    let mut run = 0;
    for ch in s.chars() {
        run = if ch == c { run + 1 } else { 0 };
        if run >= n {
            return true;
        }
    }
    false
}

fn base64(head: &str, n: usize) -> String {
    format!("{head}{}", "A".repeat(n))
}

// --- mode ---

#[test]
fn builtin_mode_loads() {
    let mode = Mode::builtin();
    assert_eq!(mode.types()[0], "bugfix");
    assert!(mode.types().iter().any(|t| t == "discovery"));
    assert!(!mode.prompt("footer").is_empty());
    assert_eq!(mode.prompt("format_examples"), "");
}

// --- observation prompt ---

#[test]
fn observation_prompt_rules() {
    let p = obs_prompt(
        "exec_command",
        json!({"cmd": "pwd"}),
        json!({"output": "/repo"}),
    );
    assert!(p.starts_with("<observed_from_primary_session>\n  <what_happened>exec_command</what_happened>\n  <occurred_at>2026-09-21T"));
    assert!(p.contains(".123Z</occurred_at>\n  <working_directory>/repo</working_directory>\n  <parameters>{\n  \"cmd\": \"pwd\"\n}</parameters>"));
    assert!(p.contains("Return either one or more <observation>...</observation> blocks, or <skip_summary reason=\"noise\" />"));
    assert!(p.contains("Concrete debugging findings from logs, queue state, database rows, session routing, or code-path inspection"));
    assert!(p.contains("Never reply with an empty response, or with prose such as \"Skipping\", \"No substantive tool executions\""));
    assert!(p.contains(
        "Only <observation> blocks or the <skip_summary /> sentinel complete this tool use"
    ));
    assert!(!p.contains("reason=\"oversize\""));
    assert!(!p.contains("Your previous reply used tags outside the observation format."));
    let restated =
        build_observation_prompt(&event("Bash", "{}", "{}"), OBS_PROMPT_FIELD_MAX_CHARS, true);
    assert!(restated.ends_with("Use only <type>, <title>, <subtitle>, <facts>, <narrative>, <concepts>, <files_read> and <files_modified> inside each <observation>."));
}

#[test]
fn observation_prompt_plain_text_fields() {
    let p = build_observation_prompt(&event("Bash", "ls -la", "not json"), 16_000, false);
    assert!(p.contains("<parameters>\"ls -la\"</parameters>"));
    assert!(p.contains("<outcome>\"not json\"</outcome>"));
    let mut ev = event("Bash", "{}", "{}");
    ev.cwd = None;
    assert!(!build_observation_prompt(&ev, 16_000, false).contains("working_directory"));
}

#[test]
fn redaction_hint_only_with_marker() {
    let plain = obs_prompt("Bash", json!({"command": "ls"}), json!({"output": "ok"}));
    let redacted = obs_prompt(
        "Bash",
        json!({"command": "curl -H 'Authorization: Bearer <redacted type='openai_key'/>'"}),
        json!({"output": "ok"}),
    );
    assert!(!plain.contains(REDACTION_HINT));
    assert!(redacted.contains(REDACTION_HINT));
}

#[test]
fn summary_prompt() {
    let mode = Mode::builtin();
    let p = build_summary_prompt(mode, "Used <redacted type='openai_key'/> during setup.");
    assert!(p.starts_with("--- MODE SWITCH: PROGRESS SUMMARY ---\n"));
    assert!(p.contains("Used <redacted type='openai_key'/> during setup."));
    assert!(p.contains(REDACTION_HINT));
    assert!(p.contains(
        "do not infer the literal value or copy the marker itself into generated memory content."
    ));
    assert!(p.ends_with(mode.prompt("summary_footer")));
    let p = build_summary_prompt(mode, "Nothing happened.");
    assert!(p.contains("reply with exactly <skip_summary reason=\"nothing durable\" /> instead of an empty response or prose"));
    assert!(!p.contains(REDACTION_HINT));
    assert!(p.contains(&format!(
        "<request>{}</request>",
        mode.prompt("xml_summary_request_placeholder")
    )));
}

// --- truncation ---

#[test]
fn truncates_oversized_field() {
    let huge = format!("HEAD_SENTINEL{}TAIL_SENTINEL", "A".repeat(60_000));
    let p = obs_prompt("Read", json!({"file": "big.txt"}), json!({"content": huge}));
    assert!(p.contains("<elided"));
    assert!(p.contains("reason=\"oversize\""));
    assert!(p.contains("HEAD_SENTINEL"));
    assert!(p.contains("TAIL_SENTINEL"));
    assert!(p.len() < 40_000);
    // raw = pretty JSON: `{\n  "content": "` (16) + 60026 + `"\n}` (3) = 60045 UTF-16 units
    assert!(p.contains(
        "\n... <elided chars=\"45645\" original_size_chars=\"60045\" reason=\"oversize\" /> ...\n"
    ));
}

#[test]
fn truncation_never_splits_a_surrogate_pair() {
    // `"` + 9598 a puts the emoji at units 9599-9600: the head cut (9600) lands inside it.
    let text = format!("{}🧠{}", "a".repeat(9_598), "b".repeat(20_000));
    let p = build_observation_prompt(
        &event("Read", "{}", &json!(text).to_string()),
        16_000,
        false,
    );
    assert!(!p.contains('\u{FFFD}'));
    assert!(p.contains("reason=\"oversize\""));
}

// --- image stripping ---

fn screenshot_outcome() -> Value {
    json!({"content": [
        {"type": "text", "text": "Took a screenshot of the viewport at 1280x720."},
        {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": base64("iVBORw0KGgoAAAANSUhEUg", 200_000)}}
    ]})
}

#[test]
fn strips_anthropic_image_block() {
    let p = obs_prompt(
        "mcp__browser__computer",
        json!({"action": "screenshot"}),
        screenshot_outcome(),
    );
    assert!(!has_run(&p, 'A', 200));
    assert!(!p.contains("iVBORw0KGgo"));
    assert!(p.contains("Took a screenshot of the viewport"));
    assert!(p.contains("image data withheld from the observer"));
    assert!(p.contains("image/png"));
    assert!(p.len() < 2_000);
}

#[test]
fn strips_nested_and_openai_images() {
    let b = base64("iVBORw0KGgoAAAANSUhEUg", 200_000);
    let p = obs_prompt(
        "mcp__browser__batch",
        json!({"steps": [{"shot": {"type": "image", "source": {"data": b}}}]}),
        json!({"results": {"pages": [{"blocks": [{"type": "image", "source": {"data": b}}]}]}}),
    );
    assert!(!has_run(&p, 'A', 200));
    let p = obs_prompt(
        "some_openai_tool",
        json!({}),
        json!({"content": [{"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{b}")}}]}),
    );
    assert!(!has_run(&p, 'A', 200));
    assert!(p.contains("image data withheld from the observer"));
}

#[test]
fn keeps_url_images_and_ordinary_output() {
    let p = obs_prompt(
        "some_openai_tool",
        json!({}),
        json!({"content": [{"type": "image_url", "image_url": {"url": "https://example.com/shot.png"}}]}),
    );
    assert!(p.contains("https://example.com/shot.png"));
    let p = obs_prompt(
        "mcp__browser__shot",
        json!({}),
        json!({"content": [{"type": "image", "source": {"type": "url", "url": "https://example.com/shot.png"}}]}),
    );
    assert!(p.contains("https://example.com/shot.png"));
    assert!(!p.contains("withheld"));
    let p = obs_prompt(
        "exec_command",
        json!({"cmd": "pwd"}),
        json!({"output": "/repo", "type": "image_of_the_day"}),
    );
    assert!(p.contains("/repo"));
    assert!(p.contains("image_of_the_day"));
    assert!(!p.contains("withheld"));
}

#[test]
fn elides_data_url_sources_any_case() {
    for scheme in ["data", "DATA"] {
        let p = obs_prompt(
            "mcp__browser__shot",
            json!({}),
            json!({"content": [{"type": "image", "source": {"type": "url", "url": format!("{scheme}:image/png;base64,{}", "A".repeat(100_000))}}]}),
        );
        assert!(!has_run(&p, 'A', 200), "{scheme}");
        assert!(
            p.contains("image data withheld from the observer"),
            "{scheme}"
        );
    }
}

#[test]
fn strips_mcp_image_block() {
    let b = base64("/9j/4AAQSkZJRgABAQAAAQ", 200_000);
    let p = obs_prompt(
        "mcp__cua_repl__js",
        json!({"code": "await tab.screenshot()"}),
        json!({"content": [
            {"type": "text", "text": "Browser tab: 1, Title: \"katalog\""},
            {"type": "image", "data": b, "mimeType": "image/png", "_meta": {"codex/imageDetail": "original"}}
        ], "isError": false}),
    );
    assert!(!has_run(&p, 'A', 200));
    assert!(p.contains("Browser tab: 1"));
    assert!(p.contains("image data withheld from the observer"));
    assert!(p.contains(&b.len().to_string()));
    assert!(p.contains("image/png"));
    let p = obs_prompt(
        "mcp__cua_repl__js",
        json!({}),
        json!({"content": [{"type": "image", "data": {"ref": "frame-1"}}]}),
    );
    assert!(p.contains("frame-1"));
    assert!(!p.contains("image data withheld from the observer"));
}

#[test]
fn elides_inline_data_image_url_strings() {
    let b = base64("/9j/4AAQSkZJRgABAQAAAQ", 200_000);
    let p = obs_prompt(
        "mcp__cua_repl__js",
        json!({}),
        json!({"_meta": {"codex/toolSurface": {"screenshot": {"pageUrl": "http://127.0.0.1:8765/", "tabId": "1", "url": format!("data:image/jpeg;base64,{b}")}}}}),
    );
    assert!(!has_run(&p, 'A', 200));
    assert!(p.contains(&format!(
        "data:image/jpeg;base64,<elided {} bytes>",
        b.len()
    )));
    assert!(p.contains("http://127.0.0.1:8765/"));
    assert!(p.contains("\"tabId\": \"1\""));
    let p = obs_prompt(
        "t",
        json!({}),
        json!({"shots": [format!("DATA:image/png;base64,{b}")]}),
    );
    assert!(p.contains(&format!("<elided {} bytes>", b.len())));
    let icon = format!("data:image/png;base64,{}", "B".repeat(100));
    assert!(obs_prompt("t", json!({}), json!({"favicon": icon})).contains(&icon));
    let p = obs_prompt(
        "t",
        json!({}),
        json!({"note": format!("data:text/plain;base64,{}", "C".repeat(2_000))}),
    );
    assert!(has_run(&p, 'C', 2_000));
}

fn mcp_result(b: &str) -> Value {
    json!({"content": [
        {"type": "text", "text": "Browser tab: 1, Title: \"katalog\""},
        {"type": "image", "data": b, "mimeType": "image/png"}
    ], "isError": false})
}

#[test]
fn strips_inside_json_strings() {
    let b = base64("/9j/4AAQSkZJRgABAQAAAQ", 200_000);
    let result = mcp_result(&b);
    // double-encoded field
    let field = Value::String(Value::String(result.to_string()).to_string());
    let out = strip_image_payloads_from_field(&field);
    let Value::String(s) = &out else {
        panic!("expected string, got {out:?}")
    };
    assert!(!has_run(s, 'A', 200));
    let inner: Value = serde_json::from_str(s).unwrap();
    assert!(
        inner["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Browser tab: 1")
    );
    assert_eq!(inner["content"][1]["type"], "image");
    assert_eq!(inner["content"][1]["bytes"], b.len());
    assert_eq!(inner["content"][1]["mimeType"], "image/png");
    // JSON string nested in an ordinary field
    let field = Value::String(json!({"exitCode": 0, "stdout": result.to_string()}).to_string());
    let out = strip_image_payloads_from_field(&field);
    assert_eq!(out["exitCode"], 0);
    let stdout = out["stdout"].as_str().unwrap();
    assert!(!has_run(stdout, 'A', 200));
    let parsed: Value = serde_json::from_str(stdout).unwrap();
    assert!(
        parsed["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Browser tab: 1")
    );
}

#[test]
fn leaves_fields_without_images_alone() {
    let rows: Vec<Value> = (0..40)
        .map(|i| json!({"id": i, "name": format!("row {i}")}))
        .collect();
    let parsed_field = json!({"stdout": json!({"rows": rows}).to_string()});
    assert_eq!(strip_image_payloads_from_field(&parsed_field), parsed_field);
    let text_field = Value::String(parsed_field.to_string());
    assert_eq!(strip_image_payloads_from_field(&text_field), text_field);
    let short = json!({"type": "image", "data": "abc"}).to_string();
    assert!(short.len() < 256);
    let f = json!({"note": short});
    assert_eq!(strip_image_payloads_from_field(&f), f);
    let f = json!({"stdout": format!("{{ not json {}", "x".repeat(500))});
    assert_eq!(strip_image_payloads_from_field(&f), f);
    let rows: Vec<Value> = (0..3_000)
        .map(|i| json!({"id": i, "text": format!("image Igor {i}"), "path": format!("/assets/{i}.png")}))
        .collect();
    let f = json!({"stdout": json!({"rows": rows}).to_string()});
    assert_eq!(strip_image_payloads_from_field(&f), f);
}

#[test]
fn stripping_is_idempotent() {
    let b = base64("/9j/4AAQSkZJRgABAQAAAQ", 200_000);
    let cases = [
        json!({"content": [{"type": "image", "data": b, "mimeType": "image/png"}]}),
        json!({"screenshot": {"tabId": "1", "url": format!("data:image/jpeg;base64,{b}")}}),
        Value::String(json!({"content": [{"type": "image", "data": b}]}).to_string()),
    ];
    for payload in cases {
        let text = Value::String(payload.to_string());
        let once = strip_image_payloads_from_field(&text);
        assert_ne!(once, text);
        assert_eq!(strip_image_payloads_from_field(&once), once);
        let once_text = Value::String(once.to_string());
        assert_eq!(strip_image_payloads_from_field(&once_text), once_text);
    }
}

#[test]
fn nested_json_string_depth_guard_and_escapes() {
    let b = base64("/9j/4AAQSkZJRgABAQAAAQ", 200_000);
    let field = json!({"stdout": json!({"tabId": "1", "url": format!("data:image/png;base64,{b}")}).to_string()});
    let out = strip_image_payloads_from_field(&field);
    let inner: Value = serde_json::from_str(out["stdout"].as_str().unwrap()).unwrap();
    assert_eq!(
        inner,
        json!({"tabId": "1", "url": format!("data:image/png;base64,<elided {} bytes>", b.len())})
    );
    let image = json!({"type": "image", "data": b}).to_string();
    let nest = |levels: usize| {
        let mut node = Value::String(image.clone());
        for _ in 0..levels {
            node = json!({"a": node});
        }
        node
    };
    let shallow = nest(3);
    assert_ne!(strip_image_payloads_from_field(&shallow), shallow);
    let deep = nest(20);
    assert_eq!(strip_image_payloads_from_field(&deep), deep);
    // two string levels deep, quotes escaped
    let inner =
        json!({"content": [{"type": "image", "data": b}], "pad": "p".repeat(300)}).to_string();
    let field = json!({"stdout": json!({"result": inner}).to_string()});
    let out = strip_image_payloads_from_field(&field);
    let stdout = out["stdout"].as_str().unwrap();
    assert!(!has_run(stdout, 'A', 200));
    let level1: Value = serde_json::from_str(stdout).unwrap();
    let level2: Value = serde_json::from_str(level1["result"].as_str().unwrap()).unwrap();
    assert_eq!(level2["content"][0]["type"], "image");
    assert_eq!(level2["content"][0]["bytes"], b.len());
}

// --- framing prompts ---

#[test]
fn init_prompt_and_split() {
    let mode = Mode::builtin();
    let init = build_init_prompt(mode, "fix the login redirect", "", day("2026-10-04"));
    assert!(init.ends_with(mode.prompt("header_memory_start")));
    assert!(init.starts_with(mode.prompt("system_identity")));
    assert!(init.contains("<requested_at>2026-10-04</requested_at>"));
    let split = split_framing_prompt(&init);
    let request = split.user_request.unwrap();
    assert!(request.starts_with("<observed_from_primary_session>"));
    assert!(request.contains("<user_request>fix the login redirect</user_request>"));
    assert!(!split.instructions.contains("<user_request>"));
    assert!(split.instructions.contains("<observation>"));
    assert!(!split.instructions.contains("\n\n\n"));
    let types = mode.types().join(" | ");
    assert!(
        split
            .instructions
            .contains(&format!("<type>[ {types} ]</type>"))
    );
}

#[test]
fn continuation_prompt_and_split() {
    let mode = Mode::builtin();
    let p = build_continuation_prompt(
        mode,
        "keep going",
        "Earlier: fixed the parser.",
        day("2026-10-05"),
    );
    assert!(p.ends_with(mode.prompt("header_memory_continued")));
    let split = split_framing_prompt(&p);
    assert!(
        split
            .user_request
            .unwrap()
            .contains("<user_request>keep going</user_request>")
    );
    assert!(split.instructions.contains("Earlier: fixed the parser."));
    assert!(!split.instructions.contains("<user_request>"));
    let footer_end =
        split.instructions.find(mode.prompt("footer")).unwrap() + mode.prompt("footer").len();
    assert!(
        split
            .instructions
            .find(mode.prompt("continuation_greeting"))
            .unwrap()
            > footer_end
    );
    assert!(
        split
            .instructions
            .find("Earlier: fixed the parser.")
            .unwrap()
            > footer_end
    );
}

#[test]
fn fixed_block_is_shared() {
    let mode = Mode::builtin();
    let a = split_framing_prompt(&build_init_prompt(mode, "a", "BRIEF A", day("2026-10-04")))
        .instructions;
    let b = split_framing_prompt(&build_continuation_prompt(
        mode,
        "b",
        "BRIEF B",
        day("2026-10-05"),
    ))
    .instructions;
    let footer_end = a.find(mode.prompt("footer")).unwrap() + mode.prompt("footer").len();
    assert_eq!(a[..footer_end], b[..footer_end]);
}

#[test]
fn split_without_request_block() {
    let s = split_framing_prompt("Condense the tool payload below.");
    assert_eq!(s.instructions, "Condense the tool payload below.");
    assert_eq!(s.user_request, None);
}

#[test]
fn prior_context_wrap() {
    assert_eq!(wrap_prior_context("   \n"), "");
    assert_eq!(
        wrap_prior_context("  Earlier work \n"),
        "\n<session_start_context>\nEarlier work\n</session_start_context>\n\nThe context above is what you have already recorded for this work. Continue from\nthere: do not re-record it, and do not treat its absence from the conversation\nabove as meaning the work did not happen."
    );
}
