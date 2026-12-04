//! Live smoke S11.10 (docs/smoke-checks.md, docs/harness.md#tools): the real
//! `saengharness harness run` binary against a local scripted OpenAI-compatible provider. The model
//! calls `glob` with a misspelled key (`max_result`): the harness runs nothing, the next request
//! carries the `Unrecognized key` note with the accepted keys; the corrected call then runs.
//! S11.26 (owner 2026-10-30): the keys models really sent in live jobs (`read_files` + `cwd`,
//! `task_output` + `taskId`, `code_search` + `path`/`context`/`flag`, `str_replace` +
//! `instructions`, `write_todos` + boolean `status`) all run on the first try: each call gets a
//! tool result, no `Invalid parameters` note.
//! S11.x (owner 2026-10-31): the broken shapes sub agents really sent -- `str_replace` with a string
//! `replacements` holding leaked tool-call markup and a top-level `newString`, `read_files` with
//! top-level `offset`/`limit` -- edit and read on the first try.
//! Run: `cargo test --test all smoke_harness_strict_keys:: -- --ignored --nocapture`.

use std::process::{Command, Stdio};

use serde_json::json;

use crate::smoke_harness_background::{call, scripted_provider, tool_result};

#[test]
#[ignore = "live: real saengharness binary on a scripted provider; run with --ignored"]
fn a_misspelled_key_comes_back_as_an_error_and_the_retry_runs() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("a.txt"), "x").unwrap();
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("k1", "glob", json!({"pattern": "*.txt", "max_result": 5}))]}),
        json!({"tool_calls": [call("k2", "glob", json!({"pattern": "*.txt", "max_results": 5}))]}),
        json!({"content": "KEYS-OK"}),
    ]);
    let dir = tmp.path().to_string_lossy().into_owned();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "strict",
            "--session-dir",
            dir.as_str(),
            "--cwd",
            dir.as_str(),
            "--model",
            "scripted-model",
            "--prompt",
            "list the txt files",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("KEYS-OK"), "{stdout}");
    assert!(
        stdout.contains(r#"Unrecognized key: \"max_result\""#),
        "{stdout}"
    );

    let bodies = bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 3, "{bodies:#?}");
    let note = bodies[1]["messages"].to_string();
    assert!(
        note.contains("Unrecognized key") && note.contains("Accepted keys: pattern,"),
        "{note}"
    );
    assert!(
        !note.contains(r#""tool_call_id":"k1""#),
        "rejected call got a result: {note}"
    );
    let listed = tool_result(&bodies, "k2").to_string();
    assert!(listed.contains("a.txt"), "{listed}");
    println!("strict keys: note sent, retry listed {listed}");
}

#[test]
#[ignore = "live: real saengharness binary on a scripted provider; run with --ignored"]
fn the_keys_models_really_sent_run_on_the_first_try() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("sub")).unwrap();
    std::fs::write(
        tmp.path().join("sub").join("a.txt"),
        "needle one
",
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("b.txt"),
        "old
",
    )
    .unwrap();
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("a1", "read_files", json!({"cwd": "sub", "paths": ["a.txt"]}))]}),
        json!({"tool_calls": [call("a2", "task_output", json!({"taskId": "bg-none"}))]}),
        json!({"tool_calls": [call("a3", "code_search",
            json!({"pattern": "needle", "path": "sub", "context": 1, "flag": "-i"}))]}),
        json!({"tool_calls": [call("a4", "str_replace", json!({"path": "b.txt",
            "instructions": "swap", "replacements": [{"oldString": "old", "newString": "new"}]}))]}),
        json!({"tool_calls": [call("a5", "write_todos",
            json!({"todos": [{"task": "x", "status": false}]}))]}),
        json!({"content": "ALIASES-OK"}),
    ]);
    let dir = tmp.path().to_string_lossy().into_owned();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "aliases",
            "--session-dir",
            dir.as_str(),
            "--cwd",
            dir.as_str(),
            "--model",
            "scripted-model",
            "--prompt",
            "use the tools",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("ALIASES-OK"), "{stdout}");
    assert!(!stdout.contains("Invalid parameters"), "{stdout}");
    let bodies = bodies.lock().unwrap().clone();
    let read = tool_result(&bodies, "a1").to_string();
    assert!(read.contains("needle one"), "{read}");
    let task = tool_result(&bodies, "a2").to_string();
    assert!(task.contains("No background task"), "{task}");
    let found = tool_result(&bodies, "a3").to_string();
    assert!(found.contains("needle one"), "{found}");
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("b.txt")).unwrap(),
        "new
