//! `claude::handoff_usage` (docs/claude.md#handoff-usage): the handoff usage cases, plus the root scan and the prompt-drift guard.

use bot::claude::handoff_usage::{
    HANDOFF_START, bucket, cost, default_roots, find_handoffs, parse_lines, scan, summarize,
};
use bot::claude::rollover::HANDOFF_PROMPT_TEMPLATE;
use serde_json::{Value, json};

fn lines(entries: &[Value]) -> String {
    let mut text: Vec<String> = entries.iter().map(Value::to_string).collect();
    text.extend(["".into(), "{broken".into()]);
    text.join("\r\n")
}

fn assistant(ts: &str, usage: Value) -> Value {
    json!({"type": "assistant", "timestamp": ts, "message": {"usage": usage}})
}

fn session() -> String {
    lines(&[
        assistant(
            "2026-10-08T03:00:00Z",
            json!({"cache_read_input_tokens": 60000}),
        ),
        json!({"type": "user", "timestamp": "2026-10-08T03:10:00Z",
               "message": {"content": [{"type": "text", "text": format!("{HANDOFF_START} more")}]}}),
        json!({"type": "attachment", "timestamp": "2026-10-08T03:10:00Z"}),
        json!({"type": "system", "subtype": "compact_boundary", "timestamp": "2026-10-08T03:10:01Z"}),
        assistant(
            "2026-10-08T03:10:05Z",
            json!({"input_tokens": 2, "cache_read_input_tokens": 0,
                   "cache_creation_input_tokens": 60000, "output_tokens": 1000,
                   "cache_creation": {"ephemeral_1h_input_tokens": 60000, "ephemeral_5m_input_tokens": 0}}),
        ),
        json!({"type": "user", "timestamp": "2026-10-08T03:11:00Z",
               "message": {"content": format!("quote: {HANDOFF_START}")}}),
    ])
}

#[test]
fn find_handoffs_idle_warm_cold_and_cost() {
    let rows = find_handoffs(&parse_lines(&session()));
    // A quoted prompt mid-message is not a handoff.
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.idle_s, Some(600.0));
    assert_eq!(bucket(row.idle_s), "5-45m");
    assert!(!row.warm && row.compacted);
    assert_eq!(row.write_1h, 60000);
    assert_eq!(row.cost, 2.0 + 2.0 * 60000.0 + 5.0 * 1000.0);
}

#[test]
fn cost_without_split_assumes_5m_and_warm_read() {
    let usage = json!({"cache_read_input_tokens": 60000, "cache_creation_input_tokens": 100, "output_tokens": 10});
    assert_eq!(cost(&usage), 6000.0 + 125.0 + 50.0);
}

#[test]
fn bucket_edges() {
    assert_eq!(bucket(None), "?");
    assert_eq!(bucket(Some(299.0)), "<5m");
    assert_eq!(bucket(Some(300.0)), "5-45m");
    assert_eq!(bucket(Some(2700.0)), ">45m");
}

#[test]
fn the_marker_is_the_rollover_prompt_opening() {
    assert!(HANDOFF_PROMPT_TEMPLATE.starts_with(HANDOFF_START));
}

#[test]
fn scan_reads_every_claude_profile_and_filters_since() {
    let home = tempfile::tempdir().unwrap();
    for dir in [".claude", ".claude-2"] {
        let project = home.path().join(dir).join("projects").join("C--repo");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("s.jsonl"), session()).unwrap();
    }
    // Not a profile: `.claude-x`, nor a file one level too deep.
    std::fs::create_dir_all(home.path().join(".claude-x").join("projects").join("p")).unwrap();
    std::fs::write(
        home.path()
            .join(".claude-x")
            .join("projects")
            .join("p")
            .join("s.jsonl"),
        session(),
    )
    .unwrap();

    let roots = default_roots(home.path());
    assert_eq!(roots.len(), 2, "{roots:?}");
    assert_eq!(scan(&roots, None).len(), 2);
    assert_eq!(scan(&roots, Some("2026-10-08")).len(), 2);
    assert!(scan(&roots, Some("2026-10-09")).is_empty());

    let lines = summarize(&scan(&roots, None));
    assert_eq!(
        lines[0],
        "handoffs: 2  warm: 0  cold: 2  compacted: 2  write_5m: 0  write_1h: 120000  cost(input-eq): 250,004"
    );
    assert!(lines[1].starts_with("idle 5-45m: n=2"), "{lines:?}");
}
