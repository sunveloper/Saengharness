//! Live smoke (docs/cc-api.md#keepalive, docs/llm.md; jobs 9b62a48a / 17231091, 2026-11-04): Opus
//! 5.5 at effort `max` thinks with `display: omitted`. Upstream then sends one `ping` and, every
//! 1-2 s, an empty `thinking_delta` carrying only `estimated_tokens`. cc-api translated neither, so
//! the harness saw minutes of silence and its idle guard (280 s) cut healthy calls:
//! `Connection timed out: no data was received from the model provider for 280 seconds`.
//! 1. The real `cc_api::routes` before a raw TCP stub upstream with a 5 s gap before the answer;
//!    a real `saengharness harness run` with `LLM_IDLE_TIMEOUT_SECONDS=2`:
//!    - gap of Anthropic `ping`s every second: forwarded, the turn finishes;
//!    - gap of empty thinking beats every second (the Opus shape): keepalives, the turn finishes;
//!    - control, a silent gap: nothing is sent, the idle guard trips.
//! 2. The real Anthropic endpoint (live account, one subscription turn, Opus `max`): the client of
//!    cc-api never waits 30 s for a frame. Prints every frame's time. Before the fix: one ping at
//!    1.2 s, then 118.9 s of silence.
//!
//! Unverified here: a real Discord job (bot boot wiring is the same `routes`).
//! Run: `cargo test --test all smoke_cc_api_keepalive:: -- --ignored --nocapture`.

use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use bot::cc_api::{self, Api};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use crate::smoke_cc_api::{FixedDir, live_account_dir};
use crate::smoke_cc_api_cut_stream::{read_request, sse};

/// What the stub upstream sends during its 5 s gap, one event per second.
#[derive(Clone, Copy, Debug)]
enum Gap {
    /// Anthropic `ping`.
    Pings,
    /// Omitted-thinking beats: `thinking_delta` with empty text and `estimated_tokens`.
    ThinkingBeats,
    /// Nothing.
    Silent,
}

/// One HTTP/1.1 chunk.
fn chunk(body: &str) -> String {
    format!("{:x}\r\n{body}\r\n", body.len())
}

/// Answers every turn with `message_start` and an open thinking block, then the 5 s `gap`, then
/// the text `KEPT-ALIVE`.
async fn paced_upstream(gap: Gap, hits: Arc<AtomicUsize>) -> String {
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
                hits.fetch_add(1, Ordering::SeqCst);
                let start = sse(&[
                    json!({"type": "message_start", "message": {"id": "m", "model": "claude-opus-5-5", "usage": {"input_tokens": 5}}}),
                    json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
                ]);
                let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
                if socket
                    .write_all(format!("{head}{}", chunk(&start)).as_bytes())
                    .await
                    .is_err()
                {
                    return;
                }
                let beat: Option<Value> = match gap {
                    Gap::Pings => Some(json!({"type": "ping"})),
                    Gap::ThinkingBeats => Some(
                        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "", "estimated_tokens": 100}}),
                    ),
                    Gap::Silent => None,
                };
                for _ in 0..5 {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    if let Some(beat) = &beat
                        && socket
                            .write_all(chunk(&sse(std::slice::from_ref(beat))).as_bytes())
                            .await
                            .is_err()
                    {
                        return;
                    }
                }
                let rest = sse(&[
                    json!({"type": "content_block_stop", "index": 0}),
                    json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
                    json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "KEPT-ALIVE"}}),
                    json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 3}}),
                    json!({"type": "message_stop"}),
                ]);
                // silent-ok: a failed write means the harness gave up (the silent control)
                let _ = socket
                    .write_all(format!("{}0\r\n\r\n", chunk(&rest)).as_bytes())
                    .await;
            });
        }
    });
    format!("http://{addr}/v1/messages")
}

/// A Claude account dir whose token never expires (for stub upstreams: it never reaches Anthropic).
pub(crate) fn stub_account() -> (tempfile::TempDir, String) {
    let account = tempfile::tempdir().unwrap();
    let dir = account.path().to_string_lossy().into_owned();
    std::fs::write(
        cc_api::token::path(&dir),
        json!({"claudeAiOauth": {"accessToken": "sk-ant-oat01-smoke", "refreshToken": "",
            "expiresAt": 4_102_444_800_000_i64}})
        .to_string(),
    )
    .unwrap();
    (account, dir)
}

/// Serves `cc_api::routes` on a loopback port for `dir`, in front of `upstream` (default:
/// Anthropic); returns the port.
pub(crate) async fn serve(dir: String, upstream: Option<String>) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(600))
        .build()
        .unwrap();
    let mut api = Api::new(Arc::new(FixedDir(dir)), port, http);
    if let Some(upstream) = upstream {
        api = api.with_upstream(upstream);
    }
    tokio::spawn(async move {
        // silent-ok: serves until the test process exits
        let _ = axum::serve(listener, cc_api::routes(Arc::new(api))).await;
    });
    port
}

