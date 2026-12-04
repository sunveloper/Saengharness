//! Loop detectors (`bot::repetition`).
//! A CLI that keeps printing is not necessarily working; the watchdog clocks are in
//! `tests/watch.rs`.

use bot::repetition::{Finding, LoopKind, TOOL_REPEAT, ToolSig, find_loop, tool_signature};
use serde_json::json;

const LINE: &str = "I will now re-check the configuration file to be sure it is right.";

fn read(path: &str, uid: &str) -> ToolSig {
    tool_signature(Some("Read"), &json!({"path": path, "id": uid}))
}

fn text_loop(text: &str) -> Option<Finding> {
    find_loop(text, &[])
}

/// `tools` paired with epoch seconds; `step` spaces the calls.
fn timed(sigs: &[ToolSig], step: f64) -> Vec<(ToolSig, f64)> {
    sigs.iter()
        .enumerate()
        .map(|(i, sig)| (sig.clone(), i as f64 * step))
        .collect()
}

#[test]
fn verbatim_line_repetition_trips() {
    let mut lines = vec!["starting"];
    lines.extend(std::iter::repeat_n(LINE, 12));
    let finding = text_loop(&lines.join("\n")).expect("a loop");
    assert_eq!(finding.kind, LoopKind::Line);
    assert!(finding.count >= 12);
    assert!(finding.sample.contains(LINE));
}

#[test]
fn alternating_output_passes() {
    let other = LINE.replace("configuration", "settings");
    let lines: Vec<&str> = (0..10).flat_map(|_| [LINE, other.as_str()]).collect();
    assert_eq!(text_loop(&lines.join("\n")), None);
}

#[test]
fn near_repetition_with_progress_passes() {
    let text: Vec<String> = (0..60)
        .map(|i| format!("running test {i}/200 in tests/test_long_module_name.py ... ok"))
        .collect();
    assert_eq!(text_loop(&text.join("\n")), None);
}

#[test]
fn short_lines_do_not_count() {
    assert_eq!(text_loop(&vec!["ok"; 50].join("\n")), None);
}

#[test]
fn normal_varied_output_passes() {
    let text: Vec<String> = (0..80)
        .map(|i| format!("line {i}: something different happens here, step {}", i * 7))
        .collect();
    assert_eq!(text_loop(&text.join("\n")), None);
}

#[test]
fn the_same_tool_call_in_a_row_trips_despite_changing_ids() {
    let tools: Vec<ToolSig> = (0..TOOL_REPEAT)
        .map(|i| read("a.py", &format!("id{i}")))
        .collect();
    let finding = find_loop("", &timed(&tools, 1.0)).expect("a loop");
    assert_eq!(finding.kind, LoopKind::Tool);
    assert!(finding.sample.contains("Read"));
    assert_eq!(finding.count, TOOL_REPEAT);
}

#[test]
fn one_call_short_of_the_tool_limit_passes() {
    let tools: Vec<ToolSig> = (0..TOOL_REPEAT - 1)
        .map(|i| read("a.py", &format!("id{i}")))
        .collect();
    assert_eq!(find_loop("", &timed(&tools, 1.0)), None);
}

#[test]
fn varied_tool_calls_pass() {
    let tools: Vec<ToolSig> = (0..20)
        .map(|i| read(&format!("f{i}.py"), &format!("id{i}")))
        .collect();
    assert_eq!(find_loop("", &timed(&tools, 1.0)), None);
}

// Rust-only (owner 2026-11-22, P11): a degenerate tool loop repeats within seconds; calls
// spaced >= 60 s apart are the documented blocking `task_output` wait, not a loop.
#[test]
fn blocking_waits_spaced_minutes_apart_are_not_a_tool_loop() {
    let sig = tool_signature(
        Some("task_output"),
        &json!({"task_id": "bg-1", "wait_seconds": 600}),
    );
    let tools: Vec<ToolSig> = (0..TOOL_REPEAT).map(|_| sig.clone()).collect();
    assert_eq!(find_loop("", &timed(&tools, 600.0)), None);
}

#[test]
fn six_identical_calls_seconds_apart_still_trip() {
    let sig = tool_signature(
        Some("task_output"),
        &json!({"task_id": "bg-1", "wait_seconds": 600}),
    );
    let tools: Vec<ToolSig> = (0..TOOL_REPEAT).map(|_| sig.clone()).collect();
    let finding = find_loop("", &timed(&tools, 10.0)).expect("a loop");
    assert_eq!(finding.kind, LoopKind::Tool);
    assert_eq!(finding.count, TOOL_REPEAT);
}

#[test]
fn a_wide_gap_breaks_the_run() {
    let sig = tool_signature(
        Some("task_output"),
        &json!({"task_id": "bg-1", "wait_seconds": 600}),
    );
    let mut pairs: Vec<(ToolSig, f64)> = (0..5).map(|i| (sig.clone(), i as f64 * 10.0)).collect();
    pairs.push((sig.clone(), 600.0));
    assert_eq!(find_loop("", &pairs), None);
}

