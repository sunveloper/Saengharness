//! `ge_web::codec`: tool spec render, incremental send, prefix break, answer parse.

use bot::ge_web::codec::*;
use serde_json::json;

fn req(v: serde_json::Value) -> Request {
    serde_json::from_value(v).unwrap()
}

fn base() -> serde_json::Value {
    json!({
        "model": "x",
        "tools": [
            {"type":"function","function":{"name":"read_file","description":"Read a file.\nSecond line.","parameters":{"type":"object","properties":{"path":{"type":"string"}}}}},
            {"type":"function","function":{"name":"edit_file","description":"Edit","parameters":{"type":"object"}}}
        ],
        "messages": [
            {"role":"system","content":"You are Anvil."},
            {"role":"user","content":[{"type":"text","text":"fix it"}]},
            {"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"a\"}"}}]},
            {"role":"tool","tool_call_id":"c1","name":"read_file","content":"file body"},
            {"role":"user","content":"thanks"}
        ]
    })
}

#[test]
fn first_render_has_tools_rule_and_history() {
    let t = render_first(&req(base()), 1000);
    assert!(t.starts_with("You are Anvil."));
    assert!(t.contains("- read_file: Read a file.\n  parameters: {\"type\":\"object\""));
    assert!(!t.contains("Second line"));
    assert!(t.contains("- edit_file: Edit"));
    assert!(t.contains("fenced blocks whose info string is `tool_call`"));
    assert!(
        t.contains("```tool_call\n{\"name\":\"read_file\",\"arguments\":{\"path\":\"a\"}}\n```")
    );
    assert!(t.contains("<tool_result name=\"read_file\" id=\"c1\">file body</tool_result>"));
    assert!(t.ends_with(REMINDER), "{t}");
}

#[test]
fn incremental_send_only_new_non_assistant() {
    // chat holds messages[0..3] (system, user, assistant call is our own answer at index 2)
    let r = req(base());
    let s = plan_send(&r, 2, 1000);
    assert!(!s.new_chat);
    assert_eq!(
        s.text,
        format!(
            "<tool_result name=\"read_file\" id=\"c1\">file body</tool_result>\n\nthanks\n\n{REMINDER}"
        )
    );
    assert_eq!(s.new_sent_count, 5);
}

#[test]
fn prefix_break_and_shrunk_history_open_new_chat() {
    let r = req(base());
    // messages[1] is a user message, not our answer: prefix broken
    let s = plan_send(&r, 1, 1000);
    assert!(s.new_chat);
    assert!(s.text.contains("Available tools:"));
    // shrunk
    assert!(plan_send(&r, 9, 1000).new_chat);
    // nothing sent yet
    assert!(plan_send(&r, 0, 1000).new_chat);
    // nothing new after our answer
    assert!(plan_send(&r, 4, 1000).new_chat);
}

#[test]
fn result_cut_marker() {
    let mut v = base();
    v["messages"][3]["content"] = json!("abcdefghij");
    let s = plan_send(&req(v), 2, 4);
    assert!(
        s.text.contains(">abcd[... cut 6 chars]</tool_result>"),
        "{}",
        s.text
    );
}

#[test]
fn session_key_stable_and_sensitive() {
    let a = session_key(&req(base()));
    assert_eq!(a, session_key(&req(base())));
    assert_eq!(a.len(), 64);
    let mut v = base();
    v["messages"][0]["content"] = json!("other");
    assert_ne!(a, session_key(&req(v)));
}

#[test]
fn parse_one_many_and_json_fence() {
    let p = parse_answer(
        "Reading.\n```tool_call\n{\"name\":\"read_file\",\"arguments\":{\"path\":\"a\"}}\n```\n",
    );
    assert_eq!(p.error, None);
    assert_eq!(p.content.as_deref(), Some("Reading."));
    assert_eq!(
        p.tool_calls,
        vec![ToolCall {
            id: "call_0".into(),
            name: "read_file".into(),
            arguments_json: "{\"path\":\"a\"}".into()
        }]
    );

    let p = parse_answer(
        "```tool_call\n{\"name\":\"a\",\"arguments\":{}}\n```\n```json\n{\"name\":\"b\",\"arguments\":{\"x\":1}}\n```",
    );
    assert_eq!(p.content, None);
    let names: Vec<_> = p
        .tool_calls
        .iter()
        .map(|c| (c.id.as_str(), c.name.as_str()))
        .collect();
    assert_eq!(names, vec![("call_0", "a"), ("call_1", "b")]);
    assert_eq!(p.tool_calls[1].arguments_json, "{\"x\":1}");
}

#[test]
fn parse_malformed_sets_error() {
    let p = parse_answer("```tool_call\n{\"name\": \"a\", \"arguments\": \n```");
    assert!(p.tool_calls.is_empty());
    let e = p.error.expect("error set");
    assert!(e.contains("EOF") || e.contains("expected"), "{e}");
    assert!(retry_prompt(&e).contains(&e));
    let p = parse_answer("```tool_call\n{\"arguments\":{}}\n```");
    assert!(p.error.unwrap().contains("name"));
}

#[test]
fn parse_repairs_trailing_text_after_call() {
    // live 2026-12-12: `trailing characters at line 1 column 156`
    let p = parse_answer(
        "```tool_call\n{\"name\":\"read_file\",\"arguments\":{\"path\":\"a\"}} and then more\n```",
    );
    assert_eq!(p.error, None);
    assert_eq!(p.tool_calls.len(), 1);
    assert_eq!(p.tool_calls[0].arguments_json, "{\"path\":\"a\"}");
    assert!(p.repaired.expect("repaired").contains("trailing"));
    assert_eq!(p.content, None);

    // two objects in one block: the first one is taken
    let p = parse_answer(
        "```tool_call\n{\"name\":\"a\",\"arguments\":{}}\n{\"name\":\"b\",\"arguments\":{}}\n```",
    );
    assert_eq!(p.error, None);
    assert_eq!(p.tool_calls.len(), 1);
    assert_eq!(p.tool_calls[0].name, "a");
    assert!(p.repaired.is_some());

    // garbage stays an error, no repair
    let p = parse_answer("```tool_call\nnot json at all\n```");
    assert!(p.tool_calls.is_empty());
    assert!(p.error.is_some());
    assert_eq!(p.repaired, None);

    // a first object without the call shape is not repaired
    let p = parse_answer("```tool_call\n{\"x\":1} tail\n```");
    assert!(p.error.is_some());
    assert!(p.tool_calls.is_empty());
}

#[test]
fn parse_plain_text_and_foreign_fences() {
    let p = parse_answer("Here:\n```json\n{\"a\":1}\n```\n```rust\nfn main(){}\n```\ndone");
    assert!(p.tool_calls.is_empty());
    assert_eq!(p.error, None);
    let c = p.content.unwrap();
    assert!(c.contains("{\"a\":1}") && c.contains("fn main(){}") && c.ends_with("done"));
}
