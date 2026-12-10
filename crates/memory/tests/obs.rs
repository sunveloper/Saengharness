use common::store::{Migrations, open};
use memory::experience::trace::ToolCall;
use memory::obs::{
    MARKER_FORMAT, Obs, TurnRecord, call_shell_skipped, compile_skip_patterns, is_tool_skipped,
    project_excluded, record_turn, shell_skipped, take_obs,
};
use memory::store::{DEDUP_SCHEMA, OUTCOMES_SCHEMA, SCHEMA};
use rusqlite::Connection;
use serde_json::json;

fn valid(text: &str) -> memory::obs::ObsFields {
    match take_obs(text).1 {
        Obs::Valid(f) => f,
        other => panic!("expected Valid, got {other:?}"),
    }
}

#[test]
fn valid_marker_parsed_and_stripped() {
    let text = "Done.\nSAENGHARNESS_OBS {\"title\":\"Fix x\",\"type\":\"bugfix\",\"summary\":\"Fixed x\",\"facts\":[\"a\"],\"files\":[\"src/a.rs\"]}";
    let (clean, obs) = take_obs(text);
    assert_eq!(clean, "Done.");
    let Obs::Valid(f) = obs else { panic!() };
    assert_eq!(f.title, "Fix x");
    assert_eq!(f.obs_type, "bugfix");
    assert_eq!(f.summary, "Fixed x");
    assert_eq!(f.facts, ["a"]);
    assert_eq!(f.files, ["src/a.rs"]);
}

#[test]
fn missing_marker_leaves_text() {
    assert_eq!(take_obs("just chat"), ("just chat".into(), Obs::Missing));
}

#[test]
fn invalid_json_is_invalid_and_stripped() {
    let (clean, obs) = take_obs("ok\nSAENGHARNESS_OBS not json");
    assert_eq!(clean, "ok");
    assert!(matches!(obs, Obs::Invalid(_)));
}

#[test]
fn missing_title_or_summary_is_invalid() {
    let (_, a) = take_obs("SAENGHARNESS_OBS {\"summary\":\"s\"}");
    assert!(matches!(a, Obs::Invalid(r) if r.contains("title")));
    let (_, b) = take_obs("SAENGHARNESS_OBS {\"title\":\"t\",\"summary\":\"  \"}");
    assert!(matches!(b, Obs::Invalid(r) if r.contains("summary")));
}

#[test]
fn unknown_type_becomes_change() {
    let f = valid("SAENGHARNESS_OBS {\"title\":\"t\",\"type\":\"weird\",\"summary\":\"s\"}");
    assert_eq!(f.obs_type, "change");
    let g = valid("SAENGHARNESS_OBS {\"title\":\"t\",\"summary\":\"s\"}");
    assert_eq!(g.obs_type, "change");
}

#[test]
fn security_types_are_accepted() {
    for kind in ["security_alert", "security_note"] {
        let f = valid(&format!(
            "SAENGHARNESS_OBS {{\"title\":\"t\",\"type\":\"{kind}\",\"summary\":\"s\"}}"
        ));
        assert_eq!(f.obs_type, kind);
        assert!(MARKER_FORMAT.contains(kind));
    }
}

#[test]
fn overlong_fields_cut_in_chars() {
    let long = "é".repeat(500);
    let files: Vec<String> = (0..30).map(|i| format!("f{i}")).collect();
    let facts: Vec<String> = (0..9).map(|i| format!("k{i}")).collect();
    let json = serde_json::json!({"title": long, "summary": long, "facts": facts, "files": files});
    let f = valid(&format!("SAENGHARNESS_OBS {json}"));
    assert_eq!(f.title.chars().count(), 80);
    assert_eq!(f.summary.chars().count(), 400);
    assert_eq!(f.facts.len(), 5);
    assert_eq!(f.files.len(), 20);
}

#[test]
fn last_marker_line_wins() {
    let f = valid(
        "SAENGHARNESS_OBS {\"title\":\"one\",\"summary\":\"s\"}\nSAENGHARNESS_OBS {\"title\":\"two\",\"summary\":\"s\"}",
    );
    assert_eq!(f.title, "two");
}

#[test]
fn private_spans_stripped() {
    let f =
        valid("SAENGHARNESS_OBS {\"title\":\"t\",\"summary\":\"a <private>secret</private>b\"}");
    assert!(!f.summary.contains("secret"), "{}", f.summary);
}

#[test]
fn prose_naming_marker_not_taken() {
    let text = "I will end with SAENGHARNESS_OBS {\"title\":\"t\",\"summary\":\"s\"} later";
    assert_eq!(take_obs(text), (text.into(), Obs::Missing));
}

#[test]
fn format_names_marker() {
    assert!(MARKER_FORMAT.contains("SAENGHARNESS_OBS {"));
}

