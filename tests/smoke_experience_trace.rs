//! Live smoke S11.48: `memory::experience::trace` on real files. A stdout log with JSON and
//! noise lines is captured into a job trace, the tool calls are read back, and a stale trace
//! (mtime aged on disk) is pruned while a fresh one stays. Temp dir only.
//! Run: `cargo test --test all smoke_experience_trace:: -- --ignored --nocapture`.

use std::fs;
use std::time::{Duration, SystemTime};

use memory::experience::trace::{
    OBSERVATIONS_PER_TURN, capture_job_trace, last_tool_calls, prune_traces, trace_path,
};

#[test]
#[ignore = "live: real files; run with --ignored"]
fn a_captured_trace_reads_back_and_a_stale_one_is_pruned() {
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("job_s1.stdout");
    let lines = [
        r#"{"type":"tool_call","toolCallId":"c1","toolName":"Bash","input":{"command":"ls"}}"#,
        "plain noise",
        r#"{"type":"tool_result","toolCallId":"c1","output":[{"text":"a.py"},"b.py"]}"#,
        r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t2","name":"Read","input":{"file_path":"a.py"}}]}}"#,
    ];
    fs::write(&log, lines.join("\n")).unwrap();
    let traces = tmp.path().join("traces");

    let written = capture_job_trace(&traces, "s1", &log).unwrap();
    let calls = last_tool_calls(&traces, "s1", OBSERVATIONS_PER_TURN);
    println!("written={written} calls={calls:?}");
    assert_eq!(written, 3);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].tool_name, "Bash");
    assert_eq!(calls[0].tool_response, serde_json::json!("a.py\nb.py"));
    assert_eq!(calls[1].tool_name, "Read");

    let fresh = trace_path(&traces, "fresh");
    fs::write(&fresh, "{}\n").unwrap();
    let now = SystemTime::now();
    fs::File::options()
        .write(true)
        .open(trace_path(&traces, "s1"))
        .unwrap()
        .set_modified(now - Duration::from_secs(30 * 86_400))
        .unwrap();
    assert_eq!(prune_traces(&traces, 14, now), 1);
    assert!(!trace_path(&traces, "s1").exists() && fresh.exists());
}
