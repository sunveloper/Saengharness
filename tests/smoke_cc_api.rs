//! Live smoke (docs/cc-api.md): the real cc-api routes against the real Anthropic endpoint with a
//! real Claude Code OAuth account. Serves `cc_api::routes` on a loopback port, then
//! `POST /v1/chat/completions` twice over HTTP: a streamed turn that must come back as OpenAI
//! chunks with the caller's own tool name restored, and a second turn that feeds the tool result
//! back so the model answers in text. Also `GET /v1/models`.
//!
//! Unverified here: the bot boot wiring (Wiring calls the same `routes`), covered by `cc_api` unit
//! tests. A harness profile driving the endpoint: S10.20 in `smoke_harness_providers`.
//! Uses the CLI's own account dir (`~/.claude`, else the first `~/.claude-N` with credentials) —
//! this spends a real subscription turn.
//! Model ids match the cc_api unit fixtures (`claude-sonnet-5-5`, PLAN.md step 7, 2026-10-30);
//! pinned vectors on `claude-sonnet-4-5` stay (CCH hash input, the mid-conversation beta list).
//! Run: `cargo test --test all smoke_cc_api:: -- --ignored --nocapture`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bot::cc_api::{self, AccountDir, Api, Refusal};
use serde_json::{Value, json};

pub(crate) struct FixedDir(pub(crate) String);

impl AccountDir for FixedDir {
    fn dir(&self, _thread: Option<u64>) -> Result<String, Refusal> {
        Ok(self.0.clone())
    }
}

/// The first account dir that carries Claude OAuth credentials.
pub(crate) fn live_account_dir() -> String {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .expect("HOME/USERPROFILE");
    let home = PathBuf::from(home);
    let mut candidates: Vec<PathBuf> = vec![home.join(".claude")];
    for suffix in 1..10 {
        candidates.push(home.join(format!(".claude-{suffix}")));
    }
    candidates
        .into_iter()
        .find(|dir| dir.join(".credentials.json").is_file())
        .unwrap_or_else(|| {
            panic!(
                "no Claude Code account with credentials under {}",
                home.display()
            )
        })
        .to_string_lossy()
        .into_owned()
}

/// Serves `cc_api::routes` on a loopback port with the live account: (base URL, port, client).
async fn serve_live() -> (String, u16, reqwest::Client) {
    let dir = live_account_dir();
    println!("cc-api: account dir = {dir}");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let api = Api::new(
        Arc::new(FixedDir(dir)),
        port,
        reqwest::Client::builder()
            .timeout(Duration::from_secs(600))
            .build()
            .unwrap(),
    );
    tokio::spawn(async move {
        // silent-ok: serves until the test process exits
        let _ = axum::serve(listener, cc_api::routes(Arc::new(api))).await;
    });
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(600))
        .build()
        .unwrap();
    (format!("http://127.0.0.1:{port}"), port, client)
}

