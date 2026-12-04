//! Harness `--json` stdout (docs/harness.md events) on the ⏳ card: text, tool calls, folded
//! reasoning chunks and the files-modified count, so a harness profile's card shows real
//! activity instead of a bare `Thinking…`.

use bot::live_progress::{Parser, StreamReader, job_renderer, parse_harness};
use serde_json::{Value, json};

fn lines(events: &[Value]) -> String {
    events
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

fn tool(name: &str, input: Value) -> Value {
    json!({"type": "tool_call", "toolCallId": "t1", "toolName": name, "input": input})
}

#[test]
fn text_and_tools_become_card_lines() {
    let act = parse_harness(&lines(&[
        json!({"type": "start", "agentId": "a", "messageHistoryLength": 0}),
        json!({"type": "text", "text": "Looking at the repo"}),
        tool("read_files", json!({"paths": ["a.rs"]})),
        tool("write_file", json!({"path": "b.rs", "content": "x"})),
        tool("str_replace", json!({"path": "c.rs", "replacements": []})),
        tool("run_terminal_command", json!({"command": "cargo check"})),
        json!({"type": "tool_result", "toolCallId": "t1", "toolName": "write_file", "output": []}),
        json!({"type": "finish", "agentId": "a", "totalCost": 0}),
    ]))
    .expect("activity");
    let body = act.lines.join("\n");
    assert!(body.contains("💬 Looking at the repo"), "{body}");
    assert!(body.contains("🔧 write_file"), "{body}");
    assert!(body.contains("b.rs"), "{body}");
    assert!(body.contains("cargo check"), "{body}");
    assert_eq!(act.tool_count, 4);
    assert_eq!(act.file_count, 2);
}

#[test]
fn tool_lines_name_their_targets() {
    let act = parse_harness(&lines(&[
        tool(
            "read_files",
            json!({"paths": ["a.rs", {"path": "b.rs", "offset": 140, "limit": 120}]}),
        ),
        tool(
            "str_replace",
            json!({"path": "e.rs", "replacements": [{}, {}]}),
        ),
        tool(
            "code_search",
            json!({"pattern": "fn main", "cwd": "src", "flags": "-n"}),
        ),
        tool("glob", json!({"pattern": "**/*.rs", "cwd": "crates"})),
        tool(
            "run_terminal_command",
            json!({"command": "cargo check", "cwd": "bot"}),
        ),
        tool(
            "write_todos",
            json!({"todos": [
                {"task": "plan", "completed": true},
                {"task": "write test", "completed": false},
            ]}),
        ),
        tool(
            "ask_user",
            json!({"questions": [{"question": "Which DB?"}]}),
        ),
        tool("skill", json!({"name": "caveman"})),
        tool(
            "memory",
            json!({"target": "user", "action": "add", "content": "x"}),
        ),
    ]))
    .expect("activity");
    let body = act.lines.join("\n");
    for want in [
        "read_files a.rs, b.rs:140+120",
        "str_replace e.rs (2 edits)",
        "code_search \"fn main\" in src [-n]",
        "glob       **/*.rs in crates",
        "run_terminal_command cargo check (bot)",
        "write_todos 1/2 · write test",
        "ask_user   Which DB?",
        "skill      caveman",
        "memory     user: add",
    ] {
        assert!(body.contains(want), "missing {want:?} in:\n{body}");
    }
    assert_eq!(act.file_count, 1, "str_replace path");
}

#[test]
fn long_tool_line_keeps_200_chars() {
    let path = format!("{}/end.rs", "d".repeat(180));
    let act =
        parse_harness(&lines(&[tool("read_files", json!({"paths": [path]}))])).expect("activity");
    assert_eq!(act.lines[0].chars().count(), 200, "{}", act.lines[0]);
    assert!(act.lines[0].ends_with("/end.rs"));
}

#[test]
fn reasoning_chunks_fold_into_one_line_until_text() {
    let act = parse_harness(&lines(&[
        json!({"type": "reasoning_chunk", "agentId": "a", "chunk": "Need to "}),
        json!({"type": "reasoning_chunk", "agentId": "a", "chunk": "check"}),
        json!({"type": "reasoning_chunk", "agentId": "a", "chunk": " "}),
        json!({"type": "reasoning_chunk", "agentId": "a", "chunk": "main"}),
        json!({"type": "text", "text": "Done"}),
    ]))
    .expect("activity");
    let body = act.lines.join("\n");
    assert!(body.contains("🧠 Need to check main"), "{body}");
    assert_eq!(body.matches("🧠").count(), 1, "{body}");
    assert!(body.contains("💬 Done"), "{body}");
}

#[test]
fn error_event_is_shown() {
    let act = parse_harness(&lines(&[
        json!({"type": "error", "message": "rate limited", "source": "provider"}),
    ]))
    .expect("activity");
    assert!(act.lines.join("\n").contains("⚠️ rate limited"));
}

#[test]
fn nothing_parsed_is_none() {
    assert!(parse_harness("").is_none());
    assert!(parse_harness("not json\n{\"type\":\"start\"}").is_none());
}

#[test]
fn stream_reader_reads_harness_text_and_tools() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("out.stdout");
    std::fs::write(
        &path,
        format!(
            "{}\n{}\n",
            json!({"type": "text", "text": "hello"}),
            tool("write_file", json!({"path": "b.rs"}))
        ),
    )
    .expect("write");
    let mut reader = StreamReader::new(Parser::Harness, path);
    let events = reader.read();
    assert_eq!(
        events,
        vec![(vec!["hello".to_owned()], false), (Vec::new(), true)]
    );
}

