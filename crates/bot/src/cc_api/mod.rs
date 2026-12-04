//! A local OpenAI-compatible endpoint in front of a Claude Code OAuth account.
//!
//! `POST /v1/chat/completions` (and `GET /v1/models`) on the memory-API socket: the bot builds the
//! request a real Claude Code client would send — billing line, identity sentinel,
//! `metadata.user_id`, shape-derived `anthropic-beta`, cloaked tool names, CCH signature — and
//! translates the answer back to OpenAI (streaming and one-shot). A harness profile reaches it
//! with `[provider_<name>] base_url = "http://127.0.0.1:<port>/v1"`.
//!
//! Off by default (`SAENGHARNESS_CLAUDE_CODE_API`). The account: a harness turn's key
//! (`thread_key`) names its thread, which bills the thread's pin (the claude backend's pin table);
//! no key = the account the dashboard shows for new threads (`AccountDir`).
//!
//! Risk: Anthropic's terms expect Claude Code traffic from Claude Code. Sending this identity from
//! another client can get the account suspended; the owner accepted that when approving this endpoint.

pub mod cch;
pub mod identity;
pub mod request;
pub mod search;
pub mod stream;
pub mod token;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use common::config::Settings;
use common::config::keys;
use serde_json::{Value, json};

use crate::claude::account::Accounts;

/// The Messages endpoint a real CLI posts to.
pub const UPSTREAM: &str = "https://api.anthropic.com/v1/messages";
/// Largest chat body taken (cc-api and agy-api): Anthropic's own Messages limit, 128 MB. A harness
/// history resends every screenshot each call; the old 8 MiB cap refused job 09bdfabf at 16 of
/// them (`Payload Too Large`, 2026-11-04). The harness trims old images well below this
/// (docs/harness.md#images).
pub const MAX_BODY_BYTES: usize = 128 * 1000 * 1000;
use crate::api_proxy::oauth::now_ms;
pub use crate::api_proxy::{PING, next_chunk};
/// Streaming upstream calls (cc-api and agy-api) end when no byte arrives for this long, never on
/// total length: the old whole-request `.timeout(600 s)` cut a healthy Opus `max` turn that was
/// still sending keepalives at 600.007 s (job 79723017, 2026-11-05). Above the harness idle guard
/// (280 s), so a silent upstream trips the harness first. A non-stream call keeps
/// [`NONSTREAM_TIMEOUT`].
pub const UPSTREAM_IDLE: std::time::Duration = std::time::Duration::from_secs(300);
/// Whole-request cap of a non-stream upstream call (no bytes before the full answer).
pub const NONSTREAM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// `[saengharness] claude_code_api`.
pub struct Config {
    pub enabled: bool,
}

impl Config {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            enabled: settings.bool(keys::SAENGHARNESS_CLAUDE_CODE_API),
        }
    }
}

/// The Claude account the endpoint bills; `Err` = the refusal (no upstream call). `Accounts`
/// implements it as the claude backend's `run_turn` does: a thread pinned to a removed account is
/// refused (`account_gone_text`), a moved thread returns home (`failback`), a pin at its real cap
/// is refused (`cap_text`; owner 2026-11-04: no silent move, no card slot here), else the
/// pin (`thread_dir`, pinned on first use to the account the dashboard shows for new threads); a
/// request without a thread key bills `effective_dir`.
pub trait AccountDir: Send + Sync {
    fn dir(&self, thread: Option<u64>) -> Result<String, Refusal>;
}

/// Why the endpoint bills no account: the text the owner reads, and the HTTP shape the harness's
/// client acts on. Owner 2026-11-16 (jobs 948a20f6 / 85c56495): a cap used to be a 400 like a lost
/// pin, so a profile with an effort read it as `reasoning_effort not supported (HTTP 400)` and
/// led every reply with that guess. A cap is a 429 with `retry-after` = the seconds to its reset
/// (`common::llm` stops retrying past a minute); a lost pin stays the caller's 400.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub message: String,
    pub status: StatusCode,
    /// `retry-after` seconds for a cap; a payload without `resets_at` sends none.
    pub retry_after_secs: Option<u64>,
}

impl Refusal {
    /// A thread pinned to a removed account, or any other request the bot cannot bill.
    pub fn gone(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status: StatusCode::BAD_REQUEST,
            retry_after_secs: None,
        }
    }

    /// The pinned account at its cap; `retry_after_secs` = seconds until the window resets.
    pub fn capped(message: impl Into<String>, retry_after_secs: Option<u64>) -> Self {
        Self {
            message: message.into(),
            status: StatusCode::TOO_MANY_REQUESTS,
            retry_after_secs,
        }
    }

    fn kind(&self) -> &'static str {
        match self.status {
            StatusCode::TOO_MANY_REQUESTS => "rate_limit_error",
            _ => "invalid_request_error",
        }
    }

    fn into_response(self) -> Response {
        let mut response = (
            self.status,
            axum::Json(json!({"error": {"message": self.message, "type": self.kind()}})),
        )
            .into_response();
        if let Some(secs) = self.retry_after_secs
            && let Ok(value) = header::HeaderValue::from_str(&secs.to_string())
        {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        response
    }
}

impl AccountDir for Accounts {
    fn dir(&self, thread: Option<u64>) -> Result<String, Refusal> {
        let Some(channel) = thread else {
            return Ok(self.effective_dir());
        };
        if let Some(lost) = self.lost_pin(channel) {
            tracing::warn!(
                channel,
                account = %crate::claude::account::log_account(&lost),
                reason = "thread pinned to a removed account; no fallback",
                "cc-api: turn refused"
            );
            return Err(Refusal::gone(crate::claude::run::account_gone_text(&lost)));
        }
        if let Some(moved) = self.failback(channel) {
            return Ok(moved.to);
        }
        if let Some(hit) = self.cap_hit(channel) {
            let now = crate::lounge::now();
            // silent-ok: a reset already past or absent sends no retry-after; the text still says
            let wait = hit
                .reset_at
                .filter(|t| *t > now)
                .map(|t| (t - now).ceil() as u64);
            return Err(Refusal::capped(
                crate::claude::run::cap_text(&hit, now),
                wait,
            ));
        }
        Ok(self.thread_dir(channel))
    }
}

