//! Progress watchdog (`bot::watch`). Fake clock, synthetic events from the three
//! stream shapes: claude stream-json, agy, harness JSON lines.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use bot::repetition::{Finding, LoopKind, TOOL_REPEAT};
use bot::runner::{RunHooks, Verdict};
use bot::watch::{
    Condition, FileFollower, Limits, LoopInfo, Snapshots, Trip, Watch, WatchHooks, dur,
    trip_notice, trip_reason, warning_line,
};
use common::config::{self, Settings};
use serde_json::{Value, json};

const LINE: &str = "I will now re-check the configuration file to be sure it is right.";

fn lim() -> Limits {
    Limits {
        silent_s: 1800.0,
        tool_s: 3600.0,
        repeat_answer_s: 300.0,
        repeat_think_s: 600.0,
        max_total_s: 43200.0,
        long_total_s: 1_209_600.0,
        repeat: true,
    }
}

/// The shipped defaults (owner 2026-10-29: 24 h total, 60 m silent, 120 m tool, long 336 h).
fn shipped() -> Limits {
    Limits {
        silent_s: 3600.0,
        tool_s: 7200.0,
        max_total_s: 86400.0,
        ..lim()
    }
}

#[test]
fn browser_and_goal_turns_get_the_long_total_cap() {
    use bot::dispatch::TurnKind;
    // The job's kind (ROADMAP §5.2), never the prompt text: an owner message quoting the goal
    // prompt or naming `!browser` stays on the normal caps.
    assert!(TurnKind::Browser.long() && TurnKind::GoalLoop.long());
    for kind in [TurnKind::Owner, TurnKind::Bot, TurnKind::FeedbackAsk] {
        assert!(!kind.long(), "{kind:?}");
    }
    let long = shipped().long();
    assert_eq!(long.max_total_s, 336.0 * 3600.0);
    assert_eq!((long.silent_s, long.tool_s), (3600.0, 7200.0));
    // A long turn runs past the normal 24 h cap, then trips at its own.
    let mut w = Watch::new(long, 0.0);
    let day = 86400.0;
    for t in (0..14 * 24).map(|h| f64::from(h) * 3600.0) {
        w.heartbeat(t);
        assert!(w.check(t).is_none(), "tripped at {t}");
    }
    let trip = w.check(14.0 * day).expect("cap");
    assert_eq!(trip.condition, Condition::MaxTotal);
}

#[test]
fn a_heartbeat_resets_the_silent_clock() {
    let mut w = watch();
    w.heartbeat(1700.0);
    assert!(w.check(3000.0).is_none());
    let trip = w.check(3500.0).expect("silent");
    assert_eq!(trip.condition, Condition::Silent);
}

#[test]
fn a_growing_sub_agent_events_file_is_progress() {
    let dir = tempfile::tempdir().unwrap();
    let events = dir.path().join("w1");
    std::fs::create_dir_all(&events).unwrap();
    let file = events.join("events.jsonl");
    std::fs::write(&file, "{\"type\":\"text\",\"text\":\"a\"}\n").unwrap();
    let board = Arc::new(Snapshots::default());
    let mut hooks = WatchHooks::new(lim(), "Anvil", Some("hb"), board.clone(), 0.0)
        .with_heartbeat_dir(dir.path().to_path_buf());
    assert!(matches!(hooks.poll("", 1.0), Verdict::Continue));
    // No growth: the parent is silent from the start.
    assert!(matches!(hooks.poll("", 1000.0), Verdict::Continue));
    assert_eq!(board.get("hb").unwrap().last_progress, 0.0);
    std::fs::write(
        &file,
        "{\"type\":\"text\",\"text\":\"a\"}\n{\"type\":\"text\",\"text\":\"b\"}\n",
    )
    .unwrap();
    assert!(matches!(hooks.poll("", 1700.0), Verdict::Continue));
    assert_eq!(board.get("hb").unwrap().last_progress, 1700.0);
    // 1800 s after the heartbeat, not after the start.
    assert!(matches!(hooks.poll("", 3000.0), Verdict::Continue));
    assert!(matches!(hooks.poll("", 3600.0), Verdict::Kill(_)));
}