/// A retried / handed-off run writes `.job_<id>.<tag>.stdout` after the main run's
/// `.job_<id>.stdout` is gone (job fd8180e6, 2026-11-03): the card follows the newest one.
#[test]
fn job_card_follows_the_retry_stdout() {
    let dir = tempfile::tempdir().expect("tempdir");
    let main = dir.path().join(".job_j1.stdout");
    std::fs::write(
        dir.path().join(".job_j1.retry.stdout"),
        lines(&[
            json!({"type": "text", "text": "retry text"}),
            json!({"type": "usage", "input": 300, "output": 120}),
        ]) + "\n",
    )
    .expect("retry");
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(
        dir.path().join(".job_j10.retry.stdout"),
        lines(&[json!({"type": "text", "text": "other job"})]) + "\n",
    )
    .expect("other job");
    let mut render = job_renderer(head(), Some(Parser::Harness), Some(main), Vec::new, None);
    let card = render(1.0, "");
    let body = card.description.clone().unwrap_or_default();
    assert!(body.contains("retry text"), "{body}");
    assert!(!body.contains("other job"), "{body}");
    assert!(job(&card).contains("⬆️🔥"), "{:?}", card.fields);
}

#[test]
fn stream_reader_restarts_on_the_retry_stdout() {
    let dir = tempfile::tempdir().expect("tempdir");
    let main = dir.path().join(".job_j1.stdout");
    let long = "x".repeat(500);
    std::fs::write(
        &main,
        lines(&[json!({"type": "text", "text": long})]) + "\n",
    )
    .expect("main");
    let mut reader = StreamReader::new(Parser::Harness, main.clone());
    assert_eq!(reader.read(), vec![(vec![long], false)]);
    std::fs::remove_file(&main).expect("main run cleaned up");
    std::fs::write(
        dir.path().join(".job_j1.retry.stdout"),
        lines(&[json!({"type": "text", "text": "again"})]) + "\n",
    )
    .expect("retry");
    assert_eq!(reader.read(), vec![(vec!["again".to_owned()], false)]);
}

#[test]
fn usage_events_keep_the_last_snapshot() {
    let act = parse_harness(&lines(&[
        json!({"type": "usage", "agentId": "a", "input": 100, "output": 50, "cacheHit": 80}),
        json!({"type": "usage", "agentId": "a", "input": 300, "output": 120, "cacheHit": 200}),
    ]))
    .expect("a usage event alone makes an activity");
    let usage = act.usage.expect("last snapshot wins");
    assert_eq!(usage.input, 100, "300 prompt - 200 cache hit");
    assert_eq!(usage.output, 120);
    assert_eq!(usage.cache_read, 200);
    assert_eq!(usage.cost_usd, None, "the parser never prices");
    assert!(act.lines.is_empty());
}

#[test]
fn a_usage_event_splits_cache_writes_out_of_input() {
    let act = parse_harness(&lines(&[
        json!({"type": "usage", "agentId": "a", "input": 1000,
        "output": 9, "cacheHit": 800, "cacheWrite": 150}),
    ]))
    .expect("activity");
    let usage = act.usage.expect("usage");
    assert_eq!(
        (usage.input, usage.cache_read, usage.cache_write),
        (50, 800, 150)
    );
}

#[test]
fn no_usage_event_leaves_activity_usage_none() {
    let act = parse_harness(&lines(&[json!({"type": "text", "text": "hi"})])).expect("activity");
    assert!(act.usage.is_none());
}

/// The ⏳ card's job field value (owner 2026-11-03: one field, laid out like the summary card).
fn job(card: &twilight_model::channel::message::Embed) -> String {
    card.fields
        .last()
        .map(|f| f.value.clone())
        .unwrap_or_default()
}

fn head() -> bot::jobs::summary::Summary {
    bot::jobs::summary::Summary {
        job_id: "j1".into(),
        ..Default::default()
    }
}

#[test]
fn the_token_lines_precede_the_status_lines() {
    use bot::live_progress::{Activity, CardUsage, progress_embed};
    let activity = Activity {
        usage: Some(CardUsage {
            input: 1_200,
            output: 3_400,
            cache_read: 778_800,
            cache_write: 0,
            cost_usd: Some(0.0004),
            thread_usd: Some(0.0004),
        }),
        ..Activity::default()
    };
    let embed = progress_embed(&head(), Some(&activity), Some(""), &["Running 5s"]);
    assert_eq!(embed.fields.len(), 1, "{:?}", embed.fields);
    assert_eq!(
        job(&embed),
        "⏱️ 0s\n\n⬆️🔥 `1.2k` · ⬆️💾 —\n⬇️🔥 `3.4k` · ⬇️💾 `778.8k`\n\n💵 $0.0004 · Σ $0.0004\n\nRunning 5s"
    );
}

