//! `ge_web::page` pure parts: port parse, target pick, answer cleanup, done decision, script build.

use std::time::Duration;

use bot::ge_web::page::*;
use bot::ge_web::selectors;
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let path = format!(
        "{}/../../tests/fixtures/ge_web/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn port_is_the_first_line() {
    assert_eq!(
        parse_active_port("9222\n/devtools/browser/abc\n"),
        Some(9222)
    );
    assert_eq!(parse_active_port("  51234 \r\n/x"), Some(51234));
    assert_eq!(parse_active_port(""), None);
    assert_eq!(parse_active_port("0\n"), None);
    assert_eq!(parse_active_port("abc\n"), None);
}

#[test]
fn signed_in_tab_is_picked() {
    let t = pick_target(&fixture("targets_signed_in.json")).unwrap();
    assert_eq!(t.id, "T1");
    assert!(t.ws_url.ends_with("/devtools/page/T1"));
}

#[test]
fn logged_out_hosts_are_not_logged_in() {
    let both = fixture("targets_logged_out.json");
    assert_eq!(pick_target(&both), Err(PageError::NotLoggedIn));
    let auth = json!([both[0].clone()]);
    assert_eq!(pick_target(&auth), Err(PageError::NotLoggedIn));
    let aipass = json!([both[1].clone()]);
    assert_eq!(pick_target(&aipass), Err(PageError::NotLoggedIn));
}

#[test]
fn no_matching_tab() {
    assert_eq!(pick_target(&json!([])), Err(PageError::NoTab));
    let other = json!([{"id":"A","type":"page","url":"https://example.com/","webSocketDebuggerUrl":"ws://x"}]);
    assert_eq!(pick_target(&other), Err(PageError::NoTab));
    assert_eq!(pick_target(&json!({})), Err(PageError::NoTab));
    // A look-alike host is not the app.
    let fake = json!([{"id":"A","type":"page","url":"https://evil.example/?u=vertexaisearch.cloud.google","webSocketDebuggerUrl":"ws://x"}]);
    assert_eq!(pick_target(&fake), Err(PageError::NoTab));
}

#[test]
fn answer_cleanup_strips_hidden_note() {
    assert_eq!(
        clean_answer("  See docs opens in a new tab for more\n"),
        "See docs  for more"
    );
    assert_eq!(clean_answer("plain"), "plain");
}

fn st(count: usize, busy: bool, mic: bool, text: &str) -> UiState {
    UiState {
        count,
        busy,
        mic,
        text: text.into(),
    }
}

#[test]
fn done_needs_every_condition() {
    let ok = Duration::from_millis(1000);
    assert!(is_done(1, &st(2, false, true, "a"), ok));
    assert!(!is_done(2, &st(2, false, true, "a"), ok), "no new node");
    assert!(!is_done(1, &st(2, true, true, "a"), ok), "busy");
    assert!(!is_done(1, &st(2, false, false, "a"), ok), "mic not back");
    assert!(
        !is_done(1, &st(2, false, true, "a"), Duration::from_millis(999)),
        "unstable"
    );
    assert!(!is_done(1, &st(2, false, true, ""), ok), "empty text");
}

#[test]
fn code_part_becomes_a_tool_call_fence() {
    let parts: Vec<Part> = serde_json::from_value(json!([
        {"kind": "text", "text": "Sure\n"},
        {"kind": "code", "lang": "tool_call", "text": "{\"name\":\"ls\",\"arguments\":{\"p\":\".\"}}\n"}
    ]))
    .unwrap();
    let text = join_parts(&parts);
    assert!(text.contains("```tool_call\n{"), "{text}");
    let p = bot::ge_web::codec::parse_answer(&text);
    assert_eq!(p.tool_calls.len(), 1);
    assert_eq!(p.tool_calls[0].name, "ls");
    assert_eq!(p.content.as_deref(), Some("Sure"));
}

#[test]
fn indented_text_is_trimmed_around_the_fence() {
    let parts: Vec<Part> = serde_json::from_value(json!([
        {"kind": "text", "text": "\n      \n   \n  \n"},
        {"kind": "code", "lang": "tool_call", "text": "{\"name\":\"ls\",\"arguments\":{}}"},
        {"kind": "text", "text": "   \n      "}
    ]))
    .unwrap();
    let text = join_parts(&parts);
    assert_eq!(
        text.trim(),
        "```tool_call\n{\"name\":\"ls\",\"arguments\":{}}\n```"
    );
    assert_eq!(bot::ge_web::codec::parse_answer(&text).tool_calls.len(), 1);
}

#[test]
fn answer_script_filters_prompt_echo() {
    let s = selectors::script(selectors::STATE, "");
    assert!(s.contains("UCS-RESPONSE-MARKDOWN") && s.contains("answers()"));
}

#[test]
fn error_display_names_the_models_seen() {
    let e = PageError::ModelMissing {
        wanted: "X".into(),
        seen: vec!["Auto".into()],
    };
    assert!(e.to_string().contains("Auto"));
    assert!(PageError::NotLoggedIn.to_string().contains("!ge login"));
}

#[test]
fn script_substitutes_selectors_and_quotes_the_arg() {
    let s = selectors::script(selectors::CLICK_ITEM, "Gemini \"4\"");
    assert!(!s.contains('$'), "unreplaced token in {s}");
    assert!(s.contains(r#""md-menu-item""#));
    assert!(s.contains(r#""Gemini \"4\"""#));
    let st = selectors::script(selectors::STATE, "");
    assert!(st.contains("ucs-fast-markdown") && st.contains(".markdown-document"));
}
