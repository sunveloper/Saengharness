//! Live smoke (docs/cc-api.md#routes, docs/llm.md#recovery; owner 2026-10-31): a sub agent died with
//! `Agent run error: upstream: error decoding response body` because the cc-api's mid-stream error
//! chunk had `type: api_error`, which the harness does not retry. The real `cc_api::routes` on a
//! loopback port sit in front of a raw TCP stub upstream whose first streamed answer is cut after
//! one event (no terminating chunk); the second is a full answer. A real `saengharness harness run`
//! points at the endpoint: it must retry past the cut and finish with the second answer.
//! Unverified here: the real Anthropic endpoint (stub upstream), the bot boot wiring.
//! Run: `cargo test --test all smoke_cc_api_cut_stream:: -- --ignored --nocapture`.

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bot::cc_api::{self, AccountDir, Api, Refusal};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct FixedDir(String);

impl AccountDir for FixedDir {
    fn dir(&self, _thread: Option<u64>) -> Result<String, Refusal> {
        Ok(self.0.clone())
    }
}

/// Reads one HTTP request (headers + Content-Length body) off the socket.
pub(crate) async fn read_request(socket: &mut tokio::net::TcpStream) -> bool {
    let mut data = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let Ok(n) = socket.read(&mut buf).await else {
            return false;
        };
        if n == 0 {
            return false;
        }
        data.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&data).into_owned();
        if let Some(end) = text.find("\r\n\r\n") {
            let length = text[..end]
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if data.len() >= end + 4 + length {
                return true;
            }
        }
    }
}

pub(crate) fn sse(events: &[serde_json::Value]) -> String {
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect()
}

/// Answer 1 is cut after `message_start`; every later answer is complete.
async fn stub_upstream(hits: Arc<AtomicUsize>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let hits = hits.clone();
            tokio::spawn(async move {
                if !read_request(&mut socket).await {
                    return;
                }
                let nth = hits.fetch_add(1, Ordering::SeqCst) + 1;
                let start = json!({"type": "message_start", "message": {"id": "m", "model": "claude-sonnet-5-5", "usage": {"input_tokens": 5}}});
                let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
                let body = if nth == 1 {
                    sse(&[start])
                } else {
                    sse(&[
                        start,
                        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "RECOVERED-AFTER-CUT"}}),
                        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 4}}),
                        json!({"type": "message_stop"}),
                    ])
                };
                let mut reply = format!("{head}{:x}\r\n{body}\r\n", body.len());
                if nth > 1 {
                    reply.push_str("0\r\n\r\n"); // the terminating chunk: only the cut answer lacks it
                }
                // silent-ok: a failed write only means the client is gone
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.flush().await;
            });
        }
    });
    format!("http://{addr}/v1/messages")
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real cc-api routes + real saengharness harness run on a stub upstream; run with --ignored"]
async fn a_stream_cut_midway_is_retried_by_a_real_harness_turn() {
    let hits = Arc::new(AtomicUsize::new(0));
    let upstream = stub_upstream(hits.clone()).await;
    let account = tempfile::tempdir().unwrap();
    let dir = account.path().to_string_lossy().into_owned();
    std::fs::write(
        cc_api::token::path(&dir),
        json!({"claudeAiOauth": {"accessToken": "sk-ant-oat01-smoke", "refreshToken": "",
            "expiresAt": 4_102_444_800_000_i64}})
        .to_string(),
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let api =
        Api::new(Arc::new(FixedDir(dir)), port, reqwest::Client::new()).with_upstream(upstream);
    tokio::spawn(async move {
        // silent-ok: serves until the test process exits
        let _ = axum::serve(listener, cc_api::routes(Arc::new(api))).await;
    });

    // The raw HTTP endpoint: the cut turn carries the retryable error type.
    let text = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .json(&json!({"model": "claude-sonnet-5-5", "stream": true,
            "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    println!("endpoint after a cut: {}", text.replace('\n', " "));
    assert!(text.contains(r#""type":"upstream_error""#), "{text}");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    hits.store(0, Ordering::SeqCst);
    // Let the next upstream answer be the cut one again: the harness must live through it.
    let cwd = tempfile::tempdir().unwrap();
    let work = cwd.path().to_string_lossy().into_owned();
    let base = format!("http://127.0.0.1:{port}/v1");
    let started = std::time::Instant::now();
    let out = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_saengharness"))
            .args([
                "harness",
                "run",
                "--headless",
                "--json",
                "--session-id",
                "cut",
                "--session-dir",
                work.as_str(),
                "--cwd",
                work.as_str(),
                "--model",
                "claude-sonnet-5-5",
                "--prompt",
                "say hi",
            ])
            .envs(bot::harness::profile_env(&base, Some("x"), None))
            .env("HARNESS_LOG_LEVEL", "info")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    println!(
        "harness run: exit {:?}, {} upstream calls, {} ms",
        out.status.code(),
        hits.load(Ordering::SeqCst),
        started.elapsed().as_millis()
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(stdout.contains("RECOVERED-AFTER-CUT"), "{stdout}\n{stderr}");
    assert_eq!(hits.load(Ordering::SeqCst), 2, "one cut, one retry");
}
