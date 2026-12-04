//! A local OpenAI-compatible endpoint in front of a plain Anthropic API key.
//!
//! `POST /claude_api/v1/chat/completions` on the memory-API socket: `cc_api`'s Messages
//! translation without the Claude Code identity — no billing line, sentinel, `metadata.user_id`,
//! tool cloaking or CCH signature — and `x-api-key` auth; the answer translates back to OpenAI
//! (streaming and one-shot). A harness profile reaches it with
//! `[provider_claude_api] base_url = "http://127.0.0.1:<port>/claude_api/v1"`.
//!
//! Mirrors OmniRoute's `anthropic` provider
//! (`open-sse/config/providers/registry/anthropic/index.ts`, headers from
//! `open-sse/config/anthropicHeaders.ts`): "Plain API-key requests do not use the Claude Code
//! wire protocol or OAuth". No account machinery: the harness sends the provider's
//! `[provider_claude_api] api_key` as `Bearer`, the endpoint forwards it as `x-api-key`; an empty
//! or missing key refuses locally with no upstream call. Off by default (`SAENGHARNESS_CLAUDE_API`).

use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use common::config::Settings;
use common::config::keys;
use serde_json::{Value, json};

use crate::cc_api::request::{self, Mode};

/// The Messages endpoint a plain key posts to (OmniRoute `anthropic` baseUrl + urlSuffix).
pub const UPSTREAM: &str = "https://api.anthropic.com/v1/messages?beta=true";

/// `anthropic-beta` of OmniRoute's `anthropic` provider (`ANTHROPIC_BETA_API_KEY`,
/// `open-sse/config/anthropicHeaders.ts`): the CLI base set minus the identity betas
/// `oauth-2025-04-20` and `claude-code-20250219` (the OAuth-only extra
/// `fine-grained-tool-streaming-2025-05-14` is not in the base set).
pub const API_KEY_BETAS: &str = "interleaved-thinking-2025-05-14,context-management-2025-06-27,prompt-caching-scope-2026-01-05,advanced-tool-use-2025-11-20,effort-2025-11-24,structured-outputs-2025-12-15,fast-mode-2026-02-01,redact-thinking-2026-02-12,token-efficient-tools-2026-03-28,advisor-tool-2026-03-01,extended-cache-ttl-2025-04-11,cache-diagnosis-2026-04-07,code-execution-2025-08-25";

/// `[saengharness] claude_api`.
pub struct Config {
    pub enabled: bool,
}

impl Config {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            enabled: settings.bool(keys::SAENGHARNESS_CLAUDE_API),
        }
    }
}

pub struct Api {
    port: u16,
    upstream: String,
    http: reqwest::Client,
    /// [`cc_api::UPSTREAM_IDLE`]; tests shorten it.
    idle: std::time::Duration,
}

impl Api {
    pub fn new(port: u16, http: reqwest::Client) -> Self {
        Self {
            port,
            upstream: UPSTREAM.to_owned(),
            http,
            idle: crate::cc_api::UPSTREAM_IDLE,
        }
    }

    /// Test seam: a short [`cc_api::UPSTREAM_IDLE`].
    pub fn with_idle(mut self, idle: std::time::Duration) -> Self {
        self.idle = idle;
        self
    }

    /// Test seam: point the endpoint at a stub upstream.
    pub fn with_upstream(mut self, upstream: impl Into<String>) -> Self {
        self.upstream = upstream.into();
        self
    }
}

/// Whether a provider `base_url` points at this endpoint on the bot's socket (`bot_url` =
/// `http://127.0.0.1:<port>`); the `/claude_api/v1` prefix keeps it clear of `cc_api::serves`
/// (which wants `/v1` right after the host).
pub fn serves(base_url: &str, bot_url: &str) -> bool {
    crate::api_proxy::serves(base_url, bot_url, "/claude_api/v1")
}

