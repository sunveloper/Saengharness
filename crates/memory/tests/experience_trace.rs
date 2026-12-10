//! `memory::experience::trace` (job trace capture, traces prune and the observer's
//! `observations_from_trace` reader).

use std::fs;
use std::time::{Duration, SystemTime};

use memory::experience::trace::{
    FIELD_MAX_CHARS, OBSERVATIONS_PER_TURN, capture_job_trace, keep_days, last_tool_calls,
    prune_traces, touched_paths, trace_path,
};
use serde_json::{Value, json};
use tempfile::TempDir;

fn write_trace(dir: &TempDir, job: &str, rows: &[Value]) {
    let body: String = rows.iter().map(|r| format!("{r}\n")).collect();
    fs::create_dir_all(dir.path()).unwrap();
    fs::write(trace_path(dir.path(), job), body).unwrap();
}

fn flat_trace() -> Vec<Value> {
    vec![
        json!({"type": "meta", "line": 0, "data": {"json_lines": 3, "source": "logs/job_1.stdout"}}),
        json!({"type": "tool_call", "line": 1, "data": {"type": "tool_call", "toolCallId": "c1", "toolName": "read_files", "input": {"paths": ["a.py"]}}}),
        json!({"type": "tool_result", "line": 2, "data": {"type": "tool_result", "toolCallId": "c1", "toolName": "read_files", "output": "x = 1"}}),
        json!({"type": "tool_call", "line": 3, "data": {"type": "tool_call", "toolCallId": "c2", "toolName": "run_terminal_command", "input": {"command": "ls"}}}),
    ]
}

// ── capture ──

#[test]
fn capture_keeps_json_lines_under_a_meta_header() {
    let dir = TempDir::new().unwrap();
    let log = dir.path().join("job_ab.stdout");
    fs::write(
        &log,
        "{\"type\":\"system\",\"x\":1}\nplain text\n\n{\"y\":2}\r\n{broken\n",
    )
    .unwrap();
    let traces = dir.path().join("traces");
    assert_eq!(capture_job_trace(&traces, "ab", &log).unwrap(), 2);
    let rows: Vec<Value> = fs::read_to_string(trace_path(&traces, "ab"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        rows[0],
        json!({"type": "meta", "line": 0, "data": {"json_lines": 2, "source": "logs/job_ab.stdout"}})
    );
    assert_eq!(
        rows[1],
        json!({"type": "system", "line": 1, "data": {"type": "system", "x": 1}})
    );
    assert_eq!(
        rows[2],
        json!({"type": "event", "line": 4, "data": {"y": 2}})
    );
}

#[test]
fn capture_without_json_writes_nothing() {
    let dir = TempDir::new().unwrap();
    let log = dir.path().join("job_x.stdout");
    fs::write(&log, "just text\n").unwrap();
    let traces = dir.path().join("traces");
    assert_eq!(capture_job_trace(&traces, "x", &log).unwrap(), 0);
    assert!(!trace_path(&traces, "x").exists());
    // A missing log is not an error either.
    assert_eq!(
        capture_job_trace(&traces, "y", &dir.path().join("nope")).unwrap(),
        0
    );
}

// ── prune ──

#[test]
fn prune_drops_only_stale_entries() {
    let dir = TempDir::new().unwrap();
    let now = SystemTime::now();
    let old = dir.path().join("job_old.jsonl");
    let new = dir.path().join("job_new.jsonl");
    fs::write(&old, "{}\n").unwrap();
    fs::write(&new, "{}\n").unwrap();
    fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_modified(now - Duration::from_secs(15 * 86_400))
        .unwrap();
    assert_eq!(prune_traces(dir.path(), 14, now), 1);
    assert!(!old.exists() && new.exists());
    assert_eq!(prune_traces(&dir.path().join("missing"), 14, now), 0);
}

// ── last tool calls ──

#[test]
fn flat_trace_pairs_calls_with_results() {
    let dir = TempDir::new().unwrap();
    write_trace(&dir, "1", &flat_trace());
    let calls = last_tool_calls(dir.path(), "1", OBSERVATIONS_PER_TURN);
    let names: Vec<_> = calls.iter().map(|c| c.tool_name.as_str()).collect();
    assert_eq!(names, ["read_files", "run_terminal_command"]);
    assert_eq!(calls[0].tool_input, json!({"paths": ["a.py"]}));
    assert_eq!(calls[0].tool_response, json!("x = 1"));
    assert_eq!(calls[0].tool_use_id, "c1");
    // A call with no result still counts.
    assert_eq!(calls[1].tool_response, Value::Null);
    assert_eq!(calls[1].tool_use_id, "c2");
}

#[test]
fn claude_content_blocks() {
    let dir = TempDir::new().unwrap();
    write_trace(
        &dir,
        "1",
        &[
            json!({"type": "assistant", "line": 1, "data": {"type": "assistant", "message": {"content": [
                {"type": "text", "text": "reading"},
                {"type": "tool_use", "id": "t1", "name": "Read", "input": {"file_path": "a.py"}}
            ]}}}),
            json!({"type": "user", "line": 2, "data": {"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": [{"type": "text", "text": "x = 1"}]}
            ]}}}),
        ],
    );
    let calls = last_tool_calls(dir.path(), "1", OBSERVATIONS_PER_TURN);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].tool_name, "Read");
    assert_eq!(calls[0].tool_use_id, "t1");
    assert_eq!(calls[0].tool_response, json!("x = 1"));
}