fn watch() -> Watch {
    Watch::new(lim(), 0.0)
}

fn j(v: Value) -> String {
    format!("{v}\n")
}

// claude stream-json
fn c_text(text: &str) -> String {
    j(json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}}))
}
fn c_tool(uid: &str, name: &str, inp: Value) -> String {
    let block = json!({"type": "tool_use", "id": uid, "name": name, "input": inp});
    j(json!({"type": "assistant", "uuid": uid, "message": {"id": uid, "content": [block]}}))
}
fn c_bash(uid: &str) -> String {
    c_tool(uid, "Bash", json!({"command": "ls"}))
}
fn c_result(uid: &str) -> String {
    let block = json!({"type": "tool_result", "tool_use_id": uid, "content": "ok"});
    j(json!({"type": "user", "message": {"content": [block]}}))
}
fn c_think(tokens: i64) -> String {
    j(json!({"type": "system", "subtype": "thinking_tokens", "estimated_tokens": tokens}))
}

// harness JSON lines
fn s_think(chunk: &str) -> String {
    j(json!({"type": "reasoning_chunk", "chunk": chunk}))
}
fn s_text(text: &str) -> String {
    j(json!({"type": "text", "text": text}))
}
fn s_tool(uid: &str, name: &str, inp: Value) -> String {
    j(json!({"type": "tool_call", "toolCallId": uid, "toolName": name, "input": inp}))
}
fn s_read(uid: &str) -> String {
    s_tool(uid, "read_files", json!({"paths": ["a.py"]}))
}
fn s_result(uid: &str) -> String {
    j(json!({"type": "tool_result", "toolCallId": uid, "output": "ok"}))
}

// agy
fn a_tool(index: i64, name: &str, state: &str) -> String {
    let step = json!({"step_index": index, "state": state, "step_type": "tool", "tool_name": name,
        "tool_info": {"name": name, "parameters": {"CommandLine": "ls"}}});
    j(json!({"event": "step_update", "step_update": step}))
}
fn a_text(index: i64, delta: &str) -> String {
    let step = json!({"step_index": index, "state": "ACTIVE", "step_type": "agent_response",
        "text_delta": delta});
    j(json!({"event": "step_update", "step_update": step}))
}

fn lines(line: &str, n: usize) -> String {
    format!("{line}\n").repeat(n)
}

fn looping(w: &mut Watch, now: f64) -> Option<LoopInfo> {
    w.check(now);
    w.snapshot(now).loop_info
}

fn cond(trip: Option<Trip>) -> Option<Condition> {
    trip.map(|t| t.condition)
}

// ── silent / tool ──────────────────────────────────────────────────

#[test]
fn silent_trips_at_its_own_limit() {
    let mut w = watch();
    assert_eq!(w.check(1799.0), None);
    let trip = w.check(1800.0).expect("trip");
    assert_eq!(
        (trip.condition, trip.held_s, trip.limit_s),
        (Condition::Silent, 1800.0, 1800.0)
    );
}

#[test]
fn answer_text_resets_the_clock() {
    let mut w = watch();
    w.feed(&c_text("working on it"), 1000.0);
    assert_eq!(w.check(2799.0), None);
    assert_eq!(cond(w.check(2800.0)), Some(Condition::Silent));
}

#[test]
fn whitespace_answer_text_is_not_progress() {
    let mut w = watch();
    w.feed(&c_text("   "), 1000.0);
    assert!(!w.snapshot(1000.0).progressed);
    assert_eq!(cond(w.check(1800.0)), Some(Condition::Silent));
}

#[test]
fn a_pending_tool_gets_the_tool_limit() {
    let mut w = watch();
    w.feed(&c_bash("t1"), 100.0);
    assert_eq!(w.check(100.0 + 1800.0), None);
    let trip = w.check(100.0 + 3600.0).expect("trip");
    assert_eq!(trip.condition, Condition::Tool);
    assert_eq!(trip.tool.as_deref(), Some("Bash"));
    assert_eq!(trip.limit_s, 3600.0);
}

