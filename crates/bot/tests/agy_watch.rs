//! agy stall watch: agy retried a 503 into a reply but never
//! streamed it. Reads `transcript_full.jsonl` (`transcript.jsonl` truncates entries over
//! ~4 KiB).

use bot::agy::watch::{StallWatch, Verdict};
use serde_json::{Value, json};
use std::path::Path;

const INIT: &str = r#"{"event":"init","conversation_id":"conv-1"}"#;
const RESULT: &str = r#"{"event":"result","result":{"status":"SUCCESS","response":"x"}}"#;
const ERR: &str = "API error (attempt 1): UNAVAILABLE (code 503): No capacity available";

fn logs(brain: &Path) -> std::path::PathBuf {
    brain.join("conv-1").join(".system_generated").join("logs")
}

fn write_named(brain: &Path, name: &str, entries: &[Value]) {
    let dir = logs(brain);
    std::fs::create_dir_all(&dir).unwrap();
    let body: Vec<String> = entries.iter().map(|e| e.to_string()).collect();
    std::fs::write(dir.join(name), body.join("\n") + "\n").unwrap();
}

fn write(brain: &Path, entries: &[Value]) {
    write_named(brain, "transcript_full.jsonl", entries);
}

fn user(text: &str) -> Value {
    json!({"type": "USER_INPUT", "source": "USER_EXPLICIT", "content": text})
}
fn err(text: &str) -> Value {
    json!({"type": "ERROR_MESSAGE", "status": "ERROR", "error": text})
}
fn reply(text: &str) -> Value {
    json!({"type": "PLANNER_RESPONSE", "status": "DONE", "content": text})
}
fn tool_reply(text: &str) -> Value {
    json!({"type": "PLANNER_RESPONSE", "status": "DONE", "content": text, "tool_calls": [{"name": "t"}]})
}
fn deliver(s: &str) -> Option<Verdict> {
    Some(Verdict::Deliver(s.into()))
}
fn retry(s: &str) -> Option<Verdict> {
    Some(Verdict::Retry(s.into()))
}

#[test]
fn delivers_transcript_reply_after_quiet_period() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), &[user("old"), err(ERR), reply("คำตอบ")]);
    let mut w = StallWatch::new(d.path());
    assert_eq!(w.observe(INIT, 0.0), None);
    assert_eq!(w.observe(INIT, 14.0), None);
    assert_eq!(w.observe(INIT, 15.0), deliver("คำตอบ"));
}

#[test]
fn progress_resets_quiet_period() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), &[user("old"), err(ERR), reply("a")]);
    let mut w = StallWatch::new(d.path());
    assert_eq!(w.observe(INIT, 0.0), None);
    write(d.path(), &[user("old"), err(ERR), reply("a"), reply("b")]);
    assert_eq!(w.observe(INIT, 10.0), None);
    assert_eq!(w.observe(INIT, 24.0), None);
    assert_eq!(w.observe(INIT, 25.0), deliver("b"));
}

#[test]
fn no_verdict_once_result_streamed() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), &[user("old"), err(ERR), reply("a")]);
    let mut w = StallWatch::new(d.path());
    let stdout = format!("{INIT}\n{RESULT}");
    assert_eq!(w.observe(&stdout, 0.0), None);
    assert_eq!(w.observe(&stdout, 100.0), None);
}

#[test]
fn errors_from_earlier_turn_ignored() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[
            user("t1"),
            err(ERR),
            reply("old answer"),
            user("t2"),
            reply("new"),
        ],
    );
    let mut w = StallWatch::new(d.path());
    assert_eq!(w.observe(INIT, 0.0), None);
    assert_eq!(w.observe(INIT, 100.0), None);
}

#[test]
fn tool_call_reply_is_not_final() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), &[user("old"), err(ERR), tool_reply("looking")]);
    let mut w = StallWatch::new(d.path());
    assert_eq!(w.observe(INIT, 0.0), None);
    assert_eq!(w.observe(INIT, 100.0), None);
}

