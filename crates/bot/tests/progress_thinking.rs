//! Progress thinking: a thinking-only stretch ends the card with
//! a `🧠 Thinking ~N tokens` line; folded stream lines keep their newest tail. Cases for backends this repo does not run are skipped.

use bot::live_progress::{TEXT_WIDTH, parse_agy, parse_claude};
use serde_json::{Value, json};

fn lines(events: &[Value]) -> String {
    events
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

fn thinking(n: u64) -> Value {
    json!({"type": "system", "subtype": "thinking_tokens", "estimated_tokens": n, "estimated_tokens_delta": 50})
}

fn tool() -> Value {
    json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Read", "input": {"file_path": "a.py"}}]}})
}

fn text() -> Value {
    json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "done"}]}})
}

#[test]
fn thinking_after_a_tool_shows_the_latest_token_estimate() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let act = parse_claude(&lines(&[tool(), thinking(34900), thinking(34950)])).unwrap();
    assert_eq!(act.lines.last().unwrap(), "🧠 Thinking ~34,950 tokens");
    assert!(act.lines[0].starts_with("🔧 Read"), "{:?}", act.lines);
}

#[test]
fn thinking_before_any_output_replaces_the_waiting_line() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let init = json!({"type": "system", "subtype": "init", "model": "opus"});
    let act = parse_claude(&lines(&[init, thinking(1200)])).unwrap();
    assert_eq!(act.lines.last().unwrap(), "🧠 Thinking ~1,200 tokens");
    assert!(!act.lines.iter().any(|l| l == "⏳ Waiting for CLI…"));
    assert_eq!(act.lines[0], "⚙️ Session ready — opus");
}

#[test]
fn startup_without_thinking_shows_the_waiting_line() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let hook = json!({"type": "system", "subtype": "hook_started", "hook_name": "SessionStart"});
    let act = parse_claude(&lines(&[hook])).unwrap();
    assert_eq!(
        act.lines,
        ["🪝 hook SessionStart running…", "⏳ Waiting for CLI…"]
    );
    assert_eq!((act.tool_count, act.file_count), (0, 0));
}

#[test]
fn thinking_line_goes_once_the_model_answers() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let act = parse_claude(&lines(&[tool(), thinking(500), text()])).unwrap();
    assert!(
        !act.lines.iter().any(|l| l.starts_with('🧠')),
        "{:?}",
        act.lines
    );
}

#[test]
fn agy_long_response_line_shows_its_newest_text() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let delta = |t: &str| json!({"event": "step_update", "step_update": {"step_type": "agent_response", "text_delta": t}});
    let head = "start ".repeat(TEXT_WIDTH);
    let act = parse_agy(&lines(&[delta(&head), delta("NEWEST")])).unwrap();
    let line = act.lines.last().unwrap();
    assert!(line.starts_with("💬 …"), "{line}");
    assert!(line.ends_with("NEWEST"), "{line}");
    assert!(line.chars().count() <= TEXT_WIDTH);
}

#[test]
fn agy_deltas_keep_the_space_at_a_chunk_edge() {
    let delta = |text: &str| json!({"event": "step_update", "step_update": {"step_type": "agent_response", "text_delta": text}});
    let act = parse_agy(&lines(&[
        delta("Need to "),
        delta("check"),
        delta(" "),
        delta("main"),
    ]))
    .expect("activity");
    assert_eq!(act.lines, ["💬 Need to check main"]);
}
