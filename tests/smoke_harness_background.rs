//! Live smoke S11.1 (docs/smoke-checks.md, docs/harness.md#background-tasks): the real
//! `saengharness harness run` binary against a local scripted OpenAI-compatible provider. Step 1
//! starts `echo up; sleep 2; echo done` and a late writer in the background, step 2 waits on the
//! first with `task_output`, step 3 answers. The late writer would create `marker.txt` after 4 s;
//! the harness exit kills it, so the file never appears.
//! Run: `cargo test --test all smoke_harness_background:: -- --ignored --nocapture`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Serves `steps` in order (one per request): a step is tool calls, final text,
/// `{"deltas": [..]}` streamed as one SSE chunk each, or `{"status": 503, "body": ".."}` sent
/// as that plain HTTP error (a provider outage).
pub(crate) fn scripted_provider(steps: Vec<Value>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let seen = bodies.clone();
    std::thread::spawn(move || {
        let mut steps = steps.into_iter();
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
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
                continue;
            }
            seen.lock()
                .unwrap()
                .push(serde_json::from_slice(&body).unwrap_or(Value::Null));
            let step = steps.next().unwrap_or(json!({"content": "out of steps"}));
            if let Some(status) = step.get("status").and_then(Value::as_u64) {
                let body = step["body"].as_str().unwrap_or_default();
                let response = format!(
                    "HTTP/1.1 {status} Error\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                continue;
            }
            let (deltas, finish) = match (step.get("tool_calls"), step.get("deltas")) {
                (Some(calls), _) => (vec![json!({"tool_calls": calls})], "tool_calls"),
                (None, Some(Value::Array(deltas))) => (deltas.clone(), "stop"),
                (None, _) => (vec![step], "stop"),
            };
            let chunk = |d: Value, f: Option<&str>| {
                let c =
                    json!({"id": "r", "choices": [{"index": 0, "delta": d, "finish_reason": f}]});
                format!("data: {c}\n\n")
            };
            let usage = json!({"id": "r", "choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 3}});
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{}{}data: {usage}\n\ndata: [DONE]\n\n",
                deltas
                    .into_iter()
                    .map(|d| chunk(d, None))
                    .collect::<String>(),
                chunk(json!({}), Some(finish)),
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    (base, bodies)
}

pub(crate) fn call(id: &str, name: &str, args: Value) -> Value {
    json!({"index": 0, "id": id, "type": "function",
           "function": {"name": name, "arguments": args.to_string()}})
}

/// The tool result text the harness sent back for `call_id`.
pub(crate) fn tool_result(bodies: &[Value], call_id: &str) -> Value {
    bodies
        .iter()
        .flat_map(|b| b["messages"].as_array().cloned().unwrap_or_default())
        .find(|m| m["role"] == "tool" && m["tool_call_id"] == call_id)
        .and_then(|m| m["content"].as_str().map(str::to_string))
        .map(|s| serde_json::from_str(&s).unwrap_or(Value::String(s)))
        .unwrap_or_else(|| panic!("no tool result for {call_id}: {bodies:#?}"))
}

#[test]
#[ignore = "live: real saengharness binary + Git Bash; run with --ignored"]
fn background_tasks_run_report_and_die_with_the_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let late = "sleep 10; echo late > marker.txt";
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [
            call("c1", "run_terminal_command", json!({"command": "echo up; sleep 2; echo done", "process_type": "BACKGROUND"})),
        ]}),
        json!({"tool_calls": [
            call("c2", "run_terminal_command", json!({"command": late, "process_type": "BACKGROUND"})),
        ]}),
        json!({"tool_calls": [call("c3", "task_output", json!({"task_id": "bg-1", "wait_seconds": 20}))]}),
        json!({"content": "BACKGROUND-OK"}),
    ]);
    let dir = tmp.path().to_string_lossy().into_owned();
    let started = Instant::now();
    let child = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "bg1",
            "--session-dir",
            dir.as_str(),
            "--cwd",
            dir.as_str(),
            "--prompt",
            "run the background steps",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut child = child;
    child.wait().unwrap();
    let exit_ms = started.elapsed().as_millis();
    let out = child.wait_with_output().unwrap();
    let ms = started.elapsed().as_millis();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("BACKGROUND-OK"), "{stdout}");
    // Exit, not pipe close: an MSYS grandchild (`sleep` under the killed subshell) has a Windows
    // parent outside the walked tree, survives the tree kill and holds the inherited pipes until
    // it ends. Under the bot the run's Job Object kills it with the turn (docs/runner.md).
    assert!(
        exit_ms < 8000,
        "harness exit waited on a killed task: {exit_ms} ms"
    );

    let bodies = bodies.lock().unwrap().clone();
    let first = tool_result(&bodies, "c1");
    assert_eq!(first["taskId"], "bg-1", "{first}");
    // Feedback theme 20's S line (docs/llm-feedback-triage.md, 2026-11-24): the start message the
    // model received names the `schtasks` escape for a run longer than the turn.
    assert_eq!(
        first["message"],
        harness::tools::terminal::BACKGROUND_STARTED,
        "{first}"
    );
    assert!(
        first["message"]
            .as_str()
            .unwrap()
            .contains("schtasks /create"),
        "{first}"
    );
    assert_eq!(tool_result(&bodies, "c2")["taskId"], "bg-2");
    let done = tool_result(&bodies, "c3");
    assert_eq!(done["status"], "exited", "{done}");
    assert_eq!(done["exitCode"], 0);
    assert_eq!(done["stdout"], "up\ndone\n");
    let names: Vec<&str> = bodies[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["function"]["name"].as_str())
        .collect();
    assert!(
        names.contains(&"task_output") && !names.contains(&"task_stop"),
        "{names:?}"
    );

    // The late writer was still sleeping when the turn ended: the exit must have killed it.
    std::thread::sleep(Duration::from_secs(12));
    assert!(
        !tmp.path().join("marker.txt").exists(),
        "background task outlived the turn"
    );
    println!("exit {exit_ms} ms, pipes closed {ms} ms; task_output {done}");
}