#[test]
fn a_block_looping_without_newlines_trips() {
    let block = "Let me think about this again. ";
    let finding = text_loop(&format!("intro {}", block.repeat(12))).expect("a loop");
    assert_eq!(finding.kind, LoopKind::Period);
}

#[test]
fn empty_and_tiny_input() {
    assert_eq!(text_loop(""), None);
    assert_eq!(text_loop("hello"), None);
}

// The signature drops volatile keys at any depth and serializes with sorted keys and no
// ASCII escaping.
#[test]
fn tool_signature_sorts_keys_and_drops_volatile_ones() {
    let sig = tool_signature(
        Some("Edit"),
        &json!({"z": 1, "id": "x", "a": {"uuid": "u", "k": ["ไทย", true, null]}}),
    );
    assert_eq!(
        sig,
        (
            "Edit".to_string(),
            r#"{"a": {"k": ["ไทย", true, null]}, "z": 1}"#.to_string()
        )
    );
    assert_eq!(tool_signature(None, &json!({})).0, "tool");
    assert_eq!(tool_signature(Some(""), &json!({})).0, "tool");
}

// Rust-only: two-line toggles and short bars are not period loops.
#[test]
fn spinners_and_bars_are_not_period_loops() {
    let toggle = "working on it, please wait\nstill working on it, wait\n".repeat(10);
    assert_eq!(text_loop(&toggle), None);
    assert_eq!(text_loop(&"=".repeat(400)), None);
}

// Rust-only: the sample joins lines with " ⏎ " and caps at 120 chars.
#[test]
fn sample_is_joined_and_capped() {
    let block = "alpha one two\nbeta three four\ngamma five six\n";
    let finding = text_loop(&block.repeat(6)).expect("a loop");
    assert_eq!(finding.kind, LoopKind::Period);
    assert_eq!(
        finding.sample,
        "alpha one two ⏎ beta three four ⏎ gamma five six"
    );
    let long = format!("{}\n", "x".repeat(10) + &"long line words ".repeat(20));
    let finding = text_loop(&long.repeat(10)).expect("a loop");
    assert_eq!(finding.sample.chars().count(), 120);
    assert!(finding.sample.ends_with('…'));
}

// ── wiring ─────────────────────────────────────────────────────────

/// End to end through the real runner poll loop: a child printing the same line forever is
/// never silent, so only the loop condition can end it.
#[cfg(windows)]
#[test]
fn a_looping_child_is_killed_and_its_output_delivered() {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use bot::kill_job::JobProcs;
    use bot::runner::{RunEnd, RunLimits, RunSpec, cli_env, run_cli};
    use bot::watch::{Condition, Limits, Snapshots, WatchHooks, epoch_now};
    use common::process::{Program, ProgramInputs};

    let dir = tempfile::tempdir().expect("tempdir");
    // Bounded (~40 s) so a broken guard fails the test instead of hanging it.
    let line = format!(
        "for /L %i in (1,1,40) do @(echo {LINE}& echo {LINE}& echo {LINE}& echo {LINE}& ping -n 2 -w 1000 127.0.0.1 >nul)"
    );
    let spec = RunSpec {
        program: Program::RepoTestCommand(line),
        inputs: ProgramInputs::default(),
        args: Vec::new(),
        cwd: dir.path().to_path_buf(),
        env: cli_env(std::env::vars(), &[], "", false),
        stdin: None,
        job_id: Some("jobloop".to_string()),
        log_tag: String::new(),
        display_name: "TestCLI".to_string(),
        cli_path: "test".to_string(),
        install_hint: None,
        show_tool_consoles: false,
        kill_on_degenerate: false,
        limits: RunLimits {
            poll: Duration::from_millis(200),
            finish_grace: Duration::from_secs(60),
        },
    };
    let limits = Limits {
        repeat_answer_s: 2.0,
        ..Limits::default()
    };
    let board = Arc::new(Snapshots::default());
    let mut hooks = WatchHooks::new(
        limits,
        "TestCLI",
        Some("jobloop"),
        board.clone(),
        epoch_now(),
    );
    let started = Instant::now();
    let out = run_cli(spec, &JobProcs::default(), &mut hooks).expect("run");
    assert!(out.stdout.contains(LINE), "{}", out.stdout);
    assert!(matches!(out.end, RunEnd::Killed(_)), "{:?}", out.end);
    assert!(started.elapsed() < Duration::from_secs(30));
    let trip = hooks.trip().expect("tripped");
    assert_eq!(trip.condition, Condition::RepeatAnswer);
    assert_eq!(trip.finding.as_ref().map(|f| f.kind), Some(LoopKind::Line));
    assert!(board.get("jobloop").is_none(), "unpublished at cleanup");
}