#[test]
fn retry_after_three_errors() {
    let d = tempfile::tempdir().unwrap();
    write(
        d.path(),
        &[user("old"), err(ERR), err(ERR), err("attempt 3 boom")],
    );
    let mut w = StallWatch::new(d.path());
    assert_eq!(w.observe(INIT, 0.0), retry("attempt 3 boom"));
}

#[test]
fn retry_after_error_streak_90s() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), &[user("old"), err(ERR)]);
    let mut w = StallWatch::new(d.path());
    assert_eq!(w.observe(INIT, 0.0), None);
    assert_eq!(w.observe(INIT, 89.0), None);
    assert_eq!(w.observe(INIT, 90.0), retry(ERR));
}

#[test]
fn recovery_resets_error_streak() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), &[user("old"), err(ERR)]);
    let mut w = StallWatch::new(d.path());
    assert_eq!(w.observe(INIT, 0.0), None);
    write(d.path(), &[user("old"), err(ERR), tool_reply("x")]);
    assert_eq!(w.observe(INIT, 50.0), None);
    write(
        d.path(),
        &[user("old"), err(ERR), tool_reply("x"), err(ERR)],
    );
    assert_eq!(w.observe(INIT, 60.0), None);
    assert_eq!(w.observe(INIT, 149.0), None);
    assert_eq!(w.observe(INIT, 150.0), retry(ERR));
}

#[test]
fn error_with_content_only() {
    let d = tempfile::tempdir().unwrap();
    let c_only = json!({"type": "ERROR_MESSAGE", "content": "c-only"});
    write(d.path(), &[user("old"), c_only.clone(), err(ERR), err(ERR)]);
    let mut w = StallWatch::new(d.path());
    assert_eq!(w.observe(INIT, 0.0), retry(ERR));
    write(d.path(), &[user("old"), c_only]);
    let mut w = StallWatch::new(d.path());
    w.max_errors = 1;
    assert_eq!(w.observe(INIT, 0.0), retry("c-only"));
    write(d.path(), &[user("old"), json!({"type": "ERROR_MESSAGE"})]);
    let mut w = StallWatch::new(d.path());
    w.max_errors = 1;
    assert_eq!(w.observe(INIT, 0.0), retry("unknown error"));
}

#[test]
fn no_conversation_or_transcript_yet() {
    let d = tempfile::tempdir().unwrap();
    let mut w = StallWatch::new(d.path());
    assert_eq!(w.observe("", 0.0), None);
    assert_eq!(w.observe(INIT, 0.0), None);
}

#[test]
fn skips_torn_last_line() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), &[user("old"), err(ERR), reply("ok")]);
    let path = logs(d.path()).join("transcript_full.jsonl");
    let mut body = std::fs::read_to_string(&path).unwrap();
    body.push_str(r#"{"type": "PLANNER_RE"#);
    std::fs::write(&path, body).unwrap();
    let mut w = StallWatch::new(d.path());
    assert_eq!(w.observe(INIT, 0.0), None);
    assert_eq!(w.observe(INIT, 15.0), deliver("ok"));
}

#[test]
fn truncating_transcript_is_ignored() {
    // Only `transcript.jsonl` present: the watch must not read it (it cuts entries > ~4 KiB).
    let d = tempfile::tempdir().unwrap();
    write_named(
        d.path(),
        "transcript.jsonl",
        &[user("old"), err(ERR), err(ERR), err(ERR)],
    );
    let mut w = StallWatch::new(d.path());
    assert_eq!(w.observe(INIT, 0.0), None);
    assert_eq!(w.observe(INIT, 200.0), None);
}

#[test]
fn defaults_are_15_90_3() {
    let w = StallWatch::new(Path::new("x"));
    assert_eq!(
        (w.deliver_after_s, w.give_up_after_s, w.max_errors),
        (15.0, 90.0, 3)
    );
}