#[test]
fn meta_lines_and_bad_json_are_ignored() {
    let dir = TempDir::new().unwrap();
    write_trace(&dir, "1", &flat_trace());
    let path = trace_path(dir.path(), "1");
    let mut body = fs::read_to_string(&path).unwrap();
    body.push_str("not json at all\n{broken\n\n");
    fs::write(&path, body).unwrap();
    assert_eq!(
        last_tool_calls(dir.path(), "1", OBSERVATIONS_PER_TURN).len(),
        2
    );
}

#[test]
fn field_size_and_count_are_capped() {
    let dir = TempDir::new().unwrap();
    let big = "y".repeat(FIELD_MAX_CHARS * 2);
    let rows: Vec<Value> = (0..OBSERVATIONS_PER_TURN + 5)
        .map(|i| json!({"type": "tool_call", "line": i, "data": {"type": "tool_call", "toolCallId": format!("c{i}"), "toolName": "Bash", "input": {"command": big}}}))
        .collect();
    write_trace(&dir, "1", &rows);
    let calls = last_tool_calls(dir.path(), "1", OBSERVATIONS_PER_TURN);
    assert_eq!(calls.len(), OBSERVATIONS_PER_TURN);
    let encoded = calls[0].tool_input.to_string();
    assert!(encoded.chars().count() <= FIELD_MAX_CHARS + 100);
    assert!(encoded.starts_with("{\"raw\""));
}

#[test]
fn the_newest_calls_of_a_long_turn_are_kept() {
    let dir = TempDir::new().unwrap();
    let rows: Vec<Value> = (0..OBSERVATIONS_PER_TURN + 5)
        .map(|i| json!({"type": "tool_call", "line": i, "data": {"type": "tool_call", "toolCallId": format!("c{i}"), "toolName": "Bash", "input": {"command": i.to_string()}}}))
        .collect();
    write_trace(&dir, "1", &rows);
    let calls = last_tool_calls(dir.path(), "1", OBSERVATIONS_PER_TURN);
    assert_eq!(calls[0].tool_use_id, "c5");
    assert_eq!(
        calls.last().unwrap().tool_use_id,
        format!("c{}", OBSERVATIONS_PER_TURN + 4)
    );
}

#[test]
fn a_missing_trace_is_empty() {
    let dir = TempDir::new().unwrap();
    assert!(last_tool_calls(dir.path(), "nope", OBSERVATIONS_PER_TURN).is_empty());
}