#[test]
fn a_tool_result_is_progress_and_ends_the_wait() {
    let mut w = watch();
    w.feed(&c_bash("t1"), 100.0);
    w.feed(&c_result("t1"), 2000.0);
    assert_eq!(w.check(2000.0 + 1799.0), None);
    assert_eq!(cond(w.check(2000.0 + 1800.0)), Some(Condition::Silent));
}

#[test]
fn rising_thinking_tokens_are_progress_a_flat_count_is_not() {
    let mut w = watch();
    w.feed(&c_think(100), 10.0);
    w.feed(&c_think(200), 1000.0);
    w.feed(&c_think(200), 1500.0); // heartbeat, nothing new
    assert_eq!(w.check(2799.0), None);
    assert_eq!(cond(w.check(2800.0)), Some(Condition::Silent));
    w.feed(&c_text("ok"), 2900.0);
    w.feed(&c_think(50), 3000.0); // a new block counts from 0 again
    assert_eq!(w.snapshot(3000.0).last_progress, 3000.0);
}

#[test]
fn a_positive_thinking_delta_is_progress() {
    let mut w = watch();
    w.feed(&c_think(200), 10.0);
    let beat = json!({"type": "system", "subtype": "thinking_tokens",
        "estimated_tokens": 200, "estimated_tokens_delta": 50});
    w.feed(&j(beat), 500.0);
    assert_eq!(w.snapshot(500.0).last_progress, 500.0);
}

#[test]
fn claude_init_is_not_progress() {
    let mut w = watch();
    w.feed(
        &j(json!({"type": "system", "subtype": "init", "session_id": "s"})),
        900.0,
    );
    assert!(!w.snapshot(900.0).progressed);
    assert_eq!(cond(w.check(1800.0)), Some(Condition::Silent));
}

#[test]
fn harness_events() {
    let mut w = watch();
    w.feed(&s_think("hmm "), 500.0);
    assert_eq!(w.snapshot(500.0).last_progress, 500.0);
    w.feed(&s_read("c1"), 600.0);
    assert_eq!(w.snapshot(600.0).condition, Condition::Tool);
    w.feed(&s_result("c1"), 700.0);
    let snap = w.snapshot(700.0);
    assert_eq!(
        (snap.condition, snap.last_progress),
        (Condition::Silent, 700.0)
    );
}

#[test]
fn harness_retry_noise_is_not_progress() {
    let mut w = watch();
    let noise =
        j(json!({"type": "start"})) + &j(json!({"type": "error", "message": "429, retrying"}));
    w.feed(&noise, 1000.0);
    assert_eq!(cond(w.check(1800.0)), Some(Condition::Silent));
}

#[test]
fn agy_tool_steps() {
    let mut w = watch();
    let parallel = a_tool(3, "run_command", "ACTIVE") + &a_tool(4, "view_file", "ACTIVE");
    w.feed(&parallel, 100.0);
    w.feed(&a_tool(3, "run_command", "DONE"), 200.0);
    let snap = w.snapshot(200.0);
    assert_eq!(snap.condition, Condition::Tool);
    assert_eq!(snap.tool.as_deref(), Some("view_file"));
    w.feed(&a_tool(4, "view_file", "ACTIVE"), 2000.0); // same step again: no new progress
    assert_eq!(cond(w.check(200.0 + 3600.0)), Some(Condition::Tool));
}

#[test]
fn agy_reply_ends_the_tool_wait() {
    let mut w = watch();
    w.feed(&a_tool(3, "run_command", "ACTIVE"), 100.0);
    w.feed(&a_text(4, "done"), 200.0);
    assert_eq!(w.snapshot(200.0).condition, Condition::Silent);
    assert_eq!(cond(w.check(200.0 + 1800.0)), Some(Condition::Silent));
}

#[test]
fn agy_init_is_not_progress() {
    let mut w = watch();
    w.feed(&j(json!({"event": "init", "conversation_id": "c1"})), 900.0);
    assert!(!w.snapshot(900.0).progressed);
}

// ── loops ──────────────────────────────────────────────────────────

