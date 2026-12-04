//! S11.229 — the shared proxy relay and Host guard (`bot::api_proxy`, `bot::lan::loopback_guard`,
//! docs/api-proxy.md) over real HTTP on loopback:
//! 1. `opencode_api::routes` (Passthrough relay, LAN-aware guard) in front of the real DeepSeek
//!    API (`.dev/config.toml` key, `base_url = https://api.deepseek.com`, one tiny streaming turn):
//!    the answer streams through untouched and ends with upstream's own `[DONE]`; a foreign Host
//!    gets the shared 403 body.
//! 2. `claude_api::routes` (Events relay) in front of a local Anthropic-shaped SSE stub: an
//!    upstream `ping` reaches the client as `event: ping`, the text as an OpenAI chunk, then the
//!    relay's own `[DONE]`.
//!
//! Run: `cargo test --test all smoke_api_proxy:: -- --ignored --nocapture`.

use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use axum::routing::post;
use serde_json::json;

/// Serves the router `make` builds for its own port on `127.0.0.1`; returns the port.
async fn serve(make: impl FnOnce(u16) -> Router) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = make(port);
    tokio::spawn(async move {
        // silent-ok: the server dies with the test runtime
        let _ = axum::serve(listener, app).await;
    });
    port
}

const ANTHROPIC_SSE: &str = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_s\",\"model\":\"claude-sonnet-5-5\",\"usage\":{\"input_tokens\":3,\"output_tokens\":0}}}\n\n\
event: ping\ndata: {\"type\":\"ping\"}\n\n\
event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"SMOKE-OK\"}}\n\n\
event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n\
event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

#[tokio::test]
#[ignore = "live: real DeepSeek API (.dev/config.toml key) and real loopback HTTP"]
async fn the_shared_relay_and_guard_serve_real_http() {
    let started = Instant::now();
    let client = reqwest::Client::new();

    // 1. opencode-api passthrough before the real DeepSeek API.
    let key = crate::dev_keys::deepseek_key();
    let port = serve(|port| {
        bot::opencode_api::routes(Arc::new(bot::opencode_api::Api::new(
            port,
            "https://api.deepseek.com".into(),
            key,
            reqwest::Client::new(),
        )))
    })
    .await;
    let url = format!("http://127.0.0.1:{port}/opencode/v1/chat/completions");
    let body = json!({
        "model": "deepseek-v4-flash",
        "stream": true,
        "max_tokens": 16,
        "messages": [{"role": "user", "content": "Reply with the single word OK."}],
    });
    let foreign = client
        .post(&url)
        .header("host", "evil.example")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 403);
    assert_eq!(
        foreign.text().await.unwrap(),
        r#"{"error":{"message":"host or origin","type":"forbidden"}}"#
    );
    let streamed = client.post(&url).json(&body).send().await.unwrap();
    assert_eq!(streamed.status(), 200, "DeepSeek refused the turn");
    assert_eq!(streamed.headers()["content-type"], "text/event-stream");
    let text = streamed.text().await.unwrap();
    assert!(text.contains("\"chat.completion.chunk\""), "{text}");
    assert!(!text.contains("upstream_error"), "{text}");
    assert!(text.trim_end().ends_with("data: [DONE]"), "{text}");
    println!(
        "opencode passthrough: {} bytes, {} frames, {:?}",
        text.len(),
        text.matches("data: ").count(),
        started.elapsed()
    );

    // 2. claude-api events relay before a local Anthropic-shaped stub.
    let stub = serve(|_| {
        Router::new().route(
            "/v1/messages",
            post(|| async {
                axum::http::Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(ANTHROPIC_SSE.to_owned())
                    .unwrap()
            }),
        )
    })
    .await;
    let port = serve(|port| {
        bot::claude_api::routes(Arc::new(
            bot::claude_api::Api::new(port, reqwest::Client::new())
                .with_upstream(format!("http://127.0.0.1:{stub}/v1/messages")),
        ))
    })
    .await;
    let relayed = client
        .post(format!(
            "http://127.0.0.1:{port}/claude_api/v1/chat/completions"
        ))
        .bearer_auth("sk-ant-smoke")
        .json(&json!({
            "model": "claude-sonnet-5-5",
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(relayed.status(), 200);
    let text = relayed.text().await.unwrap();
    assert!(text.contains("event: ping\ndata: {}\n\n"), "{text}");
    assert!(text.contains("\"content\":\"SMOKE-OK\""), "{text}");
    assert!(text.ends_with("data: [DONE]\n\n"), "{text}");
    println!("claude events relay ok, total {:?}", started.elapsed());
}

/// One streamed `Reply with exactly PONG` turn through `routes` at `path` on its own port:
/// (status, raw SSE body, elapsed).
async fn stream_turn(app: Router, port_of: u16, path: &str, model: &str) -> (u16, String, f64) {
    let listener = tokio::net::TcpListener::bind(format!("127.0.0.1:{port_of}"))
        .await
        .unwrap();
    tokio::spawn(async move {
        // silent-ok: the server dies with the test runtime
        let _ = axum::serve(listener, app).await;
    });
    let started = Instant::now();
    let mut response = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port_of}{path}"))
        .timeout(std::time::Duration::from_secs(300))
        .json(&json!({
            "model": model,
            "stream": true,
            "reasoning_effort": "low",
            "messages": [{"role": "user", "content": "Reply with exactly PONG and nothing else."}],
        }))
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let mut raw = String::new();
    while let Some(chunk) = response.chunk().await.unwrap() {
        raw.push_str(&String::from_utf8_lossy(&chunk));
    }
    (status, raw, started.elapsed().as_secs_f64())
}

/// A free loopback port (bound, then released for `stream_turn`).
async fn free_port() -> u16 {
    let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    probe.local_addr().unwrap().port()
}

/// The streamed answer text: every `choices[0].delta.content` joined.
fn answer(raw: &str) -> String {
    raw.lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|data| serde_json::from_str::<serde_json::Value>(data).ok()) // silent-ok: `[DONE]` and non-JSON frames carry no text
        .filter_map(|chunk| {
            chunk["choices"][0]["delta"]["content"]
                .as_str()
                .map(str::to_owned)
        })
        .collect()
}

