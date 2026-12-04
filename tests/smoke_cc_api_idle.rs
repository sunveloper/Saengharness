//! Live smoke (docs/cc-api.md#keepalive; job 79723017, 2026-11-05): an Opus `max` turn still
//! sending keepalives was cut at 600.007 s by cc-api's whole-request upstream `.timeout(600 s)`
//! (`upstream: error decoding response body`). The upstream limit is idle time now
//! (`cc_api::UPSTREAM_IDLE`). The real `cc_api::routes` on a loopback port, idle shortened to 1 s,
//! sit in front of a raw TCP stub upstream that beats a `ping` every 200 ms for 4 s (4 idle
//! windows) and then answers. A real `saengharness harness run` must finish with that answer on one
//! upstream call; a second stub that goes silent must end as a retryable `upstream_error` after 1 s.
//! Unverified here: the real Anthropic endpoint and a real 10-minute turn (stub upstream, short idle).
//! Run: `cargo test --test all smoke_cc_api_idle:: -- --ignored --nocapture`.

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bot::cc_api::{self, AccountDir, Api, Refusal};
use serde_json::json;
use tokio::io::AsyncWriteExt;

use crate::smoke_cc_api_cut_stream::{read_request, sse};

struct FixedDir(String);

impl AccountDir for FixedDir {
    fn dir(&self, _thread: Option<u64>) -> Result<String, Refusal> {
        Ok(self.0.clone())
    }
}

fn chunk(body: &str) -> String {
    format!("{:x}\r\n{body}\r\n", body.len())
}

/// `message_start`, a `ping` every `beat` for `beats` beats, then the answer (`finish`) or silence.
async fn stub_upstream(
    hits: Arc<AtomicUsize>,
    beats: usize,
    beat: Duration,
    finish: bool,
) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let hits = hits.clone();
            tokio::spawn(async move {
                if !read_request(&mut socket).await {
                    return;
                }
                hits.fetch_add(1, Ordering::SeqCst);
                let start = sse(&[json!({"type": "message_start", "message": {"id": "m",
                    "model": "claude-sonnet-5-5", "usage": {"input_tokens": 5}}})]);
                let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
                // silent-ok: a failed write only means the client is gone
                let _ = socket
                    .write_all(format!("{head}{}", chunk(&start)).as_bytes())
                    .await;
                for _ in 0..beats {
                    tokio::time::sleep(beat).await;
                    let ping = chunk(&sse(&[json!({"type": "ping"})]));
                    if socket.write_all(ping.as_bytes()).await.is_err() {
                        return;
                    }
                }
                if !finish {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    return;
                }
                let tail = sse(&[
                    json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                    json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "LONG-TURN-DONE"}}),
                    json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 4}}),
                    json!({"type": "message_stop"}),
                ]);
                // silent-ok: a failed write only means the client is gone
                let _ = socket
                    .write_all(format!("{}0\r\n\r\n", chunk(&tail)).as_bytes())
                    .await;
            });
        }
    });
    format!("http://{addr}/v1/messages")
}

/// Serves real `cc_api::routes` with a 1 s idle window; returns the port.
async fn serve(upstream: String, account: &tempfile::TempDir) -> u16 {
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
    let api = Api::new(Arc::new(FixedDir(dir)), port, reqwest::Client::new())
        .with_upstream(upstream)
        .with_idle(Duration::from_secs(1));
    tokio::spawn(async move {
        // silent-ok: serves until the test process exits
        let _ = axum::serve(listener, cc_api::routes(Arc::new(api))).await;
    });
    port
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real cc-api routes + real saengharness harness run on a stub upstream; run with --ignored"]
async fn a_turn_longer_than_the_idle_window_finishes_while_it_keeps_beating() {
    let account = tempfile::tempdir().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let beating = stub_upstream(hits.clone(), 20, Duration::from_millis(200), true).await;
    let port = serve(beating, &account).await;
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
                "idle",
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
    let elapsed = started.elapsed();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    println!(
        "harness run: exit {:?}, {} upstream call(s), {} ms (idle window 1000 ms)",
        out.status.code(),
        hits.load(Ordering::SeqCst),
        elapsed.as_millis()
    );
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(stdout.contains("LONG-TURN-DONE"), "{stdout}\n{stderr}");
    assert_eq!(hits.load(Ordering::SeqCst), 1, "no cut, no retry");
    assert!(
        elapsed >= Duration::from_secs(4),
        "the turn outlived 4 idle windows"
    );

    // Control: a stalled upstream ends as a retryable upstream_error after the idle window.
    let silent = stub_upstream(
        Arc::new(AtomicUsize::new(0)),
        1,
        Duration::from_millis(200),
        false,
    )
    .await;
    let port = serve(silent, &account).await;
    let started = std::time::Instant::now();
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
    println!(
        "stalled upstream: {} ms, {}",
        started.elapsed().as_millis(),
        text.lines()
            .find(|l| l.contains("upstream_error"))
            .unwrap_or("-")
    );
    assert!(text.contains(r#""type":"upstream_error""#), "{text}");
    assert!(text.contains("no data from upstream for 1 s"), "{text}");
    assert!(started.elapsed() < Duration::from_secs(5));
}