#[test]
fn answer_loop_trips_after_its_limit_while_still_growing() {
    let mut w = watch();
    w.feed(&s_text(&lines(LINE, 12)), 0.0);
    let found = looping(&mut w, 10.0).expect("a loop");
    assert_eq!(found.condition, Condition::RepeatAnswer);
    assert_eq!(found.kind, LoopKind::Line);
    assert!(found.sample.contains(LINE));
    w.feed(&s_text(&lines(LINE, 5)), 100.0);
    assert_eq!(w.check(309.0), None);
    let trip = w.check(310.0).expect("trip");
    assert_eq!(trip.condition, Condition::RepeatAnswer);
    assert_eq!(trip.finding.expect("finding").kind, LoopKind::Line);
    assert_eq!(trip.held_s, 300.0);
}

#[test]
fn a_loop_that_stopped_growing_is_left_to_the_silent_limit() {
    let mut w = watch();
    w.feed(&s_text(&lines(LINE, 12)), 0.0);
    looping(&mut w, 1.0);
    assert_eq!(w.check(400.0), None);
    assert_eq!(cond(w.check(1800.0)), Some(Condition::Silent));
}

#[test]
fn streamed_text_deltas_are_joined_before_detection() {
    let text = "The answer depends on the config; checking it again now. ".repeat(10);
    let chars: Vec<char> = text.chars().collect();
    let feed: String = chars
        .chunks(7)
        .map(|c| s_text(&c.iter().collect::<String>()))
        .collect();
    let mut w = watch();
    w.feed(&feed, 0.0);
    let found = looping(&mut w, 1.0).expect("a loop");
    assert!(found.sample.contains("checking it again"));
}

#[test]
fn think_loop_has_its_own_slower_limit() {
    let mut w = watch();
    w.feed(&s_text("Plan: read the config and answer.\n"), 0.0);
    w.feed(&s_think(&lines(LINE, 12)), 0.0);
    let found = looping(&mut w, 1.0).expect("a loop");
    assert_eq!(found.condition, Condition::RepeatThink);
    w.feed(&s_think(&lines(LINE, 5)), 100.0);
    assert_eq!(w.check(400.0), None);
    assert_eq!(cond(w.check(601.0)), Some(Condition::RepeatThink));
}

#[test]
fn the_same_claude_tool_call_in_a_row_trips_despite_changing_ids() {
    let mut w = watch();
    for i in 0..7 {
        let uid = format!("id{i}");
        let pair = c_tool(&uid, "Read", json!({"path": "a.py"})) + &c_result(&uid);
        w.feed(&pair, f64::from(i));
    }
    let found = looping(&mut w, 10.0).expect("a loop");
    assert_eq!(found.kind, LoopKind::Tool);
    assert!(found.sample.contains("Read"));
    // The loop continues within seconds (a 94 s gap would break the run).
    w.feed(&c_tool("id9", "Read", json!({"path": "a.py"})), 10.0);
    assert_eq!(cond(w.check(310.0)), Some(Condition::RepeatAnswer));
}

// Owner 2026-11-22 (P11): the documented blocking `task_output` wait — the same call
// re-issued every ~10 min — must not accumulate into a tool loop.
#[test]
fn blocking_task_output_waits_spaced_minutes_apart_do_not_trip() {
    let mut w = watch();
    for t in 0..TOOL_REPEAT {
        let now = t as f64 * 600.0;
        let uid = format!("t{t}");
        w.feed(
            &(c_tool(&uid, "task_output", json!({"task_id": "bg-1"})) + &c_result(&uid)),
            now,
        );
    }
    assert_eq!(looping(&mut w, 5.0 * 600.0), None);
}

#[test]
fn a_harness_tool_loop_is_caught() {
    let mut w = watch();
    for i in 0..7 {
        let uid = format!("c{i}");
        w.feed(&(s_read(&uid) + &s_result(&uid)), f64::from(i));
    }
    let found = looping(&mut w, 10.0).expect("a loop");
    assert_eq!(found.kind, LoopKind::Tool);
    assert!(found.sample.contains("read_files"));
}

