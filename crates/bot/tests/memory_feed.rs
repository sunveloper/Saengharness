//! `bot::memory_feed` (M4.9): the CLI stdout becomes a trace before cleanup, a finished turn
//! records experience and stores its observation directly, a session end completes the sessions. No CLI.

use std::path::Path;

use bot::memory_feed::{Feed, FinishedTurn, TraceCapture};
use bot::runner::RunHooks;
use common::store::Migrations;

pub const MIGRATIONS: &[Migrations] = &[memory::MIGRATIONS];

const STDOUT: &str = r#"{"type":"system","subtype":"init"}
{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test"}}]}}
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
        obs: memory::obs::Obs::Missing,
    }
}

fn count(feed: &Feed, sql: &str) -> i64 {
    feed.with(|c| c.query_row(sql, [], |r| r.get(0)).unwrap())
}

#[test]
fn trace_capture_then_turn_stores_one_raw_record() {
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
        count(&feed, "SELECT COUNT(*) FROM observations"),
        1,
        "one raw record per turn"
    );
    assert_eq!(count(&feed, "SELECT COUNT(*) FROM tool_uses"), 2);
    assert_eq!(
        count(
            &feed,
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'memory_queue'"
        ),
        0,
        "the queue table is gone after migration"
    );
    assert_eq!(count(&feed, "SELECT COUNT(*) FROM user_prompts"), 1);
}

#[test]
fn a_valid_marker_stores_one_observation_and_a_summary() {
    let dir = tempfile::tempdir().unwrap();
    let feed = feed(dir.path());
    let mut t = turn("j4", false);
    t.obs = memory::obs::take_obs(
        "SAENGHARNESS_OBS {\"title\":\"Fix parser\",\"summary\":\"Fixed it\"}",
    )
    .1;
    feed.after_turn(&t);
    assert_eq!(
        count(
            &feed,
            "SELECT COUNT(*) FROM observations WHERE title = 'Fix parser'"
        ),
        1
    );
    assert_eq!(count(&feed, "SELECT COUNT(*) FROM summaries"), 1);
    assert_eq!(
        count(
            &feed,
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'memory_queue'"
        ),
        0,
        "the queue table is gone after migration"
    );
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
    let skills: Option<String> = feed.with(|c| {
        c.query_row(
            "SELECT active_skills FROM experience WHERE job_id = 'j3'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    });
    assert_eq!(skills.as_deref(), Some(r#"["rust-review"]"#));
}

/// Writes a trace with the given tool_use lines for `job` and returns a feed on `config`.
fn feed_with(dir: &Path, config: &str, job: &str, tools: &[(&str, &str)]) -> Feed {
    std::fs::write(dir.join("config.toml"), config).unwrap();
    let feed = feed(dir);
    let mut out = String::new();
    for (i, (name, input)) in tools.iter().enumerate() {
        out.push_str(&format!(
            "{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"tool_use\",\"id\":\"t{i}\",\"name\":\"{name}\",\"input\":{input}}}]}}}}\n"
        ));
    }
    let stdout = dir.join(format!("job_{job}.stdout"));
    std::fs::write(&stdout, out).unwrap();
    TraceCapture {
        traces_dir: Some(feed.traces_dir()),
        job: Some(job),
    }
    .before_cleanup(&stdout, &dir.join("x.stderr"));
    feed
}

#[test]
fn skip_tools_retrieval_tools_and_bash_patterns_are_not_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let feed = feed_with(
        dir.path(),
        "",
        "j5",
        &[
            ("TodoWrite", "{}"),
            ("repo-memory__mem_search", "{}"),
            ("Bash", r#"{"command":"ls && pwd"}"#),
            ("Bash", r#"{"command":"cd r && cargo test"}"#),
            ("Edit", r#"{"file_path":"a.rs"}"#),
        ],
    );
    feed.after_turn(&turn("j5", false));
    assert_eq!(count(&feed, "SELECT COUNT(*) FROM tool_uses"), 2);
    assert_eq!(
        count(
            &feed,
            "SELECT COUNT(*) FROM tool_uses WHERE tool_name = 'Edit'"
        ),
        1
    );
}

#[test]
fn excluded_project_records_no_repo_memory_but_keeps_experience() {
    let dir = tempfile::tempdir().unwrap();
    let feed = feed_with(
        dir.path(),
        "[memory]\nexclude_projects = [\"*/excluded/*\"]\n",
        "j6",
        &[("Edit", r#"{"file_path":"a.rs"}"#)],
    );
    let mut t = turn("j6", false);
    t.repo = Some("C:\\work\\Excluded\\app");
    feed.after_turn(&t);
    assert_eq!(count(&feed, "SELECT COUNT(*) FROM experience"), 1);
    for table in ["observations", "tool_uses", "user_prompts", "sessions"] {
        assert_eq!(
            count(&feed, &format!("SELECT COUNT(*) FROM {table}")),
            0,
            "{table}"
        );
    }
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
        count(
            &feed,
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'memory_queue'"
        ),
        0,
        "the queue table is gone after migration"
    );
}

#[test]
fn end_channel_completes_open_sessions_without_a_queue_row() {
    let dir = tempfile::tempdir().unwrap();
    let feed = feed(dir.path());
    let stdout = dir.path().join("job_j3.stdout");
    std::fs::write(&stdout, STDOUT).unwrap();
    TraceCapture {
        traces_dir: Some(feed.traces_dir()),
        job: Some("j3"),
    }
    .before_cleanup(&stdout, &stdout);
    feed.after_turn(&turn("j3", false));
    assert_eq!(
        count(
            &feed,
            "SELECT COUNT(*) FROM sessions WHERE status = 'active'"
        ),
        1
    );
    feed.end_channel(42, "rollover");
    assert_eq!(
        count(
            &feed,
            "SELECT COUNT(*) FROM sessions WHERE status = 'completed'"
        ),
        1
    );
    assert_eq!(
        count(
            &feed,
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'memory_queue'"
        ),
        0,
        "the queue table is gone after migration"
    );
}