#[test]
fn capture_then_read_round_trip() {
    let dir = TempDir::new().unwrap();
    let log = dir.path().join("job_rt.stdout");
    fs::write(
        &log,
        "{\"type\":\"tool_call\",\"toolCallId\":\"c1\",\"toolName\":\"Bash\",\"input\":{\"command\":\"ls\"}}\n",
    )
    .unwrap();
    let traces = dir.path().join("traces");
    capture_job_trace(&traces, "rt", &log).unwrap();
    let calls = last_tool_calls(&traces, "rt", OBSERVATIONS_PER_TURN);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].tool_input, json!({"command": "ls"}));
}

// ── keep days ──

fn settings(pairs: &[(&str, &str)]) -> common::config::Settings {
    let map: std::collections::HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = TempDir::new().unwrap();
    common::config::load(&dir.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap()
}

#[test]
fn keep_days_reads_the_setting_and_clamps_it() {
    assert_eq!(keep_days(&settings(&[])), 14);
    let set = |v| keep_days(&settings(&[("STORAGE_TRACES_KEEP_DAYS", v)]));
    assert_eq!(set("5"), 5);
    assert_eq!(set("0"), 1);
    assert_eq!(set("99999"), 3650);
}

// ── capture failures ──

#[test]
fn capture_with_an_unreadable_log_is_an_error() {
    let dir = TempDir::new().unwrap();
    // A directory in place of the log: read fails with something other than NotFound.
    let log = dir.path().join("job_d.stdout");
    fs::create_dir(&log).unwrap();
    let err = capture_job_trace(&dir.path().join("traces"), "d", &log).unwrap_err();
    assert_ne!(err.kind(), std::io::ErrorKind::NotFound);
}

fn json_log(dir: &TempDir) -> std::path::PathBuf {
    let log = dir.path().join("job_f.stdout");
    fs::write(&log, "{\"type\":\"system\"}\n").unwrap();
    log
}

#[test]
fn capture_fails_when_the_traces_dir_is_a_file() {
    let dir = TempDir::new().unwrap();
    let log = json_log(&dir);
    let traces = dir.path().join("traces");
    fs::write(&traces, "i am a file").unwrap();
    assert!(capture_job_trace(&traces, "f", &log).is_err());
    assert_eq!(fs::read_to_string(&traces).unwrap(), "i am a file");
}

#[test]
fn capture_fails_when_the_trace_path_is_a_directory() {
    let dir = TempDir::new().unwrap();
    let log = json_log(&dir);
    let traces = dir.path().join("traces");
    fs::create_dir_all(trace_path(&traces, "f")).unwrap();
    assert!(capture_job_trace(&traces, "f", &log).is_err());
    assert!(trace_path(&traces, "f").is_dir());
}

// ── prune edge cases ──

fn age(path: &std::path::Path, now: SystemTime, days: u64) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(now - Duration::from_secs(days * 86_400))
        .unwrap();
}

#[test]
fn prune_with_a_cutoff_before_the_epoch_removes_nothing() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("job_a.jsonl");
    fs::write(&file, "{}\n").unwrap();
    assert_eq!(prune_traces(dir.path(), 14, SystemTime::UNIX_EPOCH), 0);
    assert!(file.exists());
}

#[test]
fn prune_removes_a_stale_directory_with_its_children() {
    let dir = TempDir::new().unwrap();
    let stale = dir.path().join("stale");
    fs::create_dir(&stale).unwrap();
    fs::write(
        stale.join("f.jsonl"),
        "{}
",
    )
    .unwrap();
    let keep = dir.path().join("job_keep.jsonl");
    fs::write(
        &keep, "{}
",
    )
    .unwrap();
    // Not yet 14 days old: nothing goes, the directory's newest child counts too.
    let now = SystemTime::now();
    assert_eq!(prune_traces(dir.path(), 14, now), 0);
    assert!(stale.join("f.jsonl").exists());
    // 20 days on, the directory (own mtime and child) and the file are all past the cutoff.
    let later = now + Duration::from_secs(20 * 86_400);
    assert_eq!(prune_traces(dir.path(), 14, later), 2);
    assert!(!stale.exists() && !keep.exists());
}