#[test]
fn varied_tool_calls_pass() {
    let mut w = watch();
    for i in 0..20 {
        let uid = format!("id{i}");
        let pair = c_tool(&uid, "Read", json!({"path": format!("f{i}.py")})) + &c_result(&uid);
        w.feed(&pair, f64::from(i));
    }
    assert_eq!(looping(&mut w, 30.0), None);
}

#[test]
fn a_tool_call_ends_a_text_loop() {
    let mut w = watch();
    w.feed(&s_text(&lines(LINE, 12)), 0.0);
    assert!(looping(&mut w, 1.0).is_some());
    w.feed(&s_tool("c1", "edit_file", json!({"path": "x.py"})), 100.0);
    assert_eq!(looping(&mut w, 101.0), None);
    assert_eq!(w.check(400.0), None);
}

#[test]
fn loop_trips_can_be_switched_off() {
    let off = Limits {
        repeat: false,
        ..lim()
    };
    let mut w = Watch::new(off, 0.0);
    w.feed(&s_text(&lines(LINE, 12)), 0.0);
    w.check(1.0);
    w.feed(&s_text(&lines(LINE, 5)), 100.0);
    assert_eq!(w.check(400.0), None);
    assert_eq!(cond(w.check(1900.0)), Some(Condition::Silent));
}

// ── total cap ──────────────────────────────────────────────────────

#[test]
fn total_cap_ends_even_a_busy_run() {
    let mut w = watch();
    for t in (0..43200).step_by(1000) {
        w.feed(&c_text(&format!("step {t}")), f64::from(t));
        assert_eq!(w.check(f64::from(t)), None);
    }
    let trip = w.check(43200.0).expect("trip");
    assert_eq!(
        (trip.condition, trip.limit_s),
        (Condition::MaxTotal, 43200.0)
    );
}

#[test]
fn a_running_background_task_holds_silent_and_tool_trips_not_the_total_cap() {
    let bg = |n: usize| {
        let tasks: Vec<Value> = (0..n)
            .map(|i| json!({"task_id": format!("b{i}")}))
            .collect();
        j(json!({"type": "system", "subtype": "background_tasks_changed", "tasks": tasks}))
    };
    let mut w = watch();
    w.feed(&bg(1), 100.0);
    w.feed(&c_bash("t1"), 100.0);
    assert_eq!(
        w.check(100.0 + 3600.0 * 5.0),
        None,
        "a sub agent may run quietly for hours"
    );
    assert_eq!(cond(w.check(43200.0)), Some(Condition::MaxTotal));
    let mut w = watch();
    w.feed(&bg(1), 100.0);
    w.feed(&bg(0), 1000.0);
    assert_eq!(
        w.check(1000.0 + 1799.0),
        None,
        "the task ending is progress"
    );
    assert_eq!(cond(w.check(1000.0 + 1800.0)), Some(Condition::Silent));
}

#[test]
fn total_cap_zero_means_none() {
    let no_cap = Limits {
        max_total_s: 0.0,
        ..lim()
    };
    let mut w = Watch::new(no_cap, 0.0);
    for t in (0..50000).step_by(1000) {
        w.feed(&c_text(&format!("step {t}")), f64::from(t));
    }
    assert_eq!(w.check(50000.0), None);
}

// ── stream framing ─────────────────────────────────────────────────

#[test]
fn a_json_line_waits_for_its_newline() {
    let mut w = watch();
    let line = c_bash("t1");
    w.feed(&line[..20], 100.0);
    assert!(!w.snapshot(100.0).progressed);
    w.feed(&line[20..], 200.0);
    let snap = w.snapshot(200.0);
    assert_eq!(
        (snap.last_progress, snap.condition),
        (200.0, Condition::Tool)
    );
}

#[test]
fn plain_text_counts_without_a_newline() {
    let mut w = watch();
    w.feed("hello", 50.0);
    assert_eq!(w.snapshot(50.0).last_progress, 50.0);
}

#[test]
fn crlf_lines_parse() {
    let mut w = watch();
    w.feed(&c_bash("t1").replace('\n', "\r\n"), 50.0);
    assert_eq!(w.snapshot(50.0).condition, Condition::Tool);
}