const THREAD_KEY_PREFIX: &str = "saengharness-thread-";

/// The API key a harness turn sends the endpoint so the request bills its thread's account.
pub fn thread_key(channel_id: u64) -> String {
    format!("{THREAD_KEY_PREFIX}{channel_id}")
}

fn thread_of(headers: &axum::http::HeaderMap) -> Option<u64> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        // silent-ok: a non-ASCII or foreign key is the no-thread case, billed to effective_dir
        .ok()?
        .strip_prefix("Bearer ")?
        .strip_prefix(THREAD_KEY_PREFIX)?
        .parse()
        .ok()
}

/// Whether a provider `base_url` points at this endpoint on the bot's socket (`bot_url` =
/// `http://127.0.0.1:<port>`).
pub fn serves(base_url: &str, bot_url: &str) -> bool {
    crate::api_proxy::serves(base_url, bot_url, "/v1")
}

pub struct Api {
    dir: Arc<dyn AccountDir>,
    port: u16,
    upstream: String,
    http: reqwest::Client,
    /// Last known good credentials per account dir.
    tokens: Mutex<HashMap<String, token::Creds>>,
    /// Takes every answer's `anthropic-ratelimit-unified-*` headers as the account's 5h/7d
    /// (`UsageFetcher::record_turn`); `None` = off.
    usage: Option<Arc<crate::claude::usage::UsageFetcher>>,
    /// [`UPSTREAM_IDLE`]; tests shorten it.
    idle: std::time::Duration,
}

impl Api {
    pub fn new(dir: Arc<dyn AccountDir>, port: u16, http: reqwest::Client) -> Self {
        Self {
            dir,
            port,
            upstream: UPSTREAM.to_owned(),
            http,
            tokens: Mutex::new(HashMap::new()),
            usage: None,
            idle: UPSTREAM_IDLE,
        }
    }

    /// Test seam: a short [`UPSTREAM_IDLE`].
    pub fn with_idle(mut self, idle: std::time::Duration) -> Self {
        self.idle = idle;
        self
    }

    /// Records each answer's rate-limit headers into the shared usage cache (the ⏳ card and
    /// the account failover read it).
    pub fn with_usage(mut self, fetcher: Arc<crate::claude::usage::UsageFetcher>) -> Self {
        self.usage = Some(fetcher);
        self
    }

    /// Test seam: point the endpoint at a stub upstream.
    pub fn with_upstream(mut self, upstream: impl Into<String>) -> Self {
        self.upstream = upstream.into();
        self
    }

    fn cached(&self, dir: &str) -> Option<token::Creds> {
        // silent-ok: a poisoned cache only costs one extra read of the credentials file
        self.tokens.lock().ok()?.get(dir).cloned()
    }

    fn cache(&self, dir: &str, creds: token::Creds) {
        // silent-ok: a poisoned cache only costs one extra read of the credentials file
        if let Ok(mut tokens) = self.tokens.lock() {
            tokens.insert(dir.to_owned(), creds);
        }
    }
}

/// `anthropic-ratelimit-unified-{5h,7d}-{utilization,reset}` (fraction, epoch s) in the usage
/// API shape (`five_hour` / `seven_day`, percent, RFC 3339); `None` = no readable window.
pub fn rate_limit_windows(headers: &reqwest::header::HeaderMap) -> Option<Value> {
    let read = |name: String| {
        headers
            .get(&name)
            .and_then(|value| value.to_str().ok())
            .and_then(|text| text.trim().parse::<f64>().ok())
            .filter(|n| n.is_finite())
    };
    let windows: serde_json::Map<String, Value> = [("5h", "five_hour"), ("7d", "seven_day")]
        .into_iter()
        .filter_map(|(short, name)| {
            let fraction = read(format!("anthropic-ratelimit-unified-{short}-utilization"))?;
            let mut window = json!({"utilization": (fraction * 10_000.0).round() / 100.0});
            if let Some(at) = read(format!("anthropic-ratelimit-unified-{short}-reset"))
                .and_then(|s| chrono::DateTime::from_timestamp(s as i64, 0))
            {
                window["resets_at"] = Value::String(at.to_rfc3339());
            }
            Some((name.to_owned(), window))
        })
        .collect();
    (!windows.is_empty()).then_some(Value::Object(windows))
}

/// Loopback only: the caller is the bot's own harness on `127.0.0.1:<port>` (no LAN Host, and
/// cc-api's own 403 message `loopback only`).
pub fn routes(api: Arc<Api>) -> Router {
    let guard = crate::lan::ProxyGuard {
        port: api.port,
        lan: false,
        message: "loopback only",
        op: "cc_api.guard",
    };
    let router = Router::new()
        .route("/v1/chat/completions", post(chat))
        .route("/v1/models", get(models))
        .route("/v1/web_search", post(web_search));
    crate::api_proxy::guarded(router, guard).with_state(api)
}

fn error_body(message: impl Into<String>, kind: &str) -> Response {
    crate::api_proxy::error_body(StatusCode::BAD_REQUEST, message, kind)
}

/// `GET /v1/models`: the dashboard's Claude model table (the harness profile names its model anyway).
async fn models() -> Response {
    let data: Vec<Value> = crate::claude::profile::CLAUDE_MODEL_CHOICES
        .iter()
        .map(|model| json!({"id": model.api_id, "object": "model", "owned_by": "anthropic"}))
        .collect();
    axum::Json(json!({"object": "list", "data": data})).into_response()
}

async fn refresh(http: &reqwest::Client, refresh_token: &str) -> Result<token::Creds, String> {
    let form = form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "refresh_token")
        .append_pair("refresh_token", refresh_token)
        .append_pair("client_id", token::CLIENT_ID)
        .finish();
    let response = http
        .post(token::TOKEN_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .header("anthropic-beta", "oauth-2025-04-20")
        .body(form)
        .send()
        .await
        .map_err(|err| err.to_string())?;
    let status = response.status();
    let text = response.text().await.unwrap_or_else(|err| {
        tracing::warn!(error = %err, "cc-api: refresh error body unreadable");
        String::new()
    });
    if !status.is_success() {
        return Err(format!(
            "{}: {}",
            status.as_u16(),
            text.chars().take(200).collect::<String>()
        ));
    }
    let body: Value =
        serde_json::from_str(&text).map_err(|err| format!("refresh response: {err}"))?;
    token::parse_refresh(&body, refresh_token, now_ms())
        .ok_or_else(|| "refresh response carried no access_token".to_string())
}

