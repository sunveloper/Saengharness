//! The tick loop's incremental stdout reader and `STREAM_NARRATION`.

use crate::fake;

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot::live_progress::{LiveProgress, Parser, SCHEMA, Settings, StreamReader};
use bot::out::{ChannelState, DeleteButton};
use fake::*;
use rusqlite::Connection;
use tokio::time::{Instant, sleep};

const CARD: u64 = 111;

fn claude_text(text: &str) -> String {
    format!(
        "{}\n",
        serde_json::json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}})
    )
}

fn claude_tool() -> String {
    format!(
        "{}\n",
        serde_json::json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Read", "input": {}}]}})
    )
}

fn agy(step: serde_json::Value) -> String {
    format!(
        "{}\n",
        serde_json::json!({"event": "step_update", "step_update": step})
    )
}

fn append(path: &Path, text: &str) {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

#[test]
fn reader_keeps_a_partial_line_for_the_next_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.jsonl");
    let mut reader = StreamReader::new(Parser::Claude, path.clone());
    assert!(reader.read().is_empty(), "a missing file reads as nothing");
    let line = claude_text("Hello");
    let (head, tail) = line.split_at(20);
    append(&path, head);
    assert!(reader.read().is_empty());
    append(&path, tail);
    assert_eq!(reader.read(), [(vec!["Hello".to_owned()], false)]);
    append(&path, &claude_tool());
    append(&path, "not json\n\n");
    append(&path, &claude_text("   "));
    assert_eq!(reader.read(), [(vec![], true), (vec![], false)]);
    assert!(reader.read().is_empty(), "read only what is new");
}

#[test]
fn reader_parses_agy_step_updates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.jsonl");
    let mut reader = StreamReader::new(Parser::Agy, path.clone());
    append(
        &path,
        &agy(serde_json::json!({"step_type": "agent_response", "text_delta": "Hi "})),
    );
    append(&path, &agy(serde_json::json!({"step_type": "tool"})));
    append(
        &path,
        &agy(serde_json::json!({"step_type": "agent_response", "text_delta": " "})),
    );
    append(&path, "{\"event\":\"init\"}\n");
    // A broken UTF-8 byte must not stop the reader.
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    file.write_all(b"\xff\n").unwrap();
    drop(file);
    assert_eq!(
        reader.read(),
        [
            (vec!["Hi ".to_owned()], false),
            (vec![], true),
            (vec![], false),
            (vec![], false)
        ]
    );
}

struct Run {
    fake: Arc<Fake>,
    live: Arc<LiveProgress>,
    path: std::path::PathBuf,
    rendered: Arc<Mutex<Vec<String>>>,
    _dir: tempfile::TempDir,
}

fn setup(narration: bool) -> Run {
    let fake = Fake::new();
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    let settings = Settings {
        stream_narration: narration,
        // 1 s ticks (the default is 5 s): the tests count reads in seconds.
        interval: Duration::from_secs(1),
        ..Settings::default()
    };
    let live = LiveProgress::new(conn, settings, new_queue(&fake));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.jsonl");
    std::fs::write(&path, "").unwrap();
    Run {
        fake,
        live,
        path,
        rendered: Arc::default(),
        _dir: dir,
    }
}

fn start(run: &Run, job: &str) -> tokio::task::JoinHandle<()> {
    let seen = run.rendered.clone();
    let render = move |_elapsed: f64, live: &str| {
        seen.lock().unwrap().push(live.to_owned());
        embed("tick")
    };
    let reader = StreamReader::new(Parser::Claude, run.path.clone());
    tokio::spawn(run.live.clone().run_loop(
        msg(CARD),
        job.to_owned(),
        Some(channel()),
        Instant::now(),
        Some(reader),
        render,
    ))
}

#[tokio::test(start_paused = true)]
async fn live_text_reaches_the_card_without_narration() {
    let run = setup(false);
    let task = start(&run, "j1");
    append(&run.path, &claude_text("Hello"));
    append(&run.path, &claude_tool());
    append(&run.path, &claude_text(" world"));
    sleep(Duration::from_secs(5)).await;
    task.abort();
    assert_eq!(run.rendered.lock().unwrap().last().unwrap(), "Hello world");
    assert!(
        run.fake.lock().sent.is_empty(),
        "STREAM_NARRATION off posts nothing"
    );
    assert_eq!(
        run.live.streamed_text("j1", Duration::from_secs(1)).await,
        None
    );
}