#[test]
fn file_follower_returns_only_new_text_and_joins_split_characters() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("out.txt");
    let data = "สวัสดี\n".as_bytes();
    let mut follower = FileFollower::new(Some(path.clone()));
    assert_eq!(follower.read(), ""); // not created yet
    std::fs::write(&path, &data[..2]).expect("write");
    let first = follower.read();
    std::fs::write(&path, data).expect("write");
    assert_eq!(first + &follower.read(), "สวัสดี\n");
    assert_eq!(follower.read(), "");
    assert_eq!(FileFollower::new(None).read(), "");
}

#[test]
fn file_follower_replaces_invalid_bytes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("out.txt");
    std::fs::write(&path, b"a\xffb").expect("write");
    assert_eq!(FileFollower::new(Some(path)).read(), "a\u{fffd}b");
}

// The recorded claude turn: thinking, a Read tool call and its result, then the answer.
#[test]
fn recorded_claude_turn() {
    let text = include_str!("../../../tests/fixtures/claude/stream_tool_use.jsonl");
    let mut w = watch();
    let mut tool_seen = false;
    for (i, line) in text.lines().enumerate() {
        let now = i as f64;
        w.feed(&format!("{line}\n"), now);
        let snap = w.snapshot(now);
        if snap.condition == Condition::Tool {
            assert_eq!(snap.tool.as_deref(), Some("Read"));
            tool_seen = true;
        }
    }
    let snap = w.snapshot(20.0);
    assert!(tool_seen && snap.progressed);
    assert_eq!(snap.condition, Condition::Silent);
}

// The recorded agy turn: init is not progress, the reply delta is.
#[test]
fn recorded_agy_turn() {
    let text = include_str!("../../../tests/fixtures/agy/stream_turn1.txt");
    let mut w = watch();
    let mut it = text.lines();
    w.feed(&format!("{}\n", it.next().expect("init")), 5.0);
    assert!(!w.snapshot(5.0).progressed);
    for line in it {
        w.feed(&format!("{line}\n"), 240.0);
    }
    let snap = w.snapshot(240.0);
    assert_eq!((snap.progressed, snap.last_progress), (true, 240.0));
}

// ── what the owner sees ────────────────────────────────────────────

#[test]
fn snapshot_names_the_condition_and_its_limit() {
    let mut w = watch();
    w.feed(&c_tool("t1", "WebFetch", json!({})), 10.0);
    let snap = w.snapshot(20.0);
    assert_eq!(
        (snap.condition, snap.limit_s, snap.tool.as_deref()),
        (Condition::Tool, 3600.0, Some("WebFetch"))
    );
    w.feed(&c_result("t1"), 30.0);
    let snap = w.snapshot(40.0);
    assert_eq!(
        (snap.condition, snap.limit_s, snap.tool),
        (Condition::Silent, 1800.0, None)
    );
}

#[test]
fn warning_line_reads_the_published_snapshot() {
    let board = Snapshots::default();
    let mut w = watch();
    w.feed(&s_text(&lines(LINE, 12)), 0.0);
    w.check(10.0);
    board.publish("j1", w.snapshot(10.0));
    let line = warning_line(&board.get("j1").expect("published"), 70.0).expect("a warning");
    assert_eq!(
        line,
        format!("⚠️ คำตอบ/tool วนซ้ำ: «{LINE}» ×12 — หยุดใน 4m ถ้ายังวน")
    );
    board.unpublish("j1");
    assert!(board.get("j1").is_none());
    let quiet = Watch::new(lim(), 0.0).snapshot(1.0);
    assert_eq!(warning_line(&quiet, 1.0), None);
}