fn db() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = open(
        &dir.path().join("memory.db"),
        &[Migrations {
            crate_name: "memory",
            steps: &[SCHEMA, DEDUP_SCHEMA, OUTCOMES_SCHEMA],
        }],
    )
    .unwrap();
    (dir, conn)
}

fn call(name: &str, input: serde_json::Value) -> ToolCall {
    ToolCall {
        tool_name: name.into(),
        tool_input: input,
        tool_use_id: String::new(),
        tool_response: serde_json::Value::Null,
        is_error: false,
    }
}

#[test]
fn title_cut_keeps_thai_marks_and_collapses_whitespace() {
    let title = format!("{}ที่นี่", "a".repeat(79));
    let marker = format!(
        "SAENGHARNESS_OBS {}",
        json!({"title": title, "summary": "s"})
    );
    // 79 ASCII + one grapheme (base + two marks): all three chars stay.
    assert_eq!(valid(&marker).title, format!("{}ที่", "a".repeat(79)));
    let marker = format!(
        "SAENGHARNESS_OBS {}",
        json!({"title": "a\nb\t c\r\n d", "summary": "s"})
    );
    assert_eq!(valid(&marker).title, "a b c d");
}

fn response_of(call_response: String) -> String {
    let (_d, mut conn) = db();
    let mut c = call("Bash", json!({"command": "x"}));
    c.tool_response = json!(call_response);
    let calls = [c];
    record_turn(&mut conn, &rec(&calls, &Obs::Missing)).unwrap();
    conn.query_row("SELECT tool_response FROM tool_uses", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn payloads_are_elided_but_hashes_and_words_stay() {
    let url = format!("see data:image/png;base64,{} end", "A".repeat(2000));
    assert_eq!(response_of(url), "see <elided 2000 bytes> end");
    let bare = format!("x {}== y", "Qb+/".repeat(400));
    assert_eq!(response_of(bare), "x <elided 1602 bytes> y");
    let hash = format!("{} {}", "ab12".repeat(16), "word ".repeat(300).trim_end());
    assert_eq!(response_of(hash.clone()), hash);
}

#[test]
fn long_response_keeps_head_and_tail() {
    let body: String = (0..5000).map(|i| format!("line{i}\n")).collect();
    let out = response_of(body.clone());
    assert!(out.starts_with("line0\nline1\n"), "{out:.40}");
    assert!(out.ends_with("line4999"));
    let n: usize = out
        .split("[... ")
        .nth(1)
        .and_then(|s| s.split(" chars ...]").next())
        .and_then(|s| s.parse().ok())
        .expect("marker with dropped count");
    let kept = out.chars().count() - format!("[... {n} chars ...]").chars().count();
    assert_eq!(kept + n, body.trim().chars().count());
    assert!(out.chars().count() <= 8000);
}

fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

fn rec<'a>(calls: &'a [ToolCall], obs: &'a Obs) -> TurnRecord<'a> {
    TurnRecord {
        job: "j1",
        backend: "claude",
        model: "m1",
        channel: "42",
        project: "proj",
        cwd: None,
        prompt: "fix the parser
please",
        result: "all fixed",
        error: false,
        calls,
        obs,
        turn_text_chars: 5,
    }
}

#[test]
fn record_valid_marker_stores_observation_and_summary() {
    let (_d, mut conn) = db();
    let calls = [
        call("Read", json!({"file_path": "a\\b.rs"})),
        call("Edit", json!({"file_path": "src/x.rs"})),
    ];
    let obs = valid_obs();
    let out = record_turn(&mut conn, &rec(&calls, &obs)).unwrap();
    assert_eq!(out.marker, "valid");
    assert!(out.obs_id.is_some());
    assert_eq!(count(&conn, "observations"), 1);
    assert_eq!(count(&conn, "summaries"), 1);
    assert_eq!(count(&conn, "user_prompts"), 1);
    assert_eq!(count(&conn, "tool_uses"), 2);
    let (kind, title, narrative, read): (String, String, String, String) = conn
        .query_row(
            "SELECT type, title, narrative, files_read FROM observations",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!((kind.as_str(), title.as_str()), ("bugfix", "Fix x"));
    assert_eq!(narrative, "Fixed x");
    assert!(read.contains("a/b.rs"), "{read}");
}

#[test]
fn record_turn_bumps_obs_outcomes() {
    let (_d, mut conn) = db();
    let calls = [call("Read", json!({"file_path": "a.rs"}))];
    let obs = valid_obs();
    record_turn(&mut conn, &rec(&calls, &obs)).unwrap();
    record_turn(&mut conn, &rec(&calls, &Obs::Missing)).unwrap();
    record_turn(&mut conn, &rec(&calls, &Obs::Missing)).unwrap();
    let n = |outcome: &str| -> i64 {
        conn.query_row(
            "SELECT COALESCE(SUM(count), 0) FROM obs_outcomes WHERE backend = 'claude' AND model = 'm1' AND outcome = ?1",
            [outcome],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!((n("valid"), n("missing"), n("invalid")), (1, 2, 0));
}

fn marker(title: &str, fact: &str) -> Obs {
    take_obs(&format!(
        "SAENGHARNESS_OBS {{\"title\":\"{title}\",\"summary\":\"s\",\"facts\":[\"{fact}\"],\"files\":[\"{fact}.rs\"]}}"
    ))
    .1
}

fn rec_in<'a>(channel: &'a str, calls: &'a [ToolCall], obs: &'a Obs) -> TurnRecord<'a> {
    TurnRecord {
        channel,
        ..rec(calls, obs)
    }
}

#[test]
fn same_title_in_two_sessions_merges() {
    let (_d, mut conn) = db();
    let (a, b) = (marker("Fix build", "f1"), marker("fix  BUILD!", "f2"));
    let first = record_turn(&mut conn, &rec_in("1", &[], &a)).unwrap();
    let second = record_turn(&mut conn, &rec_in("2", &[], &b)).unwrap();
    assert_eq!(first.obs_id, second.obs_id);
    assert_eq!(count(&conn, "observations"), 1);
    assert_eq!(
        count(&conn, "summaries"),
        2,
        "summary row stays per session"
    );
    let (n, facts, modified, re): (i64, String, String, String) = conn
        .query_row(
            "SELECT occurrence_count, facts, files_modified, reinforced_at FROM observations",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(n, 2);
    assert!(facts.contains("f1") && facts.contains("f2"), "{facts}");
    assert!(
        modified.contains("f1.rs") && modified.contains("f2.rs"),
        "{modified}"
    );
    assert_eq!(
        re.matches(',').count(),
        0,
        "same-day merge reinforces at most once: {re}"
    );
}

#[test]
fn guard_mismatch_makes_two_rows() {
    let (_d, mut conn) = db();
    let (a, b) = (marker("Port to C++", "f1"), marker("Port to C", "f2"));
    record_turn(&mut conn, &rec_in("1", &[], &a)).unwrap();
    record_turn(&mut conn, &rec_in("2", &[], &b)).unwrap();
    assert_eq!(count(&conn, "observations"), 2);
}

#[test]
fn same_day_replay_does_not_grow_reinforced_at() {
    let (_d, mut conn) = db();
    let a = marker("Fix build", "f1");
    for ch in ["1", "2", "3"] {
        record_turn(&mut conn, &rec_in(ch, &[], &a)).unwrap();
    }
    let (n, re): (i64, String) = conn
        .query_row(
            "SELECT occurrence_count, reinforced_at FROM observations",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(n, 3);
    let len = serde_json::from_str::<Vec<i64>>(&re).unwrap().len();
    assert!(len <= 1, "{re}");
}

fn valid_obs() -> Obs {
    take_obs("SAENGHARNESS_OBS {\"title\":\"Fix x\",\"type\":\"bugfix\",\"summary\":\"Fixed x\",\"files\":[\"src/x.rs\"]}").1
}

#[test]
fn record_missing_marker_with_tools_stores_a_raw_record() {
    let (_d, mut conn) = db();
    let calls = [
        call("Edit", json!({"file_path": "src/x.rs"})),
        call("Edit", json!({"file_path": "src/y.rs"})),
    ];
    let out = record_turn(&mut conn, &rec(&calls, &Obs::Missing)).unwrap();
    assert_eq!(out.marker, "missing");
    assert_eq!(count(&conn, "observations"), 1);
    assert_eq!(count(&conn, "summaries"), 0);
    let (title, narrative, modified): (String, String, String) = conn
        .query_row(
            "SELECT title, narrative, files_modified FROM observations",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(title, "fix the parser");
    assert!(narrative.contains("Tools: Edit x2"), "{narrative}");
    assert!(narrative.contains("all[... 5 chars ...]d"), "{narrative}");
    assert!(narrative.contains("done"), "{narrative}");
    assert!(modified.contains("src/x.rs") && modified.contains("src/y.rs"));
}

#[test]
fn record_chat_only_turn_stores_no_observation() {
    let (_d, mut conn) = db();
    let out = record_turn(&mut conn, &rec(&[], &Obs::Missing)).unwrap();
    assert_eq!((out.marker, out.obs_id), ("skipped", None));
    assert_eq!(count(&conn, "observations"), 0);
    assert_eq!(count(&conn, "summaries"), 0);
    assert_eq!(count(&conn, "user_prompts"), 1);
}

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|i| i.to_string()).collect()
}

#[test]
fn tool_skip_list_and_retrieval_tools() {
    let skip = s(&["TodoWrite", "mcp__a__x"]);
    assert!(is_tool_skipped("todowrite", &skip));
    assert!(is_tool_skipped("MCP__A__X", &skip));
    assert!(
        !is_tool_skipped("x", &skip),
        "bare name does not match a qualified entry"
    );
    assert!(!is_tool_skipped("Edit", &skip));
    for n in [
        "mem_search",
        "outline",
        "unfold",
        "repo-memory__mem_search",
        "mcp__repo-memory__unfold",
    ] {
        assert!(is_tool_skipped(n, &[]), "{n}");
    }
    assert!(!is_tool_skipped("outline_x", &[]));
}

#[test]
fn shell_skip_is_segment_aware() {
    let re = compile_skip_patterns(&s(&[
        "(",
        r"^\s*(ls|cd|pwd|cat|git status|git diff --stat)\b",
    ]));
    assert_eq!(re.len(), 1, "invalid regex ignored");
    assert!(shell_skipped("ls", &re));
    assert!(shell_skipped("ls && pwd", &re));
    assert!(!shell_skipped("cd repo && cargo test", &re));
    assert!(!shell_skipped("cat f | tee out", &re));
    assert!(shell_skipped("ls $(x)", &re), "whole command tested");
    assert!(!shell_skipped("cargo test", &re));
    assert!(!shell_skipped("ls; rm -rf x", &re));
    assert!(shell_skipped("ls \"a;b\"", &re), "separator inside quotes");
    assert!(
        shell_skipped("ls \"a", &re),
        "unbalanced quote: whole command"
    );
    assert!(!shell_skipped("ls", &[]));
    let call = call("run_terminal_command", json!({"command": "pwd"}));
    assert!(call_shell_skipped(&call, &re));
    assert!(!call_shell_skipped(
        &self::call("Edit", json!({"command": "pwd"})),
        &re
    ));
}

#[test]
fn excluded_project_globs() {
    let g = s(&["*/secret/*", "Org/Private*"]);
    assert!(project_excluded(&g, "x", Some("C:\\work\\Secret\\app")));
    assert!(project_excluded(&g, "org/private-repo", None));
    assert!(!project_excluded(&g, "org/public", Some("C:\\work\\app")));
    assert!(!project_excluded(&[], "org/private", None));
}

#[test]
fn private_only_prompt_stores_nothing() {
    let (_d, mut conn) = db();
    let calls = [call("Edit", json!({"file_path": "src/x.rs"}))];
    let obs = valid_obs();
    let mut r = rec(&calls, &obs);
    r.prompt = "<private>my secret</private>";
    let out = record_turn(&mut conn, &r).unwrap();
    assert_eq!((out.marker, out.obs_id), ("skipped", None));
    for t in [
        "sessions",
        "user_prompts",
        "observations",
        "summaries",
        "tool_uses",
    ] {
        assert_eq!(count(&conn, t), 0, "{t}");
    }
    r.prompt = "ok <private>x</private>";
    assert_eq!(record_turn(&mut conn, &r).unwrap().marker, "valid");
}

#[test]
fn record_invalid_marker_with_tools_is_a_raw_record() {
    let (_d, mut conn) = db();
    let calls = [call("Bash", json!({"command": "ls"}))];
    let out = record_turn(&mut conn, &rec(&calls, &Obs::Invalid("x".into()))).unwrap();
    assert_eq!(out.marker, "invalid");
    assert_eq!(count(&conn, "observations"), 1);
}

#[test]
fn clean_bounds_redaction_input_and_still_redacts_the_head() {
    use memory::store::clean;
    let secret = format!("ghp_{}", "b".repeat(36));
    let big = format!("head {secret} {}", "x".repeat(3_000_000));
    let out = clean(&big, 8000);
    assert!(out.chars().count() <= 8000, "{}", out.chars().count());
    assert!(out.contains("[redacted:github-token]") && !out.contains(&secret));
    // char-safe clip on multibyte text
    let thai = "ก".repeat(100);
    assert_eq!(clean(&thai, 10).chars().count(), 10);
}

#[test]
fn clean_keyed_values_follow_the_switch() {
    use memory::store::{clean, set_redact_keyed};
    let text = "DB_PASSWORD=hunter2hunter2 and \"client_secret\": \"abcd1234efgh\"";
    set_redact_keyed(false);
    assert_eq!(clean(text, 8000), text);
    set_redact_keyed(true);
    let on = clean(text, 8000);
    set_redact_keyed(false);
    assert_eq!(
        on,
        "DB_PASSWORD=[redacted:env] and \"client_secret\": \"[redacted:env]\""
    );
}