#[test]
fn prune_skips_an_entry_whose_mtime_cannot_be_read() {
    let dir = TempDir::new().unwrap();
    let link = dir.path().join("dangling");
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink("missing-target", &link).is_ok();
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_file("missing-target", &link).is_ok();
    if !linked {
        eprintln!("symlink creation not permitted, skipping");
        return;
    }
    let far = SystemTime::now() + Duration::from_secs(400 * 86_400);
    assert_eq!(prune_traces(dir.path(), 1, far), 0);
    assert!(fs::symlink_metadata(&link).is_ok());
}

#[cfg(windows)]
#[test]
fn prune_skips_an_entry_it_cannot_remove() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = TempDir::new().unwrap();
    let now = SystemTime::now();
    let file = dir.path().join("job_locked.jsonl");
    fs::write(&file, "{}\n").unwrap();
    age(&file, now, 30);
    // Held open with no sharing: delete fails with a sharing violation.
    let _lock = fs::File::options()
        .read(true)
        .share_mode(0)
        .open(&file)
        .unwrap();
    assert_eq!(prune_traces(dir.path(), 14, now), 0);
    drop(_lock);
    assert_eq!(prune_traces(dir.path(), 14, now), 1);
    assert!(!file.exists());
}

// ── tool call shapes ──

#[test]
fn rows_without_a_data_object_are_scanned_directly() {
    let dir = TempDir::new().unwrap();
    write_trace(
        &dir,
        "1",
        &[
            json!({"type": "tool_use", "id": "u1", "name": "Edit", "input": {"f": 1}}),
            json!({"type": "tool_result", "tool_use_id": "u1", "content": "done"}),
            json!({"type": "tool_call", "data": 5, "toolCallId": "u2", "toolName": "Bash"}),
        ],
    );
    let calls = last_tool_calls(dir.path(), "1", OBSERVATIONS_PER_TURN);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].tool_name, "Edit");
    assert_eq!(calls[0].tool_response, json!("done"));
    assert_eq!(calls[1].tool_use_id, "u2");
    assert_eq!(calls[1].tool_input, Value::Null);
}

#[test]
fn a_result_without_an_id_or_a_matching_call_attaches_nowhere() {
    let dir = TempDir::new().unwrap();
    write_trace(
        &dir,
        "1",
        &[
            json!({"type": "tool_call", "toolName": "Bash", "input": {}}),
            json!({"type": "tool_result", "output": "orphan"}),
            json!({"type": "tool_result", "toolCallId": "zzz", "output": "other"}),
        ],
    );
    let calls = last_tool_calls(dir.path(), "1", OBSERVATIONS_PER_TURN);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].tool_use_id, "");
    assert_eq!(calls[0].tool_response, Value::Null);
}

#[test]
fn tool_result_falls_back_to_content_and_a_missing_value_is_null() {
    let dir = TempDir::new().unwrap();
    write_trace(
        &dir,
        "1",
        &[
            json!({"type": "tool_call", "toolCallId": "a", "toolName": "T"}),
            json!({"type": "tool_result", "toolCallId": "a", "content": {"k": 1}}),
            json!({"type": "tool_call", "toolCallId": "b", "toolName": "T"}),
            json!({"type": "tool_result", "toolCallId": "b"}),
        ],
    );
    let calls = last_tool_calls(dir.path(), "1", OBSERVATIONS_PER_TURN);
    assert_eq!(calls[0].tool_response, json!({"k": 1}));
    assert_eq!(calls[1].tool_response, Value::Null);
}