#[test]
fn hooks_publish_each_poll_kill_on_a_trip_and_unpublish_at_cleanup() {
    // Poll loop: feed, check, publish; a trip kills with `trip_reason`.
    let board = Arc::new(Snapshots::default());
    let mut hooks = WatchHooks::new(lim(), "Claude", Some("j1"), board.clone(), 0.0);
    assert_eq!(
        hooks.poll(&s_text(&lines(LINE, 12)), 10.0),
        Verdict::Continue
    );
    let snap = board.get("j1").expect("published on the first poll");
    assert_eq!(snap.loop_info.map(|l| l.since), Some(10.0));
    assert_eq!(
        hooks.poll(&s_text(&lines(LINE, 2)), 200.0),
        Verdict::Continue
    );
    assert!(hooks.trip().is_none());
    let verdict = hooks.poll(&s_text(&lines(LINE, 2)), 320.0);
    let trip = hooks.trip().expect("tripped").clone();
    assert_eq!(trip.condition, Condition::RepeatAnswer);
    assert_eq!(verdict, Verdict::Kill(trip_reason("Claude", &trip)));
    assert!(
        board.get("j1").is_some(),
        "the last snapshot stays until cleanup"
    );
    hooks.before_cleanup(Path::new("out"), Path::new("err"));
    assert!(board.get("j1").is_none());
}

#[test]
fn hooks_without_a_job_id_publish_nothing() {
    let board = Arc::new(Snapshots::default());
    let mut hooks = WatchHooks::new(lim(), "Claude", None, board.clone(), 0.0);
    assert_eq!(hooks.poll("", 1799.0), Verdict::Continue);
    assert!(matches!(hooks.poll("", 1800.0), Verdict::Kill(_)));
    assert_eq!(hooks.trip().map(|t| t.condition), Some(Condition::Silent));
    assert!(board.get("").is_none());
}

fn trip(condition: Condition, held_s: f64, limit_s: f64, run_s: f64) -> Trip {
    Trip {
        condition,
        held_s,
        limit_s,
        run_s,
        finding: None,
        tool: None,
    }
}

#[test]
fn trip_notice_names_the_condition_and_the_time() {
    let tail = " — ส่งผลลัพธ์เท่าที่ได้แล้ว · session เดิมยังอยู่ พิมพ์ต่อได้";
    assert_eq!(
        trip_notice("Claude", &trip(Condition::Silent, 1800.0, 1800.0, 2000.0)),
        format!("⏹️ หยุด Claude: ไม่มี progress มา 30m (เกณฑ์ 30m){tail}")
    );
    let tool = Trip {
        tool: Some("Bash".into()),
        ..trip(Condition::Tool, 3700.0, 3600.0, 4000.0)
    };
    assert_eq!(
        trip_notice("Claude", &tool),
        format!("⏹️ หยุด Claude: รอ tool `Bash` มา 61m40s (เกณฑ์ 60m){tail}")
    );
    let finding = Finding {
        kind: LoopKind::Line,
        sample: "loop text".into(),
        count: 14,
    };
    let think = Trip {
        finding: Some(finding.clone()),
        ..trip(Condition::RepeatThink, 600.0, 600.0, 900.0)
    };
    assert_eq!(
        trip_notice("Anvil", &think),
        format!("⏹️ หยุด Anvil: ความคิดวนซ้ำ «loop text» ×14 นาน 10m (เกณฑ์ 10m){tail}")
    );
    let answer = Trip {
        finding: Some(finding),
        ..trip(Condition::RepeatAnswer, 300.0, 300.0, 900.0)
    };
    assert_eq!(
        trip_notice("agy", &answer),
        format!("⏹️ หยุด agy: คำตอบ/tool วนซ้ำ «loop text» ×14 นาน 5m (เกณฑ์ 5m){tail}")
    );
    assert_eq!(
        trip_notice("agy", &trip(Condition::MaxTotal, 5.0, 43200.0, 43200.0)),
        format!("⏹️ หยุด agy: รันครบเพดาน 12h{tail}")
    );
}