/// Behind [`crate::lan::loopback_guard`]: loopback, or a LAN peer's IP literal.
pub fn routes(api: Arc<Api>) -> Router {
    let guard = crate::lan::ProxyGuard {
        port: api.port,
        lan: true,
        message: "host or origin",
        op: "claude_api.guard",
    };
    let router = Router::new().route("/claude_api/v1/chat/completions", post(chat));
    crate::api_proxy::guarded(router, guard).with_state(api)
}

fn error_body(message: impl Into<String>, kind: &str) -> Response {
    crate::api_proxy::error_body(StatusCode::BAD_REQUEST, message, kind)
}

/// The request's `Authorization: Bearer` key; `None` = header missing or not UTF-8.
fn bearer(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()? // silent-ok: a non-UTF-8 Authorization header is garbage input; the 401 below reports it
        .strip_prefix("Bearer ")
        .map(str::to_owned)
}

async fn chat(
    State(api): State<Arc<Api>>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Response {
    let openai: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(err) => return error_body(format!("body: {err}"), "invalid_request_error"),
    };
    let prepared = match request::build(&openai, Mode::ApiKey) {
        Ok(prepared) => prepared,
        Err(reason) => return error_body(reason, "invalid_request_error"),
    };
    let key = bearer(&headers).filter(|key| !key.trim().is_empty());
    let Some(key) = key else {
        // ERROR: the turn aborts here — no upstream call, the harness sees a 401.
        tracing::error!(
            op = "claude_api.chat",
            model = %prepared.model,
            stream = prepared.stream,
            reason = "request carries no Bearer key",
            fix = "set [provider_claude_api] api_key (dashboard 🔑 / !key)",
            "claude-api: turn refused locally"
        );
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": {
                "message": "no api key on the request: set [provider_claude_api] api_key (dashboard 🔑 / !key)",
                "type": "authentication_error"
            }})),
        )
            .into_response();
    };
    let started = std::time::Instant::now();
    let mut upstream = api.http.post(&api.upstream).body(prepared.body.clone());
    if !prepared.stream {
        upstream = upstream.timeout(crate::cc_api::NONSTREAM_TIMEOUT);
    }
    upstream = upstream
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .header("x-api-key", key)
        .header(
            "anthropic-version",
            crate::cc_api::identity::ANTHROPIC_VERSION,
        )
        .header("anthropic-beta", API_KEY_BETAS);
    let sent = match tokio::time::timeout(api.idle, upstream.send()).await {
        Ok(sent) => sent.map_err(|err| err.to_string()),
        // silent-ok: the elapsed timer becomes the 502 `upstream_error` the client gets
        Err(_) => Err(format!(
            "no answer headers for {} s",
            api.idle.as_secs_f64()
        )),
    };
    let response = match sent {
        Ok(response) => response,
        Err(err) => {
            tracing::warn!(op = "claude_api.chat", error = %err, "claude-api: upstream unreachable");
            return (
                StatusCode::BAD_GATEWAY,
                axum::Json(
                    json!({"error": {"message": format!("upstream: {err}"), "type": "upstream_error"}}),
                ),
            )
                .into_response();
        }
    };
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_else(|err| {
            tracing::warn!(op = "claude_api.chat", error = %err, "claude-api: upstream error body unreadable");
            String::new()
        });
        tracing::warn!(
            op = "claude_api.chat",
            status = status.as_u16(),
            "claude-api: upstream refused the turn"
        );
        let message: String = text.chars().take(2000).collect();
        return (
            StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
            axum::Json(json!({"error": {"message": message, "type": "api_error"}})),
        )
            .into_response();
    }
    if !prepared.stream {
        let value: Value = match response.json().await {
            Ok(value) => value,
            Err(err) => {
                tracing::warn!(op = "claude_api.chat", error = %err, "claude-api: upstream body unreadable");
                return (
                    StatusCode::BAD_GATEWAY,
                    axum::Json(json!({"error": {"message": format!("upstream body: {err}"), "type": "api_error"}})),
                )
                    .into_response();
            }
        };
        let mut translator =
            crate::cc_api::stream::Translator::new(&prepared.model, prepared.names.clone());
        tracing::info!(
            op = "claude_api.chat",
            model = %prepared.model,
            ms = started.elapsed().as_millis() as u64,
            "claude-api: one-shot turn done"
        );
        return axum::Json(translator.completion(&value)).into_response();
    }

    // The cc-api translation and keepalive rule (`api_proxy::relay::Events`).
    let mut translator =
        crate::cc_api::stream::Translator::new(&prepared.model, prepared.names.clone());
    let relay = crate::api_proxy::relay::Events::new(move |event: &str, data: &Value| {
        translator.event(event, data)
    });
    tracing::info!(
        op = "claude_api.chat",
        model = %prepared.model,
        ms = started.elapsed().as_millis() as u64,
        "claude-api: streaming turn opened"
    );
    crate::api_proxy::relay_sse(
        response.bytes_stream(),
        api.idle,
        "claude_api.chat",
        relay,
        StatusCode::BAD_REQUEST,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::DefaultBodyLimit;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Seen {
        hits: AtomicUsize,
        x_api_key: Mutex<String>,
        authorization: Mutex<String>,
        beta: Mutex<String>,
        version: Mutex<String>,
        body: Mutex<Value>,
        raw: Mutex<String>,
    }

    impl Default for Seen {
        fn default() -> Self {
            Self {
                hits: AtomicUsize::new(0),
                x_api_key: Mutex::new(String::new()),
                authorization: Mutex::new(String::new()),
                beta: Mutex::new(String::new()),
                version: Mutex::new(String::new()),
                body: Mutex::new(Value::Null),
                raw: Mutex::new(String::new()),
            }
        }
    }

    /// A stub Anthropic upstream: records what the bot sent, answers with a canned turn.
    async fn stub_upstream(seen: Arc<Seen>) -> String {
        let app = axum::Router::new().route(
            "/v1/messages",
            post(move |headers: axum::http::HeaderMap, body: Bytes| {
                let seen = seen.clone();
                async move {
                    seen.hits.fetch_add(1, Ordering::SeqCst);
                    let text = |name: &str| {
                        headers
                            .get(name)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_owned()
                    };
                    *seen.x_api_key.lock().unwrap() = text("x-api-key");
                    *seen.authorization.lock().unwrap() = text("authorization");
                    *seen.beta.lock().unwrap() = text("anthropic-beta");
                    *seen.version.lock().unwrap() = text("anthropic-version");
                    *seen.raw.lock().unwrap() = String::from_utf8_lossy(&body).into_owned();
                    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    let streaming = parsed["stream"].as_bool().unwrap_or(false);
                    *seen.body.lock().unwrap() = parsed;
                    let answer = json!({
                        "id": "msg_live",
                        "type": "message",
                        "model": "claude-sonnet-5-5",
                        "content": [{"type": "text", "text": "hi there"}],
                        "stop_reason": "end_turn",
                        "usage": {"input_tokens": 11, "output_tokens": 3}
                    });
                    if !streaming {
                        return axum::Json(answer).into_response();
                    }
                    let events = [
                        json!({"type": "message_start", "message": {"id": "msg_live", "model": "claude-sonnet-5-5", "usage": {"input_tokens": 11}}}),
                        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "hi there"}}),
                        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 3}}),
                    ];
                    let mut out = String::new();
                    for event in events {
                        out.push_str(&format!(
                            "event: {}\ndata: {event}\n\n",
                            event["type"].as_str().unwrap_or("message")
                        ));
                    }
                    (
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        out,
                    )
                        .into_response()
                }
            }),
        )
        .layer(DefaultBodyLimit::max(crate::cc_api::MAX_BODY_BYTES));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            // silent-ok: the stub lives as long as the test process
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}/v1/messages")
    }

    /// Serves the router on a free loopback port; returns that port.
    async fn serve(upstream: String) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let api = Api::new(port, reqwest::Client::new())
            .with_upstream(upstream)
            .with_idle(std::time::Duration::from_secs(2));
        let app = routes(Arc::new(api));
        tokio::spawn(async move {
            // silent-ok: the server lives as long as the test process
            let _ = axum::serve(listener, app).await;
        });
        port
    }

    fn send(port: u16, key: Option<&str>, body: Value) -> reqwest::RequestBuilder {
        let mut request = reqwest::Client::new()
            .post(format!(
                "http://127.0.0.1:{port}/claude_api/v1/chat/completions"
            ))
            .json(&body);
        if let Some(key) = key {
            request = request.bearer_auth(key);
        }
        request
    }

    #[tokio::test]
    async fn a_keyed_turn_forwards_the_key_as_x_api_key_and_the_plain_beta_set() {
        let seen = Arc::new(Seen::default());
        let upstream = stub_upstream(seen.clone()).await;
        let port = serve(upstream).await;

        let response = send(
            port,
            Some("sk-ant-api03-live"),
            json!({
                "model": "claude-sonnet-5-5",
                "stream": false,
                "messages": [{"role": "user", "content": "hi"}]
            }),
        )
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), 200);
        let answered: Value = response.json().await.unwrap();
        assert_eq!(
            answered["choices"][0]["message"]["content"], "hi there",
            "the answer came back as OpenAI"
        );
        assert_eq!(*seen.x_api_key.lock().unwrap(), "sk-ant-api03-live");
        assert_eq!(
            *seen.authorization.lock().unwrap(),
            "",
            "no OAuth bearer rides a plain-key request"
        );
        assert_eq!(*seen.version.lock().unwrap(), "2023-06-01");
        assert_eq!(*seen.beta.lock().unwrap(), API_KEY_BETAS);
        let body = seen.body.lock().unwrap().clone();
        assert!(body.get("metadata").is_none(), "no user_id on a plain key");
        assert!(
            body["system"].as_array().unwrap().is_empty(),
            "no billing line or sentinel prelude"
        );
        assert!(!seen.raw.lock().unwrap().contains("cch="), "unsigned body");
    }

    #[tokio::test]
    async fn a_missing_or_blank_key_refuses_locally_with_no_upstream_call() {
        let seen = Arc::new(Seen::default());
        let upstream = stub_upstream(seen.clone()).await;
        let port = serve(upstream).await;
        let body = json!({
            "model": "claude-sonnet-5-5",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        });
        for key in [None, Some(""), Some("   ")] {
            let response = send(port, key, body.clone()).send().await.unwrap();
            assert_eq!(response.status(), 401, "key {key:?}");
            let error: Value = response.json().await.unwrap();
            assert!(
                error["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("provider_claude_api"),
                "the refusal names the config key: {error}"
            );
        }
        assert_eq!(seen.hits.load(Ordering::SeqCst), 0, "nothing went upstream");
    }

    #[tokio::test]
    async fn a_streaming_turn_translates_the_answer_into_openai_chunks() {
        let seen = Arc::new(Seen::default());
        let upstream = stub_upstream(seen.clone()).await;
        let port = serve(upstream).await;
        let response = send(
            port,
            Some("sk-ant-api03-live"),
            json!({
                "model": "claude-sonnet-5-5",
                "stream": true,
                "messages": [{"role": "user", "content": "hi"}]
            }),
        )
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/event-stream"
        );
        let text = response.text().await.unwrap();
        assert!(
            text.contains("\"hi there\""),
            "text delta translated: {text}"
        );
        assert!(
            text.ends_with("data: [DONE]\n\n"),
            "stream closes with [DONE]"
        );
        assert_eq!(
            seen.body.lock().unwrap()["stream"],
            json!(true),
            "the upstream call stayed streaming"
        );
    }

    #[test]
    fn only_a_base_url_under_claude_api_is_this_endpoint() {
        let bot = "http://127.0.0.1:8766";
        assert!(serves("http://127.0.0.1:8766/claude_api/v1", bot));
        assert!(serves("http://localhost:8766/claude_api/v1/", bot));
        assert!(
            !serves("http://127.0.0.1:8766/v1", bot),
            "the cc-api keeps /v1"
        );
        assert!(!serves("https://api.anthropic.com/v1", bot));
    }
}
