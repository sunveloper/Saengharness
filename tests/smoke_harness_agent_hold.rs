//! Live smoke S11.184 (docs/smoke-checks.md, docs/harness.md#background-tasks): the real
//! `saengharness harness run` binary against a local provider that answers the parent and its child
//! from two scripts (a request whose user messages hold `CHILD-TASK` is the child's). The parent
//! starts a real background child harness, then answers at once; the harness holds that answer
//! with a note naming the child, the parent waits with `task_output`, gets the child's result
//! (the child ran a 3 s command, so it was not killed), and only then ends the turn.
//! Run: `cargo test --test all smoke_harness_agent_hold:: -- --ignored --nocapture`.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::{Value, json};

use crate::smoke_harness_background::{call, tool_result};

type Bodies = Arc<Mutex<Vec<Value>>>;

/// Serves the parent's and the child's steps from their own queues; returns (base, parent bodies,
/// child bodies).
fn routed_provider(parent: Vec<Value>, child: Vec<Value>) -> (String, Bodies, Bodies) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let (parent_bodies, child_bodies): (Bodies, Bodies) = Default::default();
    let (pb, cb) = (parent_bodies.clone(), child_bodies.clone());
    let queues = Arc::new(Mutex::new((VecDeque::from(parent), VecDeque::from(child))));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (queues, pb, cb) = (queues.clone(), pb.clone(), cb.clone());
            // One thread per request: the parent's task_output wait overlaps the child's calls.
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':')
                        && k.eq_ignore_ascii_case("content-length")
                    {
                        length = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; length];
                if reader.read_exact(&mut body).is_err() {
                    return;
                }
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                // User messages only: the parent's history holds the marker in its tool call.
                let is_child = body["messages"].as_array().is_some_and(|ms| {
                    ms.iter().any(|m| {
                        m["role"] == "user" && m["content"].to_string().contains("CHILD-TASK")
                    })
                });
                let step = {
                    let mut q = queues.lock().unwrap();
                    let queue = if is_child { &mut q.1 } else { &mut q.0 };
                    queue
                        .pop_front()
                        .unwrap_or(json!({"content": "out of steps"}))
                };
                (if is_child { cb } else { pb }).lock().unwrap().push(body);
                let (delta, finish) = match step.get("tool_calls") {
                    Some(calls) => (json!({"tool_calls": calls}), "tool_calls"),
                    None => (step, "stop"),
                };
                let chunk = |d: &Value, f: Option<&str>| {
                    let c = json!({"id": "r", "choices": [{"index": 0, "delta": d, "finish_reason": f}]});
                    format!("data: {c}\n\n")
                };
                let usage = json!({"id": "r", "choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 3}});
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{}{}data: {usage}\n\ndata: [DONE]\n\n",
                    chunk(&delta, None),
                    chunk(&json!({}), Some(finish)),
                );
                let _ = stream.write_all(response.as_bytes());
            });
        }
    });
    (base, parent_bodies, child_bodies)
}

#[test]
#[ignore = "live: real saengharness binary + a child harness + Git Bash; run with --ignored"]
fn a_final_answer_waits_for_the_running_background_agent() {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    let session = tmp.path().join("session");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    let (base, parent, child) = routed_provider(
        vec![
            // 1. Start the child in the background.
            json!({"tool_calls": [call("p1", "agent", json!({"description": "slow job", "prompt": "CHILD-TASK: run the slow command", "name": "w1", "run_in_background": true}))]}),
            // 2. Answer at once (the bug: the turn ended here and killed the child).
            json!({"content": "EARLY-ANSWER"}),
            // 3. After the hold note: wait for the child.
            json!({"tool_calls": [call("p2", "task_output", json!({"task_id": "bg-1", "wait_seconds": 60}))]}),
            json!({"content": "PARENT-DONE"}),
        ],
        vec![
            json!({"tool_calls": [call("c1", "run_terminal_command", json!({"command": "sleep 3; echo slept", "timeout_seconds": 30}))]}),
            json!({"content": "CHILD-DONE"}),
        ],
    );
    let started = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "lead",
            "--session-dir",
            &session.to_string_lossy(),
            "--cwd",
            &work.to_string_lossy(),
            "--model",
            "scripted-model",
            "--prompt",
            "start a slow sub-agent",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .env_remove("SAENGHARNESS_AGENT_PROFILES")
        .env_remove("SAENGHARNESS_AGENT_PARENT_TREE")
        .env_remove("SAENGHARNESS_UNLOCKED_TOOLS")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let ms = started.elapsed().as_millis();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("PARENT-DONE"), "{stdout}");

    let parent = parent.lock().unwrap().clone();
    assert_eq!(parent.len(), 4, "the early answer did not end the turn");
    let started_child = tool_result(&parent, "p1");
    assert_eq!(started_child["status"], "running", "{started_child}");
    // The 3rd parent request carries the hold note naming the child.
    let note = parent[2]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .map(|m| m["content"].to_string())
        .unwrap();
    assert!(note.contains("w1 (bg-1)"), "{note}");
    assert!(note.contains("task_output"), "{note}");
    // The child finished its slow command instead of being killed.
    let report = tool_result(&parent, "p2");
    assert_eq!(report["status"], "completed", "{report}");
    assert_eq!(report["result"], "CHILD-DONE", "{report}");
    let child = child.lock().unwrap().clone();
    assert_eq!(child.len(), 2, "{child:#?}");
    let slept = tool_result(&child, "c1");
    assert!(slept.to_string().contains("slept"), "{slept}");
    println!("agent hold: 1 held answer, child completed after its 3 s command: {ms} ms");
}
