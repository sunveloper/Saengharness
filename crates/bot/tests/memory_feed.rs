//! `bot::memory_feed` (M4.9): the CLI stdout becomes a trace before cleanup, a finished turn
//! records experience and queues observer rows, a session end queues an end row. No CLI.

use std::path::Path;

use bot::memory_feed::{Feed, FinishedTurn, TraceCapture};
use bot::runner::RunHooks;
use common::store::Migrations;
use memory::queue;

/// `memory::MIGRATIONS` plus the queue table (the lead appends it to the real list).
pub const MIGRATIONS: &[Migrations] = &[Migrations {
    crate_name: "memory",
    steps: &[
        memory::experience::SCHEMA,
        memory::continuity::SCHEMA,
        memory::curated::SCHEMA,
        memory::store::SCHEMA,
        queue::SCHEMA,
    ],
}];

const STDOUT: &str = r#"{"type":"system","subtype":"init"}
{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"a.rs"}]}}
{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t2","name":"Read","input":{"file_path":"a.rs"}}]}}
{"type":"result","result":"done"}
"#;

pub fn feed(dir: &Path) -> Feed {
    let settings = common::config::load(&dir.join("config.toml"), |_: &str| None).unwrap();
    Feed::open(
        &dir.join("bot.db"),
        MIGRATIONS,
        &settings,
        dir.join("traces"),
    )
    .unwrap()
}

fn turn<'a>(job_id: &'a str, error: bool) -> FinishedTurn<'a> {
    FinishedTurn {
        job_id,
        channel: 42,
        backend: "claude",
        prompt: "fix the parser",
        result: "fixed",
        error,
        repo: None,
        new_thread: true,
        attempt: 0,
        verified: None,
        state: Default::default(),
        tokens: serde_json::Value::Null,
    }
}

fn count(feed: &Feed, sql: &str) -> i64 {
    feed.queue()
        .with(|c| c.query_row(sql, [], |r| r.get(0)).unwrap())
}

#[test]
fn trace_capture_then_turn_queues_each_tool_call_and_a_summary() {
    let dir = tempfile::tempdir().unwrap();
    let feed = feed(dir.path());
    let stdout = dir.path().join("job_j1.stdout");
    std::fs::write(&stdout, STDOUT).unwrap();
    let mut hooks = TraceCapture {
        traces_dir: Some(feed.traces_dir()),
        job: Some("j1"),
    };
    hooks.before_cleanup(&stdout, &dir.path().join("job_j1.stderr"));
    assert!(feed.traces_dir().join("job_j1.jsonl").is_file());

    feed.after_turn(&turn("j1", false));
    assert_eq!(
        count(
            &feed,
            "SELECT COUNT(*) FROM experience WHERE status = 'done'"
        ),
        1
    );
    assert_eq!(
        count(
            &feed,
            "SELECT COUNT(*) FROM memory_queue WHERE kind = 'observe'"
        ),
        2,
        "one row per tool call"
    );
    assert_eq!(
        count(
            &feed,
            "SELECT COUNT(*) FROM memory_queue WHERE kind = 'summarize'"
        ),
        1
    );
    assert_eq!(count(&feed, "SELECT COUNT(*) FROM user_prompts"), 1);
}

/// ROADMAP §4 v2 auto-improve (owner gate A, 2026-11-23): the thread's pinned skills reach the
/// experience row, which `learning::skill_fail_stats` reads.
#[test]
fn the_threads_active_skills_reach_the_experience_row() {
    let dir = tempfile::tempdir().unwrap();
    let feed = feed(dir.path());
    let mut t = turn("j3", true);
    t.state.active_skills = Some(vec!["rust-review".to_owned()]);
    feed.after_turn(&t);
    let skills: Option<String> = feed.queue().with(|c| {
        c.query_row(
            "SELECT active_skills FROM experience WHERE job_id = 'j3'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(skills.as_deref(), Some(r#"["rust-review"]"#));
}

#[test]
fn error_turn_still_feeds_and_no_job_captures_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let feed = feed(dir.path());
    let stdout = dir.path().join("ping.stdout");
    std::fs::write(&stdout, STDOUT).unwrap();
    // A ping / priming call has no job id: no trace.
    TraceCapture {
        traces_dir: Some(feed.traces_dir()),
        job: None,
    }
    .before_cleanup(&stdout, &stdout);
    assert!(!feed.traces_dir().exists());

    feed.after_turn(&turn("j2", true));
    assert_eq!(
        count(
            &feed,
            "SELECT COUNT(*) FROM experience WHERE status = 'error'"
        ),
        1
    );
    assert_eq!(
        count(&feed, "SELECT COUNT(*) FROM memory_queue"),
        1,
        "summary only"
    );
}

#[test]
fn end_channel_queues_one_end_row_per_open_session() {
    let dir = tempfile::tempdir().unwrap();
    let feed = feed(dir.path());
    feed.end_channel(42, "rollover");
    assert_eq!(
        count(&feed, "SELECT COUNT(*) FROM memory_queue"),
        0,
        "no session yet"
    );
    feed.after_turn(&turn("j3", false));
    feed.end_channel(42, "rollover");
    assert_eq!(
        count(
            &feed,
            "SELECT COUNT(*) FROM memory_queue WHERE kind = 'end'"
        ),
        1
    );
}