/// A real `saengharness harness run` against the endpoint on `port`, idle timeout 2 s.
async fn harness_turn(port: u16) -> (Output, Duration) {
    let cwd = tempfile::tempdir().unwrap();
    let base = format!("http://127.0.0.1:{port}/v1");
    let started = Instant::now();
    let out = tokio::task::spawn_blocking(move || {
        let work = cwd.path().to_string_lossy().into_owned();
        Command::new(env!("CARGO_BIN_EXE_saengharness"))
            .args(["harness", "run", "--headless", "--json"])
            .args(["--session-id", "keepalive"])
            .args(["--session-dir", work.as_str(), "--cwd", work.as_str()])
            .args(["--model", "claude-opus-5-5", "--prompt", "say hi"])
            .envs(bot::harness::profile_env(&base, Some("x"), None))
            .env("LLM_IDLE_TIMEOUT_SECONDS", "2")
            .env("HARNESS_LOG_LEVEL", "info")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    (out, started.elapsed())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real cc-api routes + real saengharness harness run on a stub upstream; run with --ignored"]
async fn upstream_keepalives_keep_a_real_harness_turn_alive() {
    let (_account, dir) = stub_account();
    for gap in [Gap::Pings, Gap::ThinkingBeats, Gap::Silent] {
        let hits = Arc::new(AtomicUsize::new(0));
        let port = serve(dir.clone(), Some(paced_upstream(gap, hits.clone()).await)).await;
        let (out, took) = harness_turn(port).await;
        let all = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        println!(
            "{gap:?}: exit {:?}, {} upstream calls, {} ms",
            out.status.code(),
            hits.load(Ordering::SeqCst),
            took.as_millis()
        );
        if matches!(gap, Gap::Silent) {
            assert_ne!(out.status.code(), Some(0), "{gap:?}: {all}");
            assert!(
                all.contains("Connection timed out: no data was received"),
                "{gap:?}: {all}"
            );
            assert!(!all.contains("KEPT-ALIVE"), "{gap:?}: {all}");
        } else {
            assert_eq!(out.status.code(), Some(0), "{gap:?}: {all}");
            assert!(all.contains("KEPT-ALIVE"), "{gap:?}: {all}");
            assert_eq!(hits.load(Ordering::SeqCst), 1, "{gap:?}: no retry");
            assert!(took >= Duration::from_secs(5), "{gap:?}: the 5 s gap ran");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: spends a real Claude subscription turn (Opus, effort max)"]
async fn opus_max_thinking_reaches_the_client_as_keepalives() {
    let port = serve(live_account_dir(), None).await;
    let started = Instant::now();
    let mut response = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .header("Host", format!("127.0.0.1:{port}"))
        .json(&json!({
            "model": "claude-opus-5-5",
            "stream": true,
            "max_tokens": 6000,
            "reasoning_effort": "max",
            "messages": [{"role": "user", "content": "Without code, find exactly how many integers n with 1 <= n <= 3000 have n, n+1 and n+2 each with exactly four positive divisors. Check carefully; reply with only the number."}],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    // (seconds since the request, frame kind) per SSE frame.
    let mut frames: Vec<(f64, &str)> = Vec::new();
    let mut buffer = String::new();
    while let Some(bytes) = response.chunk().await.unwrap() {
        buffer.push_str(&String::from_utf8_lossy(&bytes));
        while let Some(end) = buffer.find("\n\n") {
            let frame: String = buffer.drain(..end + 2).collect();
            let kind = if frame.starts_with("event: ping") {
                "ping"
            } else if frame.contains("\"content\":") || frame.contains("\"reasoning_content\":") {
                "output"
            } else {
                "other"
            };
            frames.push((started.elapsed().as_secs_f64(), kind));
        }
    }
    let pings = frames.iter().filter(|(_, kind)| *kind == "ping").count();
    let max_gap = frames
        .windows(2)
        .map(|pair| pair[1].0 - pair[0].0)
        .fold(frames.first().map_or(0.0, |first| first.0), f64::max);
    println!(
        "opus max: {} frames, {pings} pings, longest silence {max_gap:.1} s, total {:.1} s",
        frames.len(),
        started.elapsed().as_secs_f64()
    );
    assert!(
        pings >= 2,
        "too few keepalives reached the client: {frames:?}"
    );
    assert!(
        max_gap < 30.0,
        "the client waited {max_gap:.1} s for a frame: {frames:?}"
    );
}