/// `reasoning_effort` reaches Anthropic as `output_config.effort`: `low` and `high` both answer
/// 200 with text on Opus 5.5 (an unknown effort would be a 400 upstream).
#[tokio::test]
#[ignore = "live: spends a real Claude subscription turn"]
async fn smoke_cc_api_reasoning_effort() {
    let (base, port, client) = serve_live().await;
    for effort in ["low", "high"] {
        let response = client
            .post(format!("{base}/v1/chat/completions"))
            .header("Host", format!("127.0.0.1:{port}"))
            .json(&json!({
                "model": "claude-opus-5-5",
                "stream": false,
                "max_tokens": 2048,
                "reasoning_effort": effort,
                "messages": [{"role": "user", "content": "Reply with the single word PONG."}],
            }))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body: Value = response.json().await.unwrap();
        assert_eq!(status, 200, "effort {effort}: {body}");
        let text = body["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or_default();
        println!("cc-api: effort {effort} answer = {text}");
        assert!(!text.trim().is_empty(), "effort {effort}: no text: {body}");
    }
}

/// Records the thread each request names, bills the live account.
struct ThreadSeen(String, std::sync::Mutex<Vec<Option<u64>>>);

impl AccountDir for ThreadSeen {
    fn dir(&self, thread: Option<u64>) -> Result<String, Refusal> {
        self.1.lock().unwrap().push(thread);
        Ok(self.0.clone())
    }
}

/// A harness turn's thread key (`cc_api::thread_key`) reaches the account resolver as that
/// thread, and the live turn still answers 200.
#[tokio::test]
#[ignore = "live: spends a real Claude subscription turn"]
async fn smoke_cc_api_thread_account() {
    let accounts = Arc::new(ThreadSeen(live_account_dir(), Default::default()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let api = Api::new(accounts.clone(), port, reqwest::Client::new());
    tokio::spawn(async move {
        // silent-ok: serves until the test process exits
        let _ = axum::serve(listener, cc_api::routes(Arc::new(api))).await;
    });
    let response = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth(cc_api::thread_key(1000000000000000001))
        .json(&json!({
            "model": "claude-haiku-5-5",
            "stream": false,
            "max_tokens": 64,
            "messages": [{"role": "user", "content": "Reply with the single word PONG."}],
        }))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body: Value = response.json().await.unwrap();
    assert_eq!(status, 200, "{body}");
    assert_eq!(*accounts.1.lock().unwrap(), vec![Some(1000000000000000001)]);
}

#[tokio::test]
#[ignore = "live: spends a real Claude subscription turn"]
async fn smoke_cc_api() {
    let (base, port, client) = serve_live().await;

    let models: Value = client
        .get(format!("{base}/v1/models"))
        .header("Host", format!("127.0.0.1:{port}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ids: Vec<&str> = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|model| model["id"].as_str())
        .collect();
    assert!(ids.contains(&"claude-sonnet-5-5"), "{models}");

    let tools = json!([{
        "type": "function",
        "function": {
            "name": "get_weather",
            "description": "Current weather for a city.",
            "parameters": {
                "type": "object",
                "properties": {"city": {"type": "string"}},
                "required": ["city"]
            }
        }
    }]);

    // Turn 1: streaming, must produce a tool call under the caller's own name.
    let mut response = client
        .post(format!("{base}/v1/chat/completions"))
        .header("Host", format!("127.0.0.1:{port}"))
        .json(&json!({
            "model": "claude-sonnet-5-5",
            "stream": true,
            "max_tokens": 512,
            "messages": [{"role": "user", "content": "Use the get_weather tool for Paris. One call only."}],
            "tools": tools,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200, "cc-api refused the stream");
    let mut raw = String::new();
    while let Some(chunk) = response.chunk().await.unwrap() {
        raw.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(
        raw.contains("\"object\":\"chat.completion.chunk\""),
        "{raw}"
    );
    assert!(raw.ends_with("data: [DONE]\n\n"), "{raw}");
    let mut call_id = String::new();
    let mut call_name = String::new();
    let mut arguments = String::new();
    for line in raw.lines() {
        let Some(data) = line.strip_prefix("data: ") else {
            continue;
        };
        let Ok(chunk) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        let Some(call) = chunk["choices"][0]["delta"]["tool_calls"]
            .as_array()
            .and_then(|calls| calls.first())
        else {
            continue;
        };
        if let Some(id) = call["id"].as_str() {
            call_id = id.to_owned();
        }
        if let Some(name) = call["function"]["name"].as_str() {
            call_name = name.to_owned();
        }
        if let Some(part) = call["function"]["arguments"].as_str() {
            arguments.push_str(part);
        }
    }
    println!("cc-api: tool call = {call_name} {arguments}");
    assert_eq!(
        call_name, "get_weather",
        "the harness name must survive the cloak"
    );
    assert!(!call_id.is_empty(), "{raw}");
    assert!(!arguments.is_empty(), "{raw}");

    // Turn 2: feed the tool result back and expect prose.
    let response = client
        .post(format!("{base}/v1/chat/completions"))
        .header("Host", format!("127.0.0.1:{port}"))
        .json(&json!({
            "model": "claude-sonnet-5-5",
            "stream": false,
            "max_tokens": 256,
            "messages": [
                {"role": "user", "content": "Use the get_weather tool for Paris. One call only."},
                {"role": "assistant", "content": null, "tool_calls": [{
                    "id": call_id,
                    "type": "function",
                    "function": {"name": call_name, "arguments": arguments}
                }]},
                {"role": "tool", "tool_call_id": call_id, "content": "18C, clear"}
            ],
            "tools": tools,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    let text = body["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    println!("cc-api: answer = {text}");
    assert!(!text.trim().is_empty(), "no text answer: {body}");
    assert_eq!(body["object"], "chat.completion");
    assert!(
        body["usage"]["total_tokens"].as_u64().unwrap_or(0) > 0,
        "{body}"
    );
}

/// `POST /v1/web_search`: Anthropic's server search through the live account returns real hits
/// inside `allowed_domains` (docs/harness.md#web_search, S11.2).
#[tokio::test]
#[ignore = "live: spends a real Claude subscription search"]
async fn smoke_cc_api_web_search() {
    let (base, port, client) = serve_live().await;
    let started = std::time::Instant::now();
    let response = client
        .post(format!("{base}/v1/web_search"))
        .header("Host", format!("127.0.0.1:{port}"))
        .json(&json!({"query": "tokio sync watch channel", "allowed_domains": ["docs.rs"]}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body: Value = response.json().await.unwrap();
    println!(
        "cc-api: web_search {status} in {} ms: {body}",
        started.elapsed().as_millis()
    );
    assert_eq!(status, 200, "{body}");
    let results = body["results"].as_array().unwrap();
    assert!(!results.is_empty(), "{body}");
    assert!(
        results
            .iter()
            .all(|r| r["url"].as_str().unwrap().contains("docs.rs")),
        "{body}"
    );
}

/// The cc body carries the CLI's cache breakpoints (last tool, last system block, last message
/// block), so a repeat prefix comes back as a cache read at ~10% of the input price instead of a
/// second full-price bill (job 862b45e1: 7.3M input, 727k cache read over 58 calls). The system
/// filler clears the model's minimum cacheable prefix (~2k tokens); the second identical call
/// must report `prompt_tokens_details.cached_tokens > 0`. The first call (a fresh nonce) must
/// report `cache_creation_tokens > 0` inside `prompt_tokens`, and the ledger prices it (S11.23).
#[tokio::test]
#[ignore = "live: spends a real Claude subscription turn"]
async fn smoke_cc_api_cache_breakpoints() {
    let (base, port, client) = serve_live().await;
    // A fresh nonce: the first call must write the prefix (no 5-minute cache left over).
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let system =
        format!("Fixture {nonce}. ") + &"Cache breakpoint regression fixture. ".repeat(600);
    let turn = json!({
        "model": "claude-sonnet-5-5",
        "stream": false,
        "max_tokens": 32,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": "Reply with the single word OK."}
        ],
    });
    for call in ["write", "read"] {
        let response = client
            .post(format!("{base}/v1/chat/completions"))
            .header("Host", format!("127.0.0.1:{port}"))
            .json(&turn)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{call} call refused");
        let body: Value = response.json().await.unwrap();
        let cached = body["usage"]["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .unwrap_or(0);
        let written = body["usage"]["prompt_tokens_details"]["cache_creation_tokens"]
            .as_u64()
            .unwrap_or(0);
        let prompt = body["usage"]["prompt_tokens"].as_u64().unwrap_or(0);
        println!(
            "cc-api cache: {call} call prompt_tokens = {prompt}, cached_tokens = {cached}, cache_creation_tokens = {written}"
        );
        if call == "read" {
            assert!(
                cached > 0,
                "repeat call must read the prefix from cache: {body}"
            );
        } else {
            // Job 16b3d1e7: the write part was missing from `prompt_tokens` and never priced.
            assert!(written > 0, "first call must write the prefix: {body}");
            assert!(
                prompt >= written + cached,
                "prompt_tokens holds the write: {body}"
            );
            let marker = format!(
                "SAENGHARNESS_USAGE {{\"input\":{prompt},\"output\":1,\"cache_hit\":{cached},\"cache_write\":{written}}}"
            );
            let usage =
                bot::turn_usage::TurnUsage::from_harness(&bot::harness::usage_totals(&marker));
            assert_eq!(usage.tokens.cache_write_5m, written);
            let cost = usage
                .cost(
                    common::usage::pricing::PricingMap::embedded(),
                    None,
                    Some("claude-sonnet-5-5"),
                )
                .expect("priced");
            println!("cc-api cache: write call priced ${cost:.6} with the write");
        }
    }
}