#[test]
fn trip_reason_is_the_english_log_line() {
    let tail = " — killed by the progress watchdog";
    assert_eq!(
        trip_reason("Claude", &trip(Condition::Silent, 1800.0, 1800.0, 2000.0)),
        format!("No progress from Claude for 30m (limit 30m){tail}")
    );
    let tool = Trip {
        tool: Some("Bash".into()),
        ..trip(Condition::Tool, 3600.0, 3600.0, 4000.0)
    };
    assert_eq!(
        trip_reason("Claude", &tool),
        format!("Claude waited on tool Bash for 60m (limit 60m){tail}")
    );
    let think = Trip {
        finding: Some(Finding {
            kind: LoopKind::Period,
            sample: "s".into(),
            count: 4,
        }),
        ..trip(Condition::RepeatThink, 600.0, 600.0, 900.0)
    };
    assert_eq!(
        trip_reason("agy", &think),
        format!("agy thinking looped (period ×4) for 10m (limit 10m): s{tail}")
    );
    assert_eq!(
        trip_reason("agy", &trip(Condition::MaxTotal, 5.0, 43200.0, 43200.0)),
        format!("agy reached the total cap (12h){tail}")
    );
}

#[test]
fn dur_formats() {
    let got: Vec<String> = [
        45.0, 95.0, 300.0, 1800.0, 3660.0, 7260.0, 43200.0, -5.0, 89.9,
    ]
    .into_iter()
    .map(dur)
    .collect();
    assert_eq!(
        got,
        [
            "45s", "1m35s", "5m", "30m", "61m", "2h01m", "12h", "0s", "89s"
        ]
    );
}

// ── settings ───────────────────────────────────────────────────────

fn settings(pairs: &[(&str, &str)]) -> Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().expect("tempdir");
    config::load(&dir.path().join("config.toml"), move |key: &str| {
        map.get(key).cloned()
    })
    .expect("settings")
}

#[test]
fn limits_come_from_settings_minutes_and_hours() {
    let got = Limits::from_settings(&settings(&[
        ("SAENGHARNESS_WATCH_SILENT_MIN", "2"),
        ("SAENGHARNESS_WATCH_TOOL_MIN", "3"),
        ("SAENGHARNESS_WATCH_REPEAT_ANSWER_MIN", "1"),
        ("SAENGHARNESS_WATCH_REPEAT_THINK_MIN", "1.5"),
        ("SAENGHARNESS_WATCH_MAX_HOURS", "0.5"),
        ("SAENGHARNESS_STALL_DETECT", "off"),
    ]));
    assert_eq!(
        got,
        Limits {
            silent_s: 120.0,
            tool_s: 180.0,
            repeat_answer_s: 60.0,
            repeat_think_s: 90.0,
            max_total_s: 1800.0,
            long_total_s: 1_209_600.0,
            repeat: false,
        }
    );
}

#[test]
fn limits_defaults_floors_and_bad_values() {
    assert_eq!(Limits::from_settings(&settings(&[])), shipped());
    assert_eq!(Limits::default(), shipped());
    let long = Limits::from_settings(&settings(&[("SAENGHARNESS_WATCH_LONG_MAX_HOURS", "48")]));
    assert_eq!(long.long_total_s, 48.0 * 3600.0);
    let got = Limits::from_settings(&settings(&[
        ("SAENGHARNESS_WATCH_SILENT_MIN", "0.2"),
        ("SAENGHARNESS_WATCH_TOOL_MIN", "soon"),
        ("SAENGHARNESS_WATCH_REPEAT_ANSWER_MIN", ""),
        ("SAENGHARNESS_WATCH_MAX_HOURS", "-3"),
        ("SAENGHARNESS_STALL_DETECT", ""),
    ]));
    assert_eq!(
        got,
        Limits {
            silent_s: 60.0,
            max_total_s: 0.0,
            ..shipped()
        }
    );
    for off in ["0", "false", "OFF", " no "] {
        let got = Limits::from_settings(&settings(&[("SAENGHARNESS_STALL_DETECT", off)]));
        assert!(!got.repeat, "{off}");
    }
    let got = Limits::from_settings(&settings(&[("SAENGHARNESS_STALL_DETECT", "on")]));
    assert!(got.repeat);
}

#[test]
fn condition_names() {
    let names: Vec<&str> = [
        Condition::Silent,
        Condition::Tool,
        Condition::RepeatAnswer,
        Condition::RepeatThink,
        Condition::MaxTotal,
    ]
    .into_iter()
    .map(Condition::as_str)
    .collect();
    assert_eq!(
        names,
        [
            "silent",
            "tool",
            "repeat_answer",
            "repeat_think",
            "max_total"
        ]
    );
}
