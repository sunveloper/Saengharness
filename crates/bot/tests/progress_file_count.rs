//! Progress file count: the "N files modified" counter counts files
//! a write tool touched, never files only read or searched. Cases for backends this repo does not run are skipped.

use bot::live_progress::{parse_agy, parse_claude};
use serde_json::{Value, json};

fn lines(events: &[Value]) -> String {
    events
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

fn claude_tool(name: &str, input: Value) -> Value {
    json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": name, "input": input}]}})
}

#[test]
fn claude_counts_edit_and_write_not_read_or_grep() {
    let act = parse_claude(&lines(&[
        claude_tool("Read", json!({"file_path": "a.py"})),
        claude_tool("Grep", json!({"pattern": "x", "path": "src"})),
        claude_tool(
            "Edit",
            json!({"file_path": "b.py", "old_string": "1", "new_string": "2"}),
        ),
        claude_tool("Write", json!({"file_path": "c.py", "content": ""})),
        claude_tool(
            "Edit",
            json!({"file_path": "b.py", "old_string": "2", "new_string": "3"}),
        ),
    ]))
    .unwrap();
    assert_eq!(act.tool_count, 5);
    assert_eq!(act.file_count, 2);
}

#[test]
fn agy_counts_write_to_file_not_view_file() {
    let tool = |name: &str, params: Value| {
        json!({"event": "step_update", "step_update": {
            "state": "ACTIVE", "step_type": "tool", "tool_name": name,
            "tool_info": {"name": name, "parameters": params},
        }})
    };
    let act = parse_agy(&lines(&[
        tool("view_file", json!({"Path": "a.py"})),
        tool("grep_search", json!({"Path": "src", "Pattern": "x"})),
        tool(
            "write_to_file",
            json!({"TargetFile": "b.py", "CodeContent": ""}),
        ),
        tool("replace_file_content", json!({"TargetFile": "c.py"})),
    ]))
    .unwrap();
    assert_eq!(act.tool_count, 4);
    assert_eq!(act.file_count, 2);
}

#[test]
fn unparseable_tail_is_none() {
    assert!(parse_claude("not json\n{}\n").is_none());
    assert!(parse_agy("").is_none());
}