/// The account's access token, refreshed and written back when it is close to expiry.
#[allow(clippy::result_large_err)] // axum early-return shape, one per request
async fn access_token(api: &Api, dir: &str) -> Result<String, Response> {
    let now = now_ms();
    if let Some(creds) = api.cached(dir)
        && token::fresh(creds.expires_at_ms, now)
    {
        return Ok(creds.access_token);
    }
    let creds = token::read(dir).map_err(|reason| {
        (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": {"message": reason, "type": "authentication_error"}})),
        )
            .into_response()
    })?;
    if token::fresh(creds.expires_at_ms, now) {
        api.cache(dir, creds.clone());
        return Ok(creds.access_token);
    }
    if creds.refresh_token.is_empty() {
        // No refresh token: send it as-is and let Anthropic answer.
        return Ok(creds.access_token);
    }
    match refresh(&api.http, &creds.refresh_token).await {
        Ok(next) => {
            if let Err(err) = token::write(dir, &next) {
                tracing::warn!(error = %err, "cc-api: refreshed token not written back");
            }
            api.cache(dir, next.clone());
            tracing::info!("cc-api: claude oauth token refreshed");
            Ok(next.access_token)
        }
        Err(reason) => {
            tracing::warn!(reason = %reason, "cc-api: token refresh failed");
            Err((
                StatusCode::BAD_GATEWAY,
                axum::Json(json!({"error": {
                    "message": format!("claude token refresh failed: {reason}"),
                    "type": "authentication_error"
                }})),
            )
                .into_response())
        }
    }
}