"
    );
    let todos = tool_result(&bodies, "a5").to_string();
    assert!(todos.contains("Todos written"), "{todos}");
    println!(
        "aliases: 5 calls ran on the first try ({} requests)",
        bodies.len()
    );
}

#[test]
#[ignore = "live: real saengharness binary on a scripted provider; run with --ignored"]
fn the_broken_edit_and_read_shapes_sub_agents_sent_run_on_the_first_try() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("one.rs"),
        "struct S {\n    /// old text\n    refuse_backend: Mutex<bool>,\n}\n",
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("two.md"),
        "| a |\nafter the worker exits the name is gone; <0.01 s | 2026-10-30\n| z |\n",
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("three.rs"),
        "fn t() {\n    assert_eq!(x, json!(\"plain\ntail\n",
    )
    .unwrap();
    let window: String = (1..=40).map(|n| format!("row {n}\n")).collect();
    std::fs::write(tmp.path().join("win.txt"), window).unwrap();
    let shape3 = r##"[{"oldString">    assert_eq!(x, json!(\"plain\n","newString":"    assert_eq!(x, json!(\"plain\"));\n}\n"}]"##;
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("s1", "str_replace", json!({"path": "one.rs",
            "replacements": "[{\"oldString\">    /// old text\n    refuse_backend: Mutex<bool>,\n}",
            "newString": "    /// new text\n    refuse_backend: Mutex<bool>,\n    extra: u8,\n}"}))]}),
        json!({"tool_calls": [call("s2", "str_replace", json!({"path": "two.md",
            "replacements": "\n<parameter name=\"oldString\">after the worker exits the name is gone; <0.01 s | 2026-10-30\n",
            "newString": "after the worker exits the name is gone; new row\n"}))]}),
        json!({"tool_calls": [call("s3", "str_replace",
            json!({"path": "three.rs", "replacements": shape3}))]}),
        json!({"tool_calls": [call("r1", "read_files",
            json!({"paths": ["win.txt"], "offset": 10, "limit": 3, "cwd": ""}))]}),
        json!({"tool_calls": [call("r2", "read_files", json!({"paths": ["win.txt"], "limit": 2}))]}),
        json!({"tool_calls": [call("r3", "read_files",
            json!({"paths": ["win.txt", "one.rs"], "offset": 1, "limit": 2}))]}),
        json!({"content": "SHAPES-OK"}),
    ]);
    let dir = tmp.path().to_string_lossy().into_owned();
    let started = std::time::Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "shapes",
            "--session-dir",
            dir.as_str(),
            "--cwd",
            dir.as_str(),
            "--model",
            "scripted-model",
            "--prompt",
            "edit and read",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .env("HARNESS_LOG_LEVEL", "info")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("SHAPES-OK"), "{stdout}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.matches("recovered a string replacements").count() >= 3,
        "{stderr}"
    );
    let read = |name: &str| std::fs::read_to_string(tmp.path().join(name)).unwrap();
    assert_eq!(
        read("one.rs"),
        "struct S {\n    /// new text\n    refuse_backend: Mutex<bool>,\n    extra: u8,\n}\n"
    );
    assert_eq!(
        read("two.md"),
        "| a |\nafter the worker exits the name is gone; new row\n| z |\n"
    );
    assert_eq!(
        read("three.rs"),
        "fn t() {\n    assert_eq!(x, json!(\"plain\"));\n}\ntail\n"
    );
    let bodies = bodies.lock().unwrap().clone();
    for id in ["s1", "s2", "s3"] {
        let result = tool_result(&bodies, id).to_string();
        assert!(result.contains("applied successfully"), "{id}: {result}");
    }
    let first = tool_result(&bodies, "r1").to_string();
    assert!(
        first.contains("row 10") && first.contains("row 12"),
        "{first}"
    );
    assert!(
        !first.contains("row 13") && !first.contains("row 9\n"),
        "{first}"
    );
    let second = tool_result(&bodies, "r2").to_string();
    assert!(
        second.contains("row 2") && !second.contains("row 3\n"),
        "{second}"
    );
    // Several paths: the error note names the fix, no tool result for the call.
    let note = bodies.last().unwrap()["messages"].to_string();
    assert!(
        note.contains("offset/limit go inside each paths entry"),
        "{note}"
    );
    println!(
        "shapes: 3 str_replace + 2 read_files ran on the first try, 1 multi-path window refused ({} requests, {} ms)",
        bodies.len(),
        started.elapsed().as_millis()
    );
}