/// Owner 2026-11-21 (item 7): a turn whose provider sends no cache-write counter says so
/// (`⬆️💾 —`) instead of dropping the part, so an absent counter never reads as a broken card;
/// the cache read part and an unpriced cost keep dropping as before.
#[test]
fn the_token_lines_say_when_no_cache_write_counter_arrived() {
    use bot::live_progress::{Activity, CardUsage, progress_embed};
    let activity = Activity {
        usage: Some(CardUsage {
            input: 900,
            output: 20,
            ..CardUsage::default()
        }),
        ..Activity::default()
    };
    let embed = progress_embed(&head(), Some(&activity), Some(""), &[]);
    assert_eq!(job(&embed), "⏱️ 0s\n\n⬆️🔥 `900` · ⬆️💾 —\n⬇️🔥 `\u{a0}20`");
}

#[test]
fn the_renderer_prices_the_live_usage() {
    use bot::live_progress::{CardCost, CardMeter, Parser, job_renderer};
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("out.stdout");
    std::fs::write(
        &path,
        format!(
            "{}\n",
            json!({"type": "usage", "agentId": "a", "input": 300, "output": 120, "cacheHit": 200})
        ),
    )
    .expect("write");
    let cost: std::sync::Arc<CardCost> = std::sync::Arc::new(|u| {
        assert_eq!((u.input, u.output, u.cache_read), (100, 120, 200));
        Some(0.0004)
    });
    let cost = CardMeter {
        cost,
        thread_before: 0.0,
        usage: std::sync::Arc::new(|| None),
    };
    let mut render = job_renderer(
        head(),
        Some(Parser::Harness),
        Some(path),
        Vec::new,
        Some(cost),
    );
    let value = job(&render(0.0, ""));
    assert!(value.contains("💵 $0.0004"), "{value}");
}

/// The renderer adds the running turn to the thread total, reads the account's 5h/7d each tick
/// and shows the elapsed seconds it is handed.
#[test]
fn the_renderer_adds_the_running_turn_to_the_thread_total() {
    use bot::live_progress::{CardMeter, Parser, job_renderer};
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("out.stdout");
    std::fs::write(
        &path,
        format!(
            "{}\n",
            json!({"type": "usage", "agentId": "a", "input": 300, "output": 120, "cacheHit": 200})
        ),
    )
    .expect("write");
    let meter = CardMeter {
        cost: std::sync::Arc::new(|_| Some(0.5)),
        thread_before: 2.0,
        usage: std::sync::Arc::new(|| {
            Some(bot::claude::usage::Limits {
                five_hour: Some(1),
                seven_day: Some(2),
                month: None,
                scoped: None,
                resets: Default::default(),
            })
        }),
    };
    let mut render = job_renderer(
        head(),
        Some(Parser::Harness),
        Some(path),
        Vec::new,
        Some(meter),
    );
    let value = job(&render(65.4, ""));
    assert!(value.starts_with("⏱️ 1m5s\n"), "{value}");
    assert!(
        value.contains("💵 $0.5000 · Σ $2.50"),
        "2.0 before + 0.5 running: {value}"
    );
    assert!(value.contains("⏳ 5h ▰▱▱▱▱▱▱▱▱▱ 1%"), "{value}");
    assert!(value.contains("📅 7d ▰▱▱▱▱▱▱▱▱▱ 2%"), "{value}");
}

fn blocked(extra: Value) -> String {
    let mut event = json!({"type": "policy_violation", "role": "coder", "tool": "write_file",
        "paths": ["a.rs", "b.rs"], "classes": ["source", "test"], "layer": 2, "strike": 2,
        "restored": false, "quarantined": false, "soft": true});
    event
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    parse_harness(&lines(&[event]))
        .expect("activity")
        .lines
        .join("\n")
}

#[test]
fn policy_violation_renders_one_warning_line_with_and_without_of() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    assert_eq!(
        blocked(json!({"of": 5})),
        "⚠️ blocked 'write_file' a.rs, b.rs (source, test) · strike 2/5"
    );
    assert_eq!(
        blocked(json!({})),
        "⚠️ blocked 'write_file' a.rs, b.rs (source, test) · strike 2"
    );
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    assert_eq!(
        blocked(json!({"of": 5})),
        "⚠️ ถูกบล็อก 'write_file' a.rs, b.rs (source, test) · strike 2/5"
    );
    assert_eq!(
        blocked(json!({})),
        "⚠️ ถูกบล็อก 'write_file' a.rs, b.rs (source, test) · strike 2"
    );
}