/// `POST /v1/web_search {query, allowed_domains?, blocked_domains?}` -> `{results: [{title, url,
/// snippet}]}` through Anthropic's server search on the thread's account (`search.rs`).
async fn web_search(
    State(api): State<Arc<Api>>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Response {
    let query = match serde_json::from_slice::<Value>(&body)
        .map_err(|err| format!("body: {err}"))
        .and_then(|v| search::parse_query(&v))
    {
        Ok(query) => query,
        Err(reason) => return error_body(reason, "invalid_request_error"),
    };
    let thread = thread_of(&headers);
    // Account failover may fetch usage over HTTP: off the async worker, as in chat_completions.
    let accounts = api.dir.clone();
    let dir = match tokio::task::spawn_blocking(move || accounts.dir(thread)).await {
        Ok(Ok(dir)) => dir,
        Ok(Err(refusal)) => return refusal.into_response(),
        Err(err) => return error_body(format!("account lookup failed: {err}"), "api_error"),
    };
    let token = match access_token(&api, &dir).await {
        Ok(token) => token,
        Err(response) => return response,
    };
    let session = identity::Session::new();
    let mut upstream = api
        .http
        .post(&api.upstream)
        .body(search::build(&query, &session))
        .timeout(std::time::Duration::from_secs(60));
    for (name, value) in
        identity::headers(&token, &session, &identity::beta_flags(search::MODEL, true))
    {
        upstream = upstream.header(name, value);
    }
    let started = std::time::Instant::now();
    let failed = |status: StatusCode, message: String| {
        tracing::warn!(status = status.as_u16(), error = %message, "cc-api: web search failed");
        (
            status,
            axum::Json(json!({"error": {"message": message, "type": "api_error"}})),
        )
            .into_response()
    };
    let response = match upstream.send().await {
        Ok(response) => response,
        Err(err) => return failed(StatusCode::BAD_GATEWAY, format!("upstream: {err}")),
    };
    let status = response.status();
    let text = response.text().await.unwrap_or_else(|err| {
        tracing::warn!(error = %err, "cc-api: web search body unreadable");
        String::new()
    });
    if !status.is_success() {
        let code = StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        return failed(code, text.chars().take(2000).collect());
    }
    let value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(err) => return failed(StatusCode::BAD_GATEWAY, format!("upstream body: {err}")),
    };
    match search::results(&value) {
        Ok(results) => {
            tracing::info!(
                results = results.len(),
                ms = started.elapsed().as_millis() as u64,
                "cc-api: web search done"
            );
            axum::Json(json!({"results": results})).into_response()
        }
        Err(message) => failed(StatusCode::BAD_GATEWAY, message),
    }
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
    let session = identity::Session::new();
    let prepared = match request::build(&openai, request::Mode::ClaudeCode(&session)) {
        Ok(prepared) => prepared,
        Err(reason) => return error_body(reason, "invalid_request_error"),
    };
    let thread = thread_of(&headers);
    // `failover` -> `over_cap` may fetch usage over HTTP: off the async worker
    // (docs/claude-accounts.md, 2026-10-26 hang rule).
    let accounts = api.dir.clone();
    let dir = match tokio::task::spawn_blocking(move || accounts.dir(thread)).await {
        Ok(Ok(dir)) => dir,
        Ok(Err(refusal)) => return refusal.into_response(),
        Err(err) => return error_body(format!("account lookup failed: {err}"), "api_error"),
    };
    tracing::info!(
        thread = ?thread,
        account = %crate::claude::account::log_account(&dir),
        "cc-api: account picked"
    );
    let token = match access_token(&api, &dir).await {
        Ok(token) => token,
        Err(response) => return response,
    };
    let betas = identity::beta_flags(&prepared.model, prepared.full_agent);
    let mut upstream = api.http.post(&api.upstream).body(prepared.body.clone());
    if !prepared.stream {
        upstream = upstream.timeout(NONSTREAM_TIMEOUT);
    }
    for (name, value) in identity::headers(&token, &session, &betas) {
        upstream = upstream.header(name, value);
    }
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
    if let (Some(fetcher), Some(windows)) = (&api.usage, rate_limit_windows(response.headers())) {
        fetcher.record_turn(&token, &windows, crate::claude::usage::epoch_now());
    }
    if !status.is_success() {
        let text = response.text().await.unwrap_or_else(|err| {
            tracing::warn!(error = %err, "cc-api: upstream error body unreadable");
            String::new()
        });
        tracing::warn!(
            status = status.as_u16(),
            "cc-api: upstream refused the turn"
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
                return (
                    StatusCode::BAD_GATEWAY,
                    axum::Json(json!({"error": {"message": format!("upstream body: {err}"), "type": "api_error"}})),
                )
                    .into_response();
            }
        };
        let mut translator = stream::Translator::new(&prepared.model, prepared.names.clone());
        return axum::Json(translator.completion(&value)).into_response();
    }

    crate::api_proxy::relay_sse(
        response.bytes_stream(),
        api.idle,
        "cc_api.chat",
        {
            let mut translator = stream::Translator::new(&prepared.model, prepared.names.clone());
            crate::api_proxy::relay::Events::new(move |event: &str, data: &Value| {
                translator.event(event, data)
            })
        },
        StatusCode::BAD_REQUEST,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::DefaultBodyLimit;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Dir(String);

    impl AccountDir for Dir {
        fn dir(&self, _thread: Option<u64>) -> Result<String, Refusal> {
            Ok(self.0.clone())
        }
    }

    struct Seen {
        hits: AtomicUsize,
        authorization: Mutex<String>,
        beta: Mutex<String>,
        user_agent: Mutex<String>,
        body: Mutex<Value>,
        raw: Mutex<String>,
    }

    impl Default for Seen {
        fn default() -> Self {
            Self {
                hits: AtomicUsize::new(0),
                authorization: Mutex::new(String::new()),
                beta: Mutex::new(String::new()),
                user_agent: Mutex::new(String::new()),
                body: Mutex::new(Value::Null),
                raw: Mutex::new(String::new()),
            }
        }
    }

    /// A stub Anthropic upstream: records what the bot sent, answers with a canned SSE turn.
    async fn stub_upstream(seen: Arc<Seen>) -> String {
        let app = Router::new().route(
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
                    *seen.authorization.lock().unwrap() = text("authorization");
                    *seen.beta.lock().unwrap() = text("anthropic-beta");
                    *seen.user_agent.lock().unwrap() = text("user-agent");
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
                    // Anthropic's unified rate-limit headers (fractions, reset in epoch s).
                    let limits = [
                        ("anthropic-ratelimit-unified-5h-utilization", "0.124"),
                        ("anthropic-ratelimit-unified-5h-reset", "1900000000"),
                        ("anthropic-ratelimit-unified-7d-utilization", "0.34"),
                    ];
                    if !streaming {
                        return (limits, axum::Json(answer)).into_response();
                    }
                    let events = [
                        json!({"type": "message_start", "message": {"id": "msg_live", "model": "claude-sonnet-5-5", "usage": {"input_tokens": 11}}}),
                        json!({"type": "ping"}),
                        // Opus thinking with `display: omitted` (live, 2026-11-04): only empty
                        // `thinking_delta` beats carrying `estimated_tokens`, every 1-2 s.
                        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
                        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "", "estimated_tokens": 100}}),
                        json!({"type": "content_block_stop", "index": 0}),
                        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
                        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "hi there"}}),
                        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 3}}),
                    ];
                    let mut out = String::new();
                    for event in events {
                        out.push_str(&format!(
                            "event: {}\ndata: {event}\n\n",
                            event["type"].as_str().unwrap_or("message")
                        ));
                    }
                    (limits, [(header::CONTENT_TYPE, "text/event-stream")], out).into_response()
                }
            }),
        )
        // Like Anthropic: takes the big bodies the endpoint forwards.
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            // silent-ok: the stub live as long as the test process
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}/v1/messages")
    }

    /// Writes a credentials file that never needs refreshing.
    fn account(temp: &tempfile::TempDir) -> String {
        let dir = temp.path().to_string_lossy().into_owned();
        std::fs::create_dir_all(temp.path()).unwrap();
        std::fs::write(
            token::path(&dir),
            json!({"claudeAiOauth": {
                "accessToken": "sk-ant-oat01-live",
                "refreshToken": "sk-ant-ort01-live",
                "expiresAt": now_ms() + 3_600_000
            }})
            .to_string(),
        )
        .unwrap();
        dir
    }

    /// Serves the router on a free loopback port; returns that port.
    async fn serve(dir: String, upstream: Option<String>) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut api = Api::new(Arc::new(Dir(dir)), port, reqwest::Client::new());
        if let Some(upstream) = upstream {
            api = api.with_upstream(upstream);
        }
        let app = routes(Arc::new(api));
        tokio::spawn(async move {
            // silent-ok: the server lives as long as the test process
            let _ = axum::serve(listener, app).await;
        });
        port
    }

    /// Thread 42 is pinned to `pinned`; everything else bills `main`.
    struct Pinned {
        main: String,
        pinned: String,
    }

    impl AccountDir for Pinned {
        fn dir(&self, thread: Option<u64>) -> Result<String, Refusal> {
            Ok(if thread == Some(42) {
                self.pinned.clone()
            } else {
                self.main.clone()
            })
        }
    }

    #[tokio::test]
    async fn the_thread_key_picks_that_threads_account() {
        let seen = Arc::new(Seen::default());
        let upstream = stub_upstream(seen.clone()).await;
        let (main_temp, pinned_temp) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let main = account(&main_temp);
        let pinned = pinned_temp.path().to_string_lossy().into_owned();
        std::fs::write(
            token::path(&pinned),
            json!({"claudeAiOauth": {
                "accessToken": "sk-ant-oat01-pinned",
                "refreshToken": "",
                "expiresAt": now_ms() + 3_600_000
            }})
            .to_string(),
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let api = Api::new(
            Arc::new(Pinned { main, pinned }),
            port,
            reqwest::Client::new(),
        )
        .with_upstream(upstream);
        let app = routes(Arc::new(api));
        tokio::spawn(async move {
            // silent-ok: the server lives as long as the test process
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();
        let send = |key: Option<String>| {
            let mut request = client
                .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
                .json(&json!({"model": "claude-sonnet-5-5", "messages": [{"role": "user", "content": "hi"}]}));
            if let Some(key) = key {
                request = request.bearer_auth(key);
            }
            request.send()
        };
        assert_eq!(send(Some(thread_key(42))).await.unwrap().status(), 200);
        assert_eq!(
            *seen.authorization.lock().unwrap(),
            "Bearer sk-ant-oat01-pinned"
        );
        assert_eq!(send(None).await.unwrap().status(), 200);
        assert_eq!(
            *seen.authorization.lock().unwrap(),
            "Bearer sk-ant-oat01-live"
        );
        assert_eq!(send(Some("sk-other".into())).await.unwrap().status(), 200);
        assert_eq!(
            *seen.authorization.lock().unwrap(),
            "Bearer sk-ant-oat01-live"
        );
    }

    #[test]
    fn only_a_base_url_on_the_bot_socket_is_the_cc_api() {
        let bot = "http://127.0.0.1:8766";
        assert!(serves("http://127.0.0.1:8766/v1", bot));
        assert!(serves("http://localhost:8766/v1/", bot));
        assert!(!serves("http://127.0.0.1:87660/v1", bot));
        assert!(!serves("https://api.z.ai/api/paas/v4", bot));
    }

    #[tokio::test]
    async fn a_streaming_turn_goes_out_as_a_cli_request_and_comes_back_as_openai_chunks() {
        let seen = Arc::new(Seen::default());
        let upstream = stub_upstream(seen.clone()).await;
        let temp = tempfile::tempdir().unwrap();
        let dir = account(&temp);
        let port = serve(dir, Some(upstream)).await;

        let client = reqwest::Client::new();
        let mut response = client
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .header(header::HOST, format!("127.0.0.1:{port}"))
            .json(&json!({
                "model": "claude-sonnet-5-5",
                "stream": true,
                "messages": [{"role": "user", "content": "hello"}],
                "tools": [{"type": "function", "function": {"name": "read_files", "parameters": {"type": "object"}}}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/event-stream"
        );
        let mut text = String::new();
        while let Some(chunk) = response.chunk().await.unwrap() {
            text.push_str(&String::from_utf8_lossy(&chunk));
        }
        assert!(text.contains("\"content\":\"hi there\""), "{text}");
        assert!(text.contains("\"finish_reason\":\"stop\""), "{text}");
        assert!(text.contains("\"prompt_tokens\":11"), "{text}");
        // Upstream events with nothing to translate reach the client as keepalives (jobs
        // 9b62a48a / 17231091, 2026-11-04): the `ping`, and the omitted-thinking beat right after
        // the thinking block's opening chunk.
        let frames: Vec<&str> = text.split("\n\n").collect();
        let ping = "event: ping\ndata: {}";
        assert!(frames.contains(&ping), "{text}");
        let thinking = frames
            .iter()
            .position(|frame| frame.contains("\"reasoning_content\":\"\""))
            .unwrap_or_else(|| panic!("no thinking chunk in {text}"));
        assert_eq!(frames[thinking + 1], ping, "{text}");
        assert!(text.ends_with("data: [DONE]\n\n"), "{text}");

        // What the bot put on the wire is a Claude Code request.
        assert_eq!(seen.hits.load(Ordering::SeqCst), 1);
        assert_eq!(
            *seen.authorization.lock().unwrap(),
            "Bearer sk-ant-oat01-live"
        );
        assert!(seen.user_agent.lock().unwrap().starts_with("claude-cli/"));
        let beta = seen.beta.lock().unwrap().clone();
        assert!(beta.contains("oauth-2025-04-20"));
        assert!(beta.contains("claude-code-20250219"), "{beta}");
        let sent = seen.body.lock().unwrap().clone();
        assert_eq!(sent["system"][1]["text"], identity::SENTINEL);
        assert!(
            sent["system"][0]["text"]
                .as_str()
                .unwrap()
                .contains("cc_version=")
        );
        assert_eq!(sent["tools"][0]["name"], "Read");
        assert!(sent["metadata"]["user_id"].is_string());
        let raw = seen.raw.lock().unwrap().clone();
        assert!(
            !raw.contains("cch=00000"),
            "the body is signed before it leaves"
        );
    }

    #[tokio::test]
    async fn a_one_shot_turn_returns_a_completion_object() {
        let seen = Arc::new(Seen::default());
        let upstream = stub_upstream(seen.clone()).await;
        let temp = tempfile::tempdir().unwrap();
        let dir = account(&temp);
        let port = serve(dir, Some(upstream)).await;
        let response = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .header(header::HOST, format!("127.0.0.1:{port}"))
            .json(&json!({"model": "claude-sonnet-5-5", "messages": [{"role": "user", "content": "hello"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["stream"], Value::Null);
        assert_eq!(body["choices"][0]["message"]["content"], "hi there");
        assert_eq!(body["choices"][0]["finish_reason"], "stop");
        assert_eq!(body["usage"]["total_tokens"], 14);
        assert_eq!(
            seen.hits.load(Ordering::SeqCst),
            1,
            "one shot is not a stream"
        );
        assert_eq!(seen.body.lock().unwrap()["stream"], false);
    }

    /// Every upstream answer's `anthropic-ratelimit-unified-*` headers land in the shared usage
    /// cache under the billed account's token: the ⏳ card reads its 5h/7d from there.
    #[tokio::test]
    async fn the_rate_limit_headers_land_in_the_usage_cache() {
        struct NoHttp;
        impl crate::claude::usage::UsageHttp for NoHttp {
            fn get(&self, url: &str, _: &[(&str, String)]) -> crate::claude::usage::HttpReply {
                panic!("unexpected usage fetch: {url}")
            }
        }
        let seen = Arc::new(Seen::default());
        let upstream = stub_upstream(seen.clone()).await;
        let temp = tempfile::tempdir().unwrap();
        let dir = account(&temp);
        let fetcher = Arc::new(crate::claude::usage::UsageFetcher::new(
            Arc::new(NoHttp),
            common::store::open(&temp.path().join("u.db"), &[crate::MIGRATIONS]).unwrap(),
            Arc::new(|| 1_000.0),
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let api = Api::new(Arc::new(Dir(dir)), port, reqwest::Client::new())
            .with_upstream(upstream)
            .with_usage(fetcher.clone());
        let app = routes(Arc::new(api));
        tokio::spawn(async move {
            // silent-ok: the server lives as long as the test process
            let _ = axum::serve(listener, app).await;
        });
        for stream in [false, true] {
            let response = reqwest::Client::new()
                .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
                .json(&json!({"model": "claude-sonnet-5-5", "stream": stream,
                    "messages": [{"role": "user", "content": "hi"}]}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            response.bytes().await.unwrap();
        }
        let data = fetcher.last_known("sk-ant-oat01-live").0.expect("cached");
        assert_eq!(data["five_hour"]["utilization"], 12.4);
        assert_eq!(data["seven_day"]["utilization"], 34.0);
        assert!(
            data["five_hour"]["resets_at"]
                .as_str()
                .unwrap()
                .starts_with("2030-03-17")
        );
        let limits = crate::claude::usage::limits(&data).expect("limits");
        assert_eq!(
            (limits.five_hour, limits.seven_day, limits.month),
            (Some(12), Some(34), None)
        );
        assert!(limits.resets.five_hour.is_some(), "{limits:?}");
    }

    #[test]
    fn rate_limit_headers_read_as_usage_windows() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "anthropic-ratelimit-unified-5h-utilization",
            "0.5".parse().unwrap(),
        );
        headers.insert(
            "anthropic-ratelimit-unified-7d-utilization",
            "bad".parse().unwrap(),
        );
        assert_eq!(
            rate_limit_windows(&headers),
            Some(json!({"five_hour": {"utilization": 50.0}}))
        );
        assert_eq!(rate_limit_windows(&reqwest::header::HeaderMap::new()), None);
    }

    /// A stub upstream that answers each call with the next canned `(status, body)`.
    async fn canned_upstream(replies: Vec<(u16, String)>) -> String {
        let replies = Arc::new(Mutex::new(replies.into_iter()));
        let app = Router::new().route(
            "/v1/messages",
            post(move || {
                let replies = replies.clone();
                async move {
                    let (status, body) = replies.lock().unwrap().next().expect("a canned reply");
                    (
                        StatusCode::from_u16(status).unwrap(),
                        [(header::CONTENT_TYPE, "application/json")],
                        body,
                    )
                        .into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            // silent-ok: the stub lives as long as the test process
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}/v1/messages")
    }

    /// `POST /v1/web_search`: hits come back as `{results}`, a search error block is a 502, an
    /// upstream refusal keeps its status, a bad body or query is a 400.
    #[tokio::test]
    async fn web_search_returns_hits_and_maps_every_failure() {
        let hits = json!({"content": [{"type": "web_search_tool_result", "content": [
            {"type": "web_search_result", "url": "https://a.example", "title": "A", "page_age": "1 day"}
        ]}]});
        let failed = json!({"content": [{"type": "web_search_tool_result",
            "content": {"type": "web_search_tool_result_error", "error_code": "max_uses_exceeded"}}]});
        let upstream = canned_upstream(vec![
            (200, hits.to_string()),
            (200, failed.to_string()),
            (429, "slow down".into()),
            (200, "not json".into()),
        ])
        .await;
        let temp = tempfile::tempdir().unwrap();
        let port = serve(account(&temp), Some(upstream)).await;
        let client = reqwest::Client::new();
        let search = |body: Value| {
            client
                .post(format!("http://127.0.0.1:{port}/v1/web_search"))
                .json(&body)
                .send()
        };
        let ok = search(json!({"query": "rust"})).await.unwrap();
        assert_eq!(ok.status(), 200);
        let body: Value = ok.json().await.unwrap();
        assert_eq!(body["results"][0]["url"], "https://a.example");
        assert_eq!(body["results"][0]["snippet"], "page age: 1 day");
        let error = search(json!({"query": "rust"})).await.unwrap();
        assert_eq!(error.status(), 502);
        let body: Value = error.json().await.unwrap();
        assert_eq!(
            body["error"]["message"],
            "web search error: max_uses_exceeded"
        );
        let refused = search(json!({"query": "rust"})).await.unwrap();
        assert_eq!(refused.status(), 429);
        assert_eq!(
            refused.json::<Value>().await.unwrap()["error"]["message"],
            "slow down"
        );
        let garbled = search(json!({"query": "rust"})).await.unwrap();
        assert_eq!(garbled.status(), 502);
        let short = search(json!({"query": "r"})).await.unwrap();
        assert_eq!(short.status(), 400);
        let not_json = client
            .post(format!("http://127.0.0.1:{port}/v1/web_search"))
            .body("{")
            .send()
            .await
            .unwrap();
        assert_eq!(not_json.status(), 400);
    }

    /// A chat turn the upstream refuses keeps the status and the message; a bad body is a 400;
    /// an unreadable one-shot body is a 502.
    #[tokio::test]
    async fn chat_maps_an_upstream_refusal_and_a_bad_body() {
        let upstream =
            canned_upstream(vec![(529, "overloaded".into()), (200, "not json".into())]).await;
        let temp = tempfile::tempdir().unwrap();
        let port = serve(account(&temp), Some(upstream)).await;
        let client = reqwest::Client::new();
        let chat = |body: Value| {
            client
                .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
                .json(&body)
                .send()
        };
        let turn =
            json!({"model": "claude-sonnet-5-5", "messages": [{"role": "user", "content": "hi"}]});
        let refused = chat(turn.clone()).await.unwrap();
        assert_eq!(refused.status(), 529);
        assert_eq!(
            refused.json::<Value>().await.unwrap()["error"]["message"],
            "overloaded"
        );
        let garbled = chat(turn).await.unwrap();
        assert_eq!(garbled.status(), 502);
        let no_messages = chat(json!({"model": "claude-sonnet-5-5"})).await.unwrap();
        assert_eq!(no_messages.status(), 400);
        let not_json = client
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .body("{")
            .send()
            .await
            .unwrap();
        assert_eq!(not_json.status(), 400);
    }

    /// A capped account is a 429 with `retry-after` = the seconds to its reset on both routes
    /// (owner 2026-11-16: the harness read the old 400 as an unsupported `reasoning_effort` and
    /// led the reply with that guess); a lost pin stays a 400; an unreachable upstream is a 502.
    #[tokio::test]
    async fn a_refused_account_and_a_dead_upstream_are_reported() {
        struct Refusing;
        impl AccountDir for Refusing {
            fn dir(&self, thread: Option<u64>) -> Result<String, Refusal> {
                Err(match thread {
                    Some(_) => Refusal::capped("every account is over its cap", Some(518_400)),
                    None => Refusal::gone("thread pinned to a removed account"),
                })
            }
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = routes(Arc::new(Api::new(
            Arc::new(Refusing),
            port,
            reqwest::Client::new(),
        )));
        tokio::spawn(async move {
            // silent-ok: the server lives as long as the test process
            let _ = axum::serve(listener, app).await;
        });
        let client = reqwest::Client::new();
        let turn =
            json!({"model": "claude-sonnet-5-5", "messages": [{"role": "user", "content": "hi"}]});
        for (route, body) in [
            ("chat/completions", turn.clone()),
            ("web_search", json!({"query": "rust"})),
        ] {
            let capped = client
                .post(format!("http://127.0.0.1:{port}/v1/{route}"))
                .header(header::AUTHORIZATION, format!("Bearer {}", thread_key(7)))
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(capped.status(), 429, "{route}");
            assert_eq!(
                capped
                    .headers()
                    .get(header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok()),
                Some("518400"),
                "{route}: seconds to the reset"
            );
            let text: Value = capped.json().await.unwrap();
            assert_eq!(text["error"]["message"], "every account is over its cap");
            assert_eq!(text["error"]["type"], "rate_limit_error");
            let gone = client
                .post(format!("http://127.0.0.1:{port}/v1/{route}"))
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(
                gone.status(),
                400,
                "{route}: a lost pin is the caller's error"
            );
            assert!(gone.headers().get(header::RETRY_AFTER).is_none());
            let text: Value = gone.json().await.unwrap();
            assert_eq!(text["error"]["type"], "invalid_request_error");
        }
        let temp = tempfile::tempdir().unwrap();
        let port = serve(
            account(&temp),
            Some("http://127.0.0.1:9/v1/messages".into()),
        )
        .await;
        for (route, body) in [
            ("chat/completions", turn.clone()),
            ("web_search", json!({"query": "rust"})),
        ] {
            let dead = client
                .post(format!("http://127.0.0.1:{port}/v1/{route}"))
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(dead.status(), 502, "{route}");
        }
    }

    /// A raw stub upstream whose SSE answer breaks after the first event: it sends a chunked
    /// response and closes without the terminating chunk, so the client's body stream errors
    /// (reqwest: `error decoding response body`) after the headers were already delivered.
    async fn cut_stream_upstream() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    // Read the whole request (headers, then Content-Length bytes) before answering.
                    let mut data = Vec::new();
                    let mut buf = [0u8; 8192];
                    loop {
                        let Ok(n) = socket.read(&mut buf).await else {
                            return;
                        };
                        if n == 0 {
                            return;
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
                                break;
                            }
                        }
                    }
                    let event = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"model\":\"claude-sonnet-5-5\",\"usage\":{\"input_tokens\":1}}}\n\n";
                    let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
                    let chunk = format!("{:x}\r\n{event}\r\n", event.len());
                    // silent-ok: a failed write only means the client is gone
                    let _ = socket.write_all(format!("{head}{chunk}").as_bytes()).await;
                    let _ = socket.flush().await;
                    // Dropping the socket here ends the body without the 0-length chunk.
                });
            }
        });
        format!("http://{addr}/v1/messages")
    }

    /// A broken upstream stream (2026-10-31): the in-band error chunk is `upstream_error`, the type
    /// the harness retries like a 502; `api_error` ended sub agents with `upstream: error decoding
    /// response body`. A dead upstream (`send()` fails) carries the same type.
    #[tokio::test]
    async fn a_stream_cut_midway_and_a_dead_upstream_report_upstream_error() {
        let temp = tempfile::tempdir().unwrap();
        let port = serve(account(&temp), Some(cut_stream_upstream().await)).await;
        let client = reqwest::Client::new();
        let turn = json!({"model": "claude-sonnet-5-5", "stream": true,
            "messages": [{"role": "user", "content": "hi"}]});
        let text = client
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .json(&turn)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        let error: Value = text
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .filter_map(|data| serde_json::from_str::<Value>(data).ok())
            .find(|chunk| chunk.get("error").is_some())
            .unwrap_or_else(|| panic!("no error chunk in {text}"));
        assert_eq!(error["error"]["type"], "upstream_error", "{text}");
        assert!(
            error["error"]["message"]
                .as_str()
                .unwrap()
                .starts_with("upstream: "),
            "{text}"
        );

        let dead = serve(
            account(&temp),
            Some("http://127.0.0.1:9/v1/messages".into()),
        )
        .await;
        let refused = client
            .post(format!("http://127.0.0.1:{dead}/v1/chat/completions"))
            .json(&turn)
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), 502);
        let body: Value = refused.json().await.unwrap();
        assert_eq!(body["error"]["type"], "upstream_error");
    }

    /// A raw stub upstream that answers `message_start`, then a `ping` every `beat` for `beats`
    /// beats, then the full answer (`finish`) or silence with the socket held open.
    async fn beating_upstream(beats: usize, beat: std::time::Duration, finish: bool) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 65536];
                    // The test bodies are small: one read holds the whole request.
                    if socket.read(&mut buf).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let chunk = |event: &str| format!("{:x}\r\n{event}\r\n", event.len());
                    let start = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"model\":\"claude-sonnet-5-5\",\"usage\":{\"input_tokens\":1}}}\n\n";
                    let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
                    // silent-ok: a failed write only means the client is gone
                    let _ = socket
                        .write_all(format!("{head}{}", chunk(start)).as_bytes())
                        .await;
                    for _ in 0..beats {
                        tokio::time::sleep(beat).await;
                        let ping = "event: ping\ndata: {\"type\":\"ping\"}\n\n";
                        if socket.write_all(chunk(ping).as_bytes()).await.is_err() {
                            return;
                        }
                    }
                    if !finish {
                        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                        return;
                    }
                    let tail = [
                        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"LONG-TURN-DONE\"}}\n\n",
                        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
                        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
                    ];
                    let body: String = tail.iter().map(|e| chunk(e)).collect();
                    // silent-ok: a failed write only means the client is gone
                    let _ = socket
                        .write_all(format!("{body}0\r\n\r\n").as_bytes())
                        .await;
                });
            }
        });
        format!("http://{addr}/v1/messages")
    }

    async fn serve_idle(upstream: String, idle: std::time::Duration) -> (u16, tempfile::TempDir) {
        let temp = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let api = Api::new(Arc::new(Dir(account(&temp))), port, reqwest::Client::new())
            .with_upstream(upstream)
            .with_idle(idle);
        tokio::spawn(async move {
            // silent-ok: the server lives as long as the test process
            let _ = axum::serve(listener, routes(Arc::new(api))).await;
        });
        (port, temp)
    }

    async fn stream_turn(port: u16) -> String {
        reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .json(&json!({"model": "claude-sonnet-5-5", "stream": true,
                "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    }

    /// Job 79723017 (2026-11-05): an Opus `max` turn still beating keepalives was cut at 600.007 s
    /// by the whole-request timeout. The upstream limit is idle time now: a turn many idle windows
    /// long that keeps beating finishes, and a silent one ends as a retryable `upstream_error`.
    #[tokio::test]
    async fn a_long_beating_stream_finishes_and_a_silent_one_ends_after_the_idle_window() {
        let idle = std::time::Duration::from_millis(400);
        let beat = std::time::Duration::from_millis(100);
        let (port, _account) = serve_idle(beating_upstream(20, beat, true).await, idle).await;
        let text = stream_turn(port).await;
        assert!(text.contains("LONG-TURN-DONE"), "{text}");
        assert!(!text.contains("upstream_error"), "{text}");

        let (port, _account) = serve_idle(beating_upstream(2, beat, false).await, idle).await;
        let started = std::time::Instant::now();
        let text = stream_turn(port).await;
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{text}"
        );
        assert!(text.contains(r#""type":"upstream_error""#), "{text}");
        assert!(text.contains("no data from upstream for 0.4 s"), "{text}");
    }

    /// Job 09bdfabf (2026-11-04): a harness history with 16 screenshots (7.9 MB) outgrew the old
    /// 8 MiB body cap and every later turn died with `Payload Too Large` before any upstream call.
    /// The cap is Anthropic's own Messages limit now (128 MB).
    #[tokio::test]
    async fn a_body_over_the_old_8_mib_cap_reaches_upstream() {
        let seen = Arc::new(Seen::default());
        let temp = tempfile::tempdir().unwrap();
        let port = serve(account(&temp), Some(stub_upstream(seen.clone()).await)).await;
        let turn = |filler: usize| {
            json!({"model": "claude-sonnet-5-5", "messages": [
                {"role": "user", "content": "x".repeat(filler)},
                {"role": "user", "content": "hi"}
            ]})
            .to_string()
        };
        // A refused upload can end as a reset before the 413 is read: compare the outcome.
        let outcome = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(turn(9 * 1024 * 1024))
            .send()
            .await
            .map(|response| response.status().as_u16())
            .map_err(|err| err.to_string());
        assert_eq!(outcome, Ok(200));
        assert_eq!(seen.hits.load(Ordering::SeqCst), 1);
    }

    /// A stale token with no refresh token goes out as-is (Anthropic answers for it).
    #[tokio::test]
    async fn a_stale_token_goes_out_as_is_without_a_refresh_token() {
        let seen = Arc::new(Seen::default());
        let upstream = stub_upstream(seen.clone()).await;
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_string_lossy().into_owned();
        std::fs::write(
            token::path(&dir),
            json!({"claudeAiOauth": {"accessToken": "sk-ant-oat01-stale", "refreshToken": "",
                "expiresAt": 1}})
            .to_string(),
        )
        .unwrap();
        let port = serve(dir, Some(upstream)).await;
        let response = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .json(&json!({"model": "claude-sonnet-5-5", "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(
            *seen.authorization.lock().unwrap(),
            "Bearer sk-ant-oat01-stale"
        );
    }

    #[tokio::test]
    async fn a_foreign_host_and_a_missing_account_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let dir = account(&temp);
        let port = serve(dir, None).await;
        let client = reqwest::Client::new();

        let foreign = client
            .post(format!("http://127.0.0.1:{port}/v1/models"))
            .header(header::HOST, "evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(foreign.status(), 403);

        let listed = client
            .get(format!("http://127.0.0.1:{port}/v1/models"))
            .header(header::HOST, format!("127.0.0.1:{port}"))
            .send()
            .await
            .unwrap();
        assert_eq!(listed.status(), 200);
        let body: Value = listed.json().await.unwrap();
        let ids: Vec<&str> = body["data"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|model| model["id"].as_str())
            .collect();
        assert!(ids.contains(&"claude-sonnet-5-5"), "{body}");
        let dashboard: Vec<&str> = crate::claude::profile::CLAUDE_MODEL_CHOICES
            .iter()
            .map(|model| model.api_id)
            .collect();
        assert_eq!(
            ids, dashboard,
            "/v1/models must list the dashboard's models"
        );

        let empty = tempfile::tempdir().unwrap();
        let port = serve(empty.path().to_string_lossy().into_owned(), None).await;
        let refused = client
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .header(header::HOST, format!("127.0.0.1:{port}"))
            .json(&json!({"model": "claude-sonnet-5-5", "messages": [{"role": "user", "content": "x"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), 401);
        let body: Value = refused.json().await.unwrap();
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("no Claude OAuth credentials"),
            "{body}"
        );
    }
}