#[test]
fn content_block_result_falls_back_to_output_and_flattens_parts() {
    let dir = TempDir::new().unwrap();
    write_trace(
        &dir,
        "1",
        &[
            json!({"type": "assistant", "data": {"message": {"content": [
                {"type": "tool_use", "id": "p", "name": "A", "input": {}},
                {"type": "tool_use", "id": "q", "name": "B", "input": {}},
                "not an object",
                {"type": "image"}
            ]}}}),
            json!({"type": "user", "data": {"message": {"content": [
                {"type": "tool_result", "tool_use_id": "p", "output": "via output"},
                {"type": "tool_result", "tool_use_id": "q", "content": [
                    "plain", {"text": "txt"}, {"content": "inner"}, {"other": 1}, 7, "", {"text": ""}
                ]}
            ]}}}),
        ],
    );
    let calls = last_tool_calls(dir.path(), "1", OBSERVATIONS_PER_TURN);
    assert_eq!(calls[0].tool_response, json!("via output"));
    assert_eq!(calls[1].tool_response, json!("plain\ntxt\ninner"));
}

/// One Edit call per result shape, then which ones still count as touched.
#[test]
fn failed_tool_calls_give_no_file_evidence_per_backend_shape() {
    let edit = |id: &str, path: &str| json!({"type": "tool_call", "toolCallId": id, "toolName": "Edit", "input": {"path": path}});
    let block_use = |id: &str, path: &str| json!({"message": {"content": [{"type": "tool_use", "id": id, "name": "Edit", "input": {"file_path": path}}]}});
    let dir = TempDir::new().unwrap();
    write_trace(
        &dir,
        "1",
        &[
            // claude: block is_error true / false
            block_use("cl_bad", "cl_bad.rs"),
            json!({"message": {"content": [{"type": "tool_result", "tool_use_id": "cl_bad", "is_error": true, "content": "denied"}]}}),
            block_use("cl_ok", "cl_ok.rs"),
            json!({"message": {"content": [{"type": "tool_result", "tool_use_id": "cl_ok", "is_error": false, "content": "ok"}]}}),
            // harness / flat: isError camelCase
            edit("h_bad", "h_bad.rs"),
            json!({"type": "tool_result", "toolCallId": "h_bad", "isError": true, "output": "x"}),
            // ACP: status failed
            edit("acp_bad", "acp_bad.rs"),
            json!({"type": "tool_result", "toolCallId": "acp_bad", "status": "failed", "output": "x"}),
            edit("acp_ok", "acp_ok.rs"),
            json!({"type": "tool_result", "toolCallId": "acp_ok", "status": "completed", "output": "x"}),
            // never attached: unknown = keep
            edit("none", "none.rs"),
            // a command that exited non-zero still ran: keep
            edit("exit", "exit.rs"),
            json!({"type": "tool_result", "toolCallId": "exit", "exit_code": 1, "output": "x"}),
        ],
    );
    let calls = last_tool_calls(dir.path(), "1", OBSERVATIONS_PER_TURN);
    let (_, modified) = touched_paths(&calls);
    assert_eq!(modified, ["cl_ok.rs", "acp_ok.rs", "none.rs", "exit.rs"]);
}

#[test]
fn touched_paths_split_reads_and_writes_and_normalize() {
    let call = |name: &str, input: Value| memory::experience::trace::ToolCall {
        tool_name: name.into(),
        tool_input: input,
        tool_use_id: String::new(),
        tool_response: Value::Null,
        is_error: false,
    };
    let calls = [
        call("read_files", json!({"paths": ["a\\b.py", "c.py"]})),
        call("Read", json!({"file_path": "a/b.py"})),
        call("str_replace", json!({"path": "src//x.rs"})),
        call("Write", json!({"file_path": "y.rs"})),
        call("Bash", json!({"command": "ls"})),
    ];
    let (read, modified) = touched_paths(&calls);
    assert_eq!(read, ["a/b.py", "c.py"]);
    assert_eq!(modified, ["src/x.rs", "y.rs"]);
}