#[tokio::test(start_paused = true)]
async fn narration_posts_each_block_in_order_on_tool_or_idle() {
    let run = setup(true);
    let task = start(&run, "j1");
    append(&run.path, &claude_text("First"));
    append(&run.path, &claude_tool());
    sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        run.fake.lock().sent_contents(),
        ["First"],
        "a tool call flushes at once"
    );
    append(&run.path, &claude_text("Second"));
    sleep(Duration::from_millis(1100)).await;
    assert_eq!(
        run.fake.lock().sent.len(),
        1,
        "flushed before the idle wait"
    );
    sleep(Duration::from_secs(3)).await;
    task.abort();
    {
        let state = run.fake.lock();
        assert_eq!(state.sent_contents(), ["First", "Second"]);
        assert!(
            state
                .sent
                .iter()
                .all(|(to, m)| *to == CHANNEL && m.delete_button == DeleteButton::Reply)
        );
    }
    assert_eq!(
        run.live
            .streamed_text("j1", Duration::from_secs(1))
            .await
            .as_deref(),
        Some("First Second")
    );
    assert_eq!(
        run.live.streamed_text("j1", Duration::from_secs(1)).await,
        None,
        "popped once"
    );
}

#[tokio::test(start_paused = true)]
async fn cancel_flushes_the_pending_block() {
    let run = setup(true);
    let task = start(&run, "j1");
    append(&run.path, &claude_text("Last words"));
    sleep(Duration::from_millis(1100)).await;
    assert!(run.fake.lock().sent.is_empty());
    task.abort();
    let _ = task.await;
    assert_eq!(
        run.live
            .streamed_text("j1", Duration::from_secs(1))
            .await
            .as_deref(),
        Some("Last words")
    );
    assert_eq!(run.fake.lock().sent_contents(), ["Last words"]);
}

/// ROADMAP §4: a feedback-ask job's narration never posts the raw `<llm_feedback>` block, even
/// when a tool call flushes it half-written; the prose around it still posts.
#[tokio::test(start_paused = true)]
async fn a_feedback_job_narration_hides_the_raw_block() {
    let run = setup(true);
    run.live.hide_feedback("j1");
    let task = start(&run, "j1");
    append(&run.path, &claude_text("Notes. <llm_feedback>{\"items\":["));
    append(&run.path, &claude_tool());
    sleep(Duration::from_millis(1500)).await;
    append(
        &run.path,
        &claude_text("{\"kind\":\"tool\",\"text\":\"x\"}]}</llm_feedback> Bye"),
    );
    append(&run.path, &claude_tool());
    sleep(Duration::from_millis(1500)).await;
    task.abort();
    let _ = task.await;
    let sent = run.fake.lock().sent_contents();
    assert_eq!(sent, ["Notes.", "Bye"], "{sent:?}");
    // Another job in the same process is not marked.
    let plain = start(&run, "j2");
    append(&run.path, &claude_text("<llm_feedback>{}</llm_feedback>"));
    append(&run.path, &claude_tool());
    sleep(Duration::from_millis(1500)).await;
    plain.abort();
    let _ = plain.await;
    assert!(
        run.fake
            .lock()
            .sent_contents()
            .iter()
            .any(|m| m.contains("<llm_feedback>")),
        "an unmarked job narrates as before"
    );
}

#[tokio::test(start_paused = true)]
async fn closed_thread_gets_no_narration_post() {
    let run = setup(true);
    run.fake
        .lock()
        .channels
        .insert(CHANNEL, Ok(ChannelState::Closed));
    let task = start(&run, "j1");
    append(&run.path, &claude_text("Quiet"));
    append(&run.path, &claude_tool());
    sleep(Duration::from_secs(2)).await;
    task.abort();
    assert_eq!(
        run.live
            .streamed_text("j1", Duration::from_secs(1))
            .await
            .as_deref(),
        Some("Quiet")
    );
    assert!(
        run.fake.lock().sent.is_empty(),
        "a send would unarchive the thread"
    );
}
