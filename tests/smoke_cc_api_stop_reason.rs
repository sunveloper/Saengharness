//! Live smoke (docs/cc-api.md#routes; owner 2026-11-04, job `54aa2bde`): a turn Anthropic's safety
//! classifier refuses arrives as HTTP 200 with `stop_reason: "refusal"`, usage billed and no
//! content, so the harness saw an empty answer and the bot said "harness sent nothing" with no line
//! anywhere naming the reason. The real `cc_api::routes` on a loopback port sit in front of a raw
//! TCP stub upstream that streams such a refusal; a real `saengharness harness run` drives it, and the
//! real log file must name the stop reason and the refusal's policy category.
//! Unverified here: the real Anthropic endpoint (stub upstream), the bot boot wiring.
//! Run: `cargo test --test all smoke_cc_api_stop_reason:: -- --ignored --nocapture`.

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
async fn read_request(socket: &mut tokio::net::TcpStream) -> bool {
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

fn sse(events: &[serde_json::Value]) -> String {
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect()
}

/// Every answer is a refusal: one `message_start`, then a `message_delta` that carries the reason,
/// the policy details and the tokens it billed, with no content block in between.
async fn stub_refusal(hits: Arc<AtomicUsize>) -> String {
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
                let body = sse(&[
                    json!({"type": "message_start", "message": {"id": "m_refused",
                        "model": "claude-opus-5-5", "usage": {"input_tokens": 99399,
                        "cache_read_input_tokens": 98982, "cache_creation_input_tokens": 413}}}),
                    json!({"type": "message_delta", "delta": {"stop_reason": "refusal"},
                        "stop_details": {"type": "refusal", "category": "cyber",
                            "explanation": "This request was declined because it could enable cyber harm."},
                        "usage": {"output_tokens": 2718}}),
                    json!({"type": "message_stop"}),
                ]);
                let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
                let reply = format!("{head}{:x}\r\n{body}\r\n0\r\n\r\n", body.len());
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
async fn a_refused_turn_leaves_its_reason_in_the_log() {
    let hits = Arc::new(AtomicUsize::new(0));
    let upstream = stub_refusal(hits.clone()).await;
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
    // The bot's own logging stack, into a temp dir: the line under test goes through it.
    let logs = tempfile::tempdir().unwrap();
    let guard = common::log::init(
        logs.path(),
        tracing::Level::INFO,
        common::redact::SharedRedactor::default(),
        None,
    )
    .expect("log init");

    // A real harness turn against the real routes: it sees the refusal as an empty answer.
    let cwd = tempfile::tempdir().unwrap();
    let work = cwd.path().to_string_lossy().into_owned();
    let base = format!("http://127.0.0.1:{port}/v1");
    let started = std::time::Instant::now();
    let work_run = work.clone();
    let out = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_saengharness"))
            .args([
                "harness",
                "run",
                "--headless",
                "--json",
                "--session-id",
                "refused",
                "--session-dir",
                work_run.as_str(),
                "--cwd",
                work_run.as_str(),
                "--model",
                "claude-opus-5-5",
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
    println!(
        "harness run: exit {:?}, {} upstream calls, {} ms",
        out.status.code(),
        hits.load(Ordering::SeqCst),
        started.elapsed().as_millis()
    );
    assert!(hits.load(Ordering::SeqCst) >= 1, "the harness never called");

    // The log names the reason; the harness's own wording for the empty answer is not pinned here.
    let path = logs.path().join(common::log::LOG_FILE);
    let mut text = String::new();
    for _ in 0..40 {
        text = std::fs::read_to_string(&path).unwrap_or_default();
        if text.contains("cc-api: stream stop reason=refusal") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    println!("log:\n{text}");
    assert!(
        text.contains("cc-api: stream stop reason=refusal"),
        "no stop line in {path:?}"
    );
    assert!(
        text.contains("\"category\":\"cyber\""),
        "the refusal's policy category is missing from the stop line"
    );
    drop(guard);
}