/// S11.230 — two of the relays the shared `api_proxy::relay_sse` now drives, each against its
/// REAL upstream with the owner's CLI logins (one tiny turn each; spends 2 subscription turns):
/// - cc-api (`Events`, Anthropic): OpenAI chunks, upstream `ping` -> `event: ping`, ends `[DONE]`.
/// - chatgpt-api (`Events`, Codex responses): chunks, untranslated events -> `event: ping`,
///   ends `[DONE]`.
///
/// The agy-api (Gemini) arm was dropped 2026-12-02: the route is no longer served.
/// Grok is its own smoke (S11.232, below): its account can be out of credits on its own.
/// Unverified: a stream that breaks mid-turn upstream (unit tests pin the after-break rules).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: spends one real turn each on Claude and ChatGPT"]
async fn the_subscription_relays_keep_their_frame_rules_on_real_upstreams() {
    let home = std::env::home_dir().expect("a home dir");
    let mut report = Vec::new();

    // cc-api.
    let port = free_port().await;
    let api = bot::cc_api::Api::new(
        Arc::new(crate::smoke_cc_api::FixedDir(
            crate::smoke_cc_api::live_account_dir(),
        )),
        port,
        reqwest::Client::new(),
    );
    let (status, raw, secs) = stream_turn(
        bot::cc_api::routes(Arc::new(api)),
        port,
        "/v1/chat/completions",
        "claude-sonnet-5-5",
    )
    .await;
    assert_eq!(status, 200, "cc: {raw}");
    assert!(answer(&raw).contains("PONG"), "cc: {raw}");
    assert!(
        raw.contains("event: ping\ndata: {}\n\n"),
        "cc keepalive: {raw}"
    );
    assert!(raw.ends_with("data: [DONE]\n\n"), "cc: {raw}");
    report.push(format!(
        "cc {secs:.1}s pings={}",
        raw.matches("event: ping").count()
    ));

    // chatgpt-api.
    let port = free_port().await;
    let api = bot::chatgpt_api::Api::new(
        port,
        reqwest::Client::new(),
        bot::chatgpt_api::auth_path(&home),
        "0.170.0",
    );
    let (status, raw, secs) = stream_turn(
        bot::chatgpt_api::routes(Arc::new(api)),
        port,
        "/chatgpt/v1/chat/completions",
        "gpt-5.6-luna",
    )
    .await;
    assert_eq!(status, 200, "chatgpt: {raw}");
    assert!(answer(&raw).contains("PONG"), "chatgpt: {raw}");
    assert!(
        raw.contains("event: ping\ndata: {}\n\n"),
        "chatgpt keepalive: {raw}"
    );
    assert!(raw.ends_with("data: [DONE]\n\n"), "chatgpt: {raw}");
    report.push(format!(
        "chatgpt {secs:.1}s pings={}",
        raw.matches("event: ping").count()
    ));

    println!("--- S11.230 {}", report.join("; "));
}

/// S11.232 — grok-api (`Passthrough`, xAI) against the real upstream with the Grok CLI login: upstream
/// bytes untouched, no `event: ping` of ours, ends with upstream's own `[DONE]` (one turn).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: spends one real Grok subscription turn"]
async fn the_grok_passthrough_relay_keeps_upstream_bytes_on_the_real_upstream() {
    let home = std::env::home_dir().expect("a home dir");
    let port = free_port().await;
    let api = bot::grok_api::Api::new(
        port,
        reqwest::Client::new(),
        bot::grok_api::auth_path(&home),
        "1.0.88",
    );
    let (status, raw, secs) = stream_turn(
        bot::grok_api::routes(Arc::new(api)),
        port,
        "/grok/v1/chat/completions",
        "grok-4.7-build-fast",
    )
    .await;
    assert_eq!(status, 200, "grok: {raw}");
    assert!(answer(&raw).contains("PONG"), "grok: {raw}");
    assert!(
        !raw.contains("event: ping"),
        "grok passthrough adds nothing: {raw}"
    );
    assert!(raw.trim_end().ends_with("data: [DONE]"), "grok: {raw}");
    println!("--- S11.232 grok {secs:.1}s");
}
