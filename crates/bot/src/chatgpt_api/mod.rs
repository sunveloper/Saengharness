//! A local OpenAI-compatible endpoint in front of the Codex CLI's ChatGPT subscription login.
//!
//! `POST /chatgpt/v1/chat/completions`, `GET /chatgpt/v1/models` and `GET /chatgpt/v1/usage` on
//! the memory-API socket. A chat-completions body is translated to the Codex Responses API
//! ([`request`]) and sent to `https://chatgpt.com/backend-api/codex/responses` with the CLI
//! login's access token as `Bearer`, its `chatgpt-account-id` and the CLI's identity headers
//! (`originator: codex_cli_rs`, `version`, `User-Agent`); the SSE answer comes back as OpenAI
//! chunks ([`stream`]), or as one completion when the caller did not stream (upstream always
//! streams). `reasoning_effort` `ultra` on a model without it (the Luna models) becomes `max`.
//!
//! The credential is `<codex home>/auth.json` (the CLI's own file, [`token`]). The bot refreshes
//! it itself when the JWT is within 5 min of `exp` or upstream answers 401: one refresh at a time
//! (`refresh_lock`), the file re-read first (the CLI may have refreshed already), the new tokens
//! merged back atomically. OpenAI rotates refresh tokens (single-use). A harness profile reaches
//! it with `[provider_chatgpt] base_url = "http://127.0.0.1:<port>/chatgpt/v1"`.
//!
//! Risk: OpenAI expects this traffic from the Codex CLI; the owner accepted that
//! (docs/chatgpt.md).

pub mod request;
pub mod stream;
pub mod token;
pub mod ws;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use common::config::Settings;
use common::config::keys;
use serde_json::{Value, json};

/// The provider key (`[provider_chatgpt]`).
pub const PROVIDER: &str = "chatgpt";
/// The ChatGPT backend the Codex CLI talks to (`/codex/responses`, `/wham/usage`).
pub const UPSTREAM: &str = "https://chatgpt.com/backend-api";
/// Effort ladder of every model but [`NO_ULTRA`] (`~/.codex/models_cache.json`, 2026-11-19).
pub const EFFORTS: [&str; 6] = ["low", "medium", "high", "xhigh", "max", "ultra"];
/// Models whose upstream ladder stops at `max` (`ultra` answers 400 `Invalid value: 'ultra'`).
pub const NO_ULTRA: [&str; 2] = ["gpt-6-luna", "gpt-5.6-luna"];
/// Models with a 500 000-token window; every other model has 272 000 (`models_cache.json`).
pub const WIDE_WINDOW: [&str; 3] = ["gpt-6.2-sol", "gpt-6.1-terra", "gpt-6.1-sol"];
/// Loopback-only header naming the logical agent (`main` or a sub-agent's name).
pub const AGENT_HEADER: &str = "x-saengharness-agent";
/// Loopback-only header identifying one logical harness turn (scopes `x-codex-turn-state`).
pub const TURN_HEADER: &str = "x-saengharness-turn";
/// Upstream sticky-routing header carrying the agent's deterministic UUIDv5 session id.
pub const SESSION_ID_HEADER: &str = "session_id";
/// Upstream server-issued per-turn sticky routing token (first-write-only per logical turn).
pub const TURN_STATE_HEADER: &str = "x-codex-turn-state";

/// RFC 4122 URL namespace (`6ba7b811-9dad-11d1-80b4-00c04fd430c8`) for deterministic UUIDv5 keys.
const UUID_V5_NAMESPACE: [u8; 16] = [
    0x6b, 0xa7, 0xb8, 0x11, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30, 0xc8,
];
const TURN_STATE_CAP: usize = 256;
const TURN_STATE_TTL: Duration = Duration::from_secs(30 * 60);
const REASONING_CACHE_CAP: usize = 2048;

/// Deterministic RFC 4122 UUIDv5 for `(thread, agent)`, used as both `session_id` header and
/// `prompt_cache_key` so parent and sub-agents get isolated, restart-stable cache keys.
pub fn session_uuid(thread: &str, agent: Option<&str>) -> String {
    let agent = agent
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .unwrap_or("main");
    let mut sha1 = sha1_smol::Sha1::new();
    sha1.update(&UUID_V5_NAMESPACE);
    sha1.update(b"saengharness:chatgpt:");
    sha1.update(thread.as_bytes());
    sha1.update(b":");
    sha1.update(agent.as_bytes());
    let digest = sha1.digest().bytes();
    let mut b = [0u8; 16];
    b.copy_from_slice(&digest[..16]);
    b[6] = (b[6] & 0x0f) | 0x50;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// HTTP client configured with HTTP/2 keep-alive so multi-step tool loops reuse one connection
/// to `chatgpt.com` instead of cold-connecting across workers.
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .pool_idle_timeout(Duration::from_secs(90))
        .http2_keep_alive_interval(Duration::from_secs(30))
        .http2_keep_alive_while_idle(true)
        .build()
        .unwrap_or_else(|err| {
            tracing::warn!(op = "chatgpt_api.http_client", error = %err, "chatgpt-api: default http client fallback");
            reqwest::Client::new()
        })
}

/// `[saengharness] chatgpt_api` + `chatgpt_client_version`.
pub struct Config {
    pub enabled: bool,
    pub client_version: String,
}

impl Config {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            enabled: settings.bool(keys::SAENGHARNESS_CHATGPT_API),
            client_version: settings.str(keys::SAENGHARNESS_CHATGPT_CLIENT_VERSION),
        }
    }
}

/// `auth.json` under env `CODEX_HOME`, else `<home>/.codex` (the CLI's own rule).
pub fn auth_path(home: &Path) -> PathBuf {
    // config-ok: the Codex CLI's own env, not a bot setting
    let codex_home = std::env::var("CODEX_HOME").ok(); // silent-ok: unset = `<home>/.codex`
    token::path_in(home, codex_home.as_deref())
}

/// Whether a provider `base_url` points at this endpoint on the bot's socket (`bot_url` =
/// `http://127.0.0.1:<port>`); the `/chatgpt/v1` prefix keeps it clear of `cc_api::serves`.
pub fn serves(base_url: &str, bot_url: &str) -> bool {
    crate::api_proxy::serves(base_url, bot_url, "/chatgpt/v1")
}

use crate::api_proxy::listed as is;

/// The effort a model takes: `ultra` on a [`NO_ULTRA`] model becomes `max`; anything else is left
/// for upstream to judge. `None` = unchanged.
pub fn clamp_effort(model: &str, effort: &str) -> Option<&'static str> {
    crate::api_proxy::clamp_effort(model, effort, "ultra", &NO_ULTRA, "max")
}

/// The efforts upstream offers for `model`.
pub fn efforts_of(model: &str) -> &'static [&'static str] {
    if is(&NO_ULTRA, model) {
        &EFFORTS[..5]
    } else {
        &EFFORTS
    }
}

/// The model's context window.
pub fn context_window(model: &str) -> u64 {
    if is(&WIDE_WINDOW, model) {
        500_000
    } else {
        272_000
    }
}

/// The upstream request headers (names and values; the token is the caller's). No account id =
/// no `chatgpt-account-id` header.
pub fn upstream_headers(
    access_token: &str,
    account_id: &str,
    version: &str,
) -> Vec<(&'static str, String)> {
    let mut headers = vec![
        ("Authorization", format!("Bearer {access_token}")),
        ("originator", "codex_cli_rs".to_owned()),
        ("version", version.to_owned()),
        (
            "User-Agent",
            format!(
                "codex_cli_rs/{version} ({}; {})",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
        ),
        ("Content-Type", "application/json".to_owned()),
        ("Accept", "text/event-stream".to_owned()),
    ];
    if !account_id.is_empty() {
        headers.push(("chatgpt-account-id", account_id.to_owned()));
    }
    headers
}

/// Upstream headers for a `/codex/responses` chat turn: [`upstream_headers`] plus sticky-routing
/// `session_id` and per-turn `x-codex-turn-state` when available.
pub fn chat_headers(
    access_token: &str,
    account_id: &str,
    version: &str,
    session_id: Option<&str>,
    turn_state: Option<&str>,
) -> Vec<(&'static str, String)> {
    let mut headers = upstream_headers(access_token, account_id, version);
    if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
        headers.push((SESSION_ID_HEADER, sid.to_owned()));
    }
    if let Some(state) = turn_state.filter(|s| !s.is_empty()) {
        headers.push((TURN_STATE_HEADER, state.to_owned()));
    }
    headers
}

#[derive(Debug, Clone)]
struct TurnStateEntry {
    turn_id: Option<String>,
    account_id: String,
    token: String,
    updated: Instant,
}

#[derive(Debug, Default)]
pub(crate) struct TurnStateCache {
    entries: HashMap<String, TurnStateEntry>,
}

impl TurnStateCache {
    fn prune(&mut self, now: Instant) {
        self.entries
            .retain(|_, entry| now.saturating_duration_since(entry.updated) < TURN_STATE_TTL);
    }

    pub(crate) fn get_for_turn(
        &mut self,
        session_id: &str,
        turn_id: Option<&str>,
        account_id: &str,
        last_is_user: bool,
    ) -> Option<String> {
        let now = Instant::now();
        self.prune(now);
        let matches = match self.entries.get(session_id) {
            Some(entry) if entry.account_id != account_id => false,
            Some(entry) => match turn_id {
                Some(tid) => entry.turn_id.as_deref() == Some(tid),
                None => !last_is_user,
            },
            None => return None,
        };
        if matches {
            self.entries.get(session_id).map(|e| e.token.clone())
        } else {
            self.entries.remove(session_id);
            None
        }
    }

    /// First-write-only per `(session_id, turn_id, account_id)` logical turn.
    pub(crate) fn save_if_empty(
        &mut self,
        session_id: &str,
        turn_id: Option<&str>,
        account_id: &str,
        token: String,
    ) -> bool {
        if token.is_empty() {
            return false;
        }
        let now = Instant::now();
        self.prune(now);
        if let Some(existing) = self.entries.get(session_id)
            && existing.account_id == account_id
            && existing.turn_id.as_deref() == turn_id
        {
            return false;
        }
        if self.entries.len() >= TURN_STATE_CAP
            && !self.entries.contains_key(session_id)
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.updated)
                .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(
            session_id.to_owned(),
            TurnStateEntry {
                turn_id: turn_id.map(str::to_owned),
                account_id: account_id.to_owned(),
                token,
                updated: now,
            },
        );
        true
    }
}

type ReasoningKey = (String, String, String);

/// Bounded ring cache of encrypted reasoning items keyed by `(session_id, account_id, call_id)`.
#[derive(Debug, Default)]
pub(crate) struct ReasoningCache {
    map: HashMap<ReasoningKey, Vec<Value>>,
    order: VecDeque<ReasoningKey>,
}

impl ReasoningCache {
    pub(crate) fn get(
        &self,
        session_id: &str,
        account_id: &str,
        call_id: &str,
    ) -> Option<Vec<Value>> {
        self.map
            .get(&(
                session_id.to_owned(),
                account_id.to_owned(),
                call_id.to_owned(),
            ))
            .cloned()
    }

    pub(crate) fn insert(
        &mut self,
        session_id: &str,
        account_id: &str,
        call_id: String,
        items: Vec<Value>,
    ) {
        if items.is_empty() || call_id.is_empty() {
            return;
        }
        let key = (session_id.to_owned(), account_id.to_owned(), call_id);
        if let std::collections::hash_map::Entry::Occupied(mut entry) = self.map.entry(key.clone())
        {
            entry.insert(items);
            return;
        }
        while self.order.len() >= REASONING_CACHE_CAP {
            if let Some(evicted) = self.order.pop_front() {
                self.map.remove(&evicted);
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, items);
    }
}

pub struct Api {
    port: u16,
    upstream: String,
    http: reqwest::Client,
    auth_path: PathBuf,
    version: String,
    /// Last known good credentials.
    tokens: Mutex<Option<token::Creds>>,
    /// One refresh at a time in this process (a rotated refresh token is single-use).
    refresh_lock: tokio::sync::Mutex<()>,
    /// Per-session first-write-only `x-codex-turn-state` sticky routing tokens.
    turn_states: Arc<Mutex<TurnStateCache>>,
    /// Bounded cache of encrypted reasoning items to replay before `function_call`.
    reasoning: Arc<Mutex<ReasoningCache>>,
    /// Persistent WebSocket pool keyed by `(session_uuid, account_id)`.
    ws_pool: Arc<ws::WsPool>,
    /// Whether to try WebSocket primary before HTTP/2 SSE fallback (true in production).
    ws_enabled: bool,
    /// `cc_api::UPSTREAM_IDLE`; tests shorten it.
    idle: std::time::Duration,
}

impl Api {
    pub fn new(port: u16, http: reqwest::Client, auth_path: PathBuf, version: &str) -> Self {
        Self {
            port,
            upstream: UPSTREAM.to_owned(),
            http,
            auth_path,
            version: version.trim().to_owned(),
            tokens: Mutex::new(None),
            refresh_lock: tokio::sync::Mutex::new(()),
            turn_states: Arc::new(Mutex::new(TurnStateCache::default())),
            reasoning: Arc::new(Mutex::new(ReasoningCache::default())),
            ws_pool: Arc::new(ws::WsPool::default()),
            ws_enabled: true,
            idle: crate::cc_api::UPSTREAM_IDLE,
        }
    }

    /// Test/smoke seam: disable or enable WebSocket primary (false forces HTTP/2 SSE directly).
    pub fn with_ws(mut self, enabled: bool) -> Self {
        self.ws_enabled = enabled;
        self
    }

    /// Test seam: point the endpoint at a stub upstream (`<stub>/backend-api`-like base).
    pub fn with_upstream(mut self, upstream: impl Into<String>) -> Self {
        self.upstream = upstream.into();
        self
    }

    /// Test seam: a short `cc_api::UPSTREAM_IDLE`.
    pub fn with_idle(mut self, idle: std::time::Duration) -> Self {
        self.idle = idle;
        self
    }

    fn cached(&self) -> Option<token::Creds> {
        // silent-ok: a poisoned cache only costs one extra read of auth.json
        self.tokens.lock().ok()?.clone()
    }

    fn cache(&self, creds: &token::Creds) {
        // The tokens never reach a log line: every holder of the global redactor masks them.
        for secret in [&creds.access_token, &creds.refresh_token, &creds.id_token] {
            common::redact::global().add_value(secret);
        }
        // silent-ok: a poisoned cache only costs one extra read of auth.json
        if let Ok(mut tokens) = self.tokens.lock() {
            *tokens = Some(creds.clone());
        }
    }
}

/// Behind [`crate::lan::loopback_guard`]: loopback, or a LAN peer's IP literal.
pub fn routes(api: Arc<Api>) -> Router {
    let guard = crate::lan::ProxyGuard {
        port: api.port,
        lan: true,
        message: "host or origin",
        op: "chatgpt_api.guard",
    };
    let router = Router::new()
        .route("/chatgpt/v1/chat/completions", post(chat))
        .route("/chatgpt/v1/models", get(models))
        .route("/chatgpt/v1/usage", get(usage));
    crate::api_proxy::guarded(router, guard).with_state(api)
}

use crate::api_proxy::error_body;
use crate::api_proxy::oauth::now_ms;

/// `GET /chatgpt/v1/models`: the taxonomy's ChatGPT models (the names every renderer shows), with
/// the window and the efforts upstream offers each.
async fn models() -> Response {
    let data: Vec<Value> = crate::backend_taxonomy::ANVIL_PROVIDERS
        .iter()
        .filter(|provider| provider.key == PROVIDER)
        .flat_map(|provider| provider.models.iter())
        .map(|model| {
            json!({
                "id": model.id,
                "object": "model",
                "owned_by": "openai",
                "name": model.display,
                "context_window": context_window(model.id),
                "reasoning_efforts": efforts_of(model.id),
            })
        })
        .collect();
    axum::Json(json!({"object": "list", "data": data})).into_response()
}

/// The plan's 5 h and weekly windows of `GET /backend-api/wham/usage` (recorded 2026-11-19,
/// `tests/fixtures/chatgpt_wham_usage.json`): each `rate_limit.*_window` with `used_percent`,
/// named by its `limit_window_seconds` (<= 6 h = 5h, <= 8 d = 7d), reset = `reset_at` (unix s).
/// No window with a percent: `Err` (the reason), never a guessed bar.
pub fn parse_usage(body: &Value) -> Result<crate::claude::usage::Limits, String> {
    let mut limits = crate::claude::usage::Limits::default();
    for key in ["primary_window", "secondary_window"] {
        let window = &body["rate_limit"][key];
        let Some(percent) = window["used_percent"].as_f64() else {
            continue;
        };
        let percent = (percent.round() as i64).clamp(0, 100);
        let reset = window["reset_at"].as_i64();
        match window["limit_window_seconds"].as_i64().unwrap_or(0) {
            1..=21_600 => {
                limits.five_hour = Some(percent);
                limits.resets.five_hour = reset;
            }
            21_601..=691_200 => {
                limits.seven_day = Some(percent);
                limits.resets.seven_day = reset;
            }
            _ => {}
        }
    }
    if limits.five_hour.is_none() && limits.seven_day.is_none() {
        return Err("no rate_limit window with used_percent".into());
    }
    Ok(limits)
}

/// How long the usage call may take (the card waits on it at job start).
const USAGE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// `GET /chatgpt/v1/usage`: upstream `GET /wham/usage` with the login (the same refresh path as a
/// turn), passed through as is; the bot's `chatgpt_limits` reads it.
async fn usage(State(api): State<Arc<Api>>) -> Response {
    let url = format!("{}/wham/usage", api.upstream);
    let response = match authorized(&api, "chatgpt_api.usage", |creds| {
        let mut request = api.http.get(&url).timeout(USAGE_TIMEOUT);
        for (name, value) in upstream_headers(&creds.access_token, &creds.account_id, &api.version)
        {
            request = request.header(name, value);
        }
        async move { request.send().await.map_err(|err| err.to_string()) }
    })
    .await
    {
        Ok(response) => response,
        Err(reply) => return *reply,
    };
    let status = response.status();
    let text = match response.text().await {
        Ok(text) => text,
        Err(err) => {
            tracing::warn!(op = "chatgpt_api.usage", error = %err, "chatgpt-api: usage body unreadable");
            return error_body(
                StatusCode::BAD_GATEWAY,
                format!("upstream body: {err}"),
                "upstream_error",
            );
        }
    };
    tracing::info!(
        op = "chatgpt_api.usage",
        status = status.as_u16(),
        "chatgpt-api: usage answered"
    );
    Response::builder()
        .status(status.as_u16())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(text))
        .unwrap_or_else(|_| error_body(StatusCode::BAD_GATEWAY, "response body", "api_error"))
}

/// The bot's side of `GET <base_url>/usage` (`base_url` = the profile's
/// `http://127.0.0.1:<port>/chatgpt/v1`): the 5h + 7d bars, else `None` with an INFO line naming
/// why (the card then draws no ChatGPT bar; the turn is untouched).
pub async fn fetch_limits(base_url: &str) -> Option<crate::claude::usage::Limits> {
    let url = format!("{}/usage", base_url.trim().trim_end_matches('/'));
    let outcome = async {
        let client = reqwest::Client::builder()
            .timeout(USAGE_TIMEOUT * 2)
            .build()
            .map_err(|e| e.to_string())?;
        let response = client.get(&url).send().await.map_err(|e| e.to_string())?;
        let status = response.status();
        let body: Value = response.json().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("status {}: {body}", status.as_u16()));
        }
        parse_usage(&body)
    }
    .await;
    match outcome {
        Ok(limits) => Some(limits),
        Err(reason) => {
            let reason: String = reason.chars().take(300).collect();
            tracing::info!(op = "chatgpt_usage.fetch", url = %url, reason = %reason, "chatgpt-usage: no bars");
            None
        }
    }
}

async fn refresh(api: &Api, creds: &token::Creds) -> Result<token::Creds, String> {
    if creds.refresh_token.is_empty() || creds.client_id.is_empty() {
        return Err("auth.json has no refresh_token or client_id; run `codex login`".into());
    }
    let response = api
        .http
        .post(token::token_url(&creds.issuer))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(token::refresh_form(&creds.refresh_token, &creds.client_id))
        .send()
        .await
        .map_err(|err| err.to_string())?;
    let status = response.status();
    let text = response.text().await.map_err(|err| err.to_string())?;
    if !status.is_success() {
        let reason = common::redact::global().redact(&text.chars().take(300).collect::<String>());
        return Err(format!("{}: {reason}", status.as_u16()));
    }
    let body: Value =
        serde_json::from_str(&text).map_err(|err| format!("refresh response: {err}"))?;
    token::parse_refresh(&body, creds, now_ms())
        .ok_or_else(|| "refresh response carried no access_token".to_string())
}

/// The login. `rejected` = the access token upstream just answered 401 for: refresh even when
/// the clock says it is fresh, unless the file already holds another one (the CLI refreshed).
/// The error is the boxed reply to send.
async fn login(api: &Api, rejected: Option<&str>) -> Result<token::Creds, Box<Response>> {
    let now = now_ms();
    if rejected.is_none()
        && let Some(creds) = api.cached()
        && token::fresh(creds.expires_at_ms, now)
    {
        return Ok(creds);
    }
    let _serial = api.refresh_lock.lock().await;
    // Re-read under the lock: the CLI or a turn that held the lock first may have refreshed.
    let creds = token::read(&api.auth_path).map_err(|reason| {
        tracing::error!(op = "chatgpt_api.token", path = %api.auth_path.display(), reason = %reason, "chatgpt-api: no usable login");
        Box::new(error_body(
            StatusCode::UNAUTHORIZED,
            reason,
            "authentication_error",
        ))
    })?;
    let replaced = rejected.is_some_and(|old| old != creds.access_token);
    if replaced || (rejected.is_none() && token::fresh(creds.expires_at_ms, now)) {
        api.cache(&creds);
        return Ok(creds);
    }
    let reason = if rejected.is_some() {
        "upstream 401"
    } else {
        "expires within 5 min"
    };
    match refresh(api, &creds).await {
        Ok(next) => {
            if let Err(err) = token::write(&api.auth_path, &next, now_ms()) {
                tracing::warn!(op = "chatgpt_api.refresh", error = %err, "chatgpt-api: refreshed token not written back");
            }
            api.cache(&next);
            tracing::info!(
                op = "chatgpt_api.refresh",
                outcome = "ok",
                reason,
                rotated = next.refresh_token != creds.refresh_token,
                expires_at_ms = next.expires_at_ms,
                "chatgpt-api: token refreshed"
            );
            Ok(next)
        }
        Err(err) => {
            tracing::warn!(op = "chatgpt_api.refresh", outcome = "failed", reason, error = %err, "chatgpt-api: token refresh failed");
            Err(Box::new(error_body(
                StatusCode::UNAUTHORIZED,
                format!("chatgpt token refresh failed: {err}; run `codex login`"),
                "authentication_error",
            )))
        }
    }
}

/// One upstream call with the login, retried once after a refresh on 401. `send` builds and sends
/// the request; its `Err` (transport) becomes a 502 `upstream_error`.
async fn authorized<F, Fut>(
    api: &Api,
    op: &str,
    send: F,
) -> Result<reqwest::Response, Box<Response>>
where
    F: Fn(token::Creds) -> Fut,
    Fut: std::future::Future<Output = Result<reqwest::Response, String>>,
{
    let mut creds = login(api, None).await?;
    let mut retried = false;
    loop {
        let response = send(creds.clone()).await.map_err(|err| {
            tracing::warn!(op, error = %err, "chatgpt-api: upstream unreachable");
            Box::new(error_body(
                StatusCode::BAD_GATEWAY,
                format!("upstream: {err}"),
                "upstream_error",
            ))
        })?;
        if response.status() == StatusCode::UNAUTHORIZED && !retried {
            retried = true;
            tracing::info!(op, "chatgpt-api: upstream 401, refreshing once");
            creds = login(api, Some(&creds.access_token)).await?;
            continue;
        }
        return Ok(response);
    }
}

/// The thread key of a `saengharness-thread-<id>` bearer (the upstream prompt-cache key and the
/// log's attribution; one login on disk).
fn thread_key_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        // silent-ok: a non-ASCII or foreign key is the no-thread case
        .ok()?
        .strip_prefix("Bearer ")
        .filter(|key| key.starts_with("saengharness-thread-"))
        .map(str::to_owned)
}

fn header_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)?
        .to_str()
        // silent-ok: non-ASCII internal header is ignored
        .ok()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn save_captured_reasoning(
    cache: &Arc<Mutex<ReasoningCache>>,
    session_id: Option<&str>,
    account_id: &str,
    items: Vec<(String, Vec<Value>)>,
) {
    let Some(sid) = session_id else {
        return;
    };
    if items.is_empty() {
        return;
    }
    // silent-ok: poisoned reasoning cache only skips caching reasoning for this step
    if let Ok(mut guard) = cache.lock() {
        for (call_id, reasoning) in items {
            guard.insert(sid, account_id, call_id, reasoning);
        }
    }
}

async fn chat(State(api): State<Arc<Api>>, headers: HeaderMap, body: Bytes) -> Response {
    let thread = thread_key_of(&headers);
    let agent = header_value(&headers, AGENT_HEADER);
    let turn_id = header_value(&headers, TURN_HEADER);
    let session_id = thread.as_deref().map(|t| session_uuid(t, agent.as_deref()));

    // Validate the incoming request body first so bad requests still answer 400 before login.
    let cached_account = api
        .cached()
        .map(|c| c.account_id)
        // silent-ok: Option, uncached login falls back to empty account_id before login()
        .unwrap_or_default();
    let lookup_account = if cached_account.is_empty() {
        // Peek auth.json account_id if readable so the very first request after boot still uses the
        // right key; login() below handles errors and refresh authoritatively.
        token::read(&api.auth_path)
            .map(|c| c.account_id)
            // silent-ok: login() right below reports any missing/corrupt auth.json as 401
            .unwrap_or_default()
    } else {
        cached_account
    };
    let prepared = {
        let reasoning_cache = api.reasoning.clone();
        let sid_ref = session_id.as_deref();
        let acct_ref = lookup_account.as_str();
        let lookup = |call_id: &str| -> Option<Vec<Value>> {
            let sid = sid_ref?;
            // silent-ok: poisoned reasoning cache falls back to omitting reasoning replay
            reasoning_cache.lock().ok()?.get(sid, acct_ref, call_id)
        };
        match request::build_with_reasoning(&body, session_id.as_deref(), &lookup) {
            Ok(prepared) => prepared,
            Err(reason) => {
                return error_body(StatusCode::BAD_REQUEST, reason, "invalid_request_error");
            }
        }
    };

    let started = std::time::Instant::now();
    if api.ws_enabled
        && let Some(sid) = session_id.as_deref()
    {
        let mut creds = match login(&api, None).await {
            Ok(creds) => creds,
            Err(reply) => return *reply,
        };
        let mut retried = false;
        loop {
            let turn_state = api
                .turn_states
                .lock()
                // silent-ok: poisoned turn-state cache falls back to omitting turn state
                .ok()
                .and_then(|mut guard| {
                    guard.get_for_turn(
                        sid,
                        turn_id.as_deref(),
                        &creds.account_id,
                        prepared.last_is_user,
                    )
                });
            let ctx = ws::OpenCtx {
                upstream: &api.upstream,
                version: &api.version,
                idle: api.idle,
                creds: &creds,
                session_id: sid,
                turn_id: turn_id.as_deref(),
                turn_state: turn_state.as_deref(),
                prepared: &prepared,
            };
            match ws::try_open(&ctx, &api.ws_pool, &api.turn_states, &api.reasoning).await {
                ws::OpenOutcome::Opened(opened) => {
                    tracing::info!(
                        op = "chatgpt_api.chat",
                        transport = "ws",
                        reused = opened.reused,
                        incremental = opened.incremental,
                        model = %prepared.model,
                        effort = ?prepared.effort,
                        thread = ?thread,
                        agent = ?agent,
                        session_uuid = %sid,
                        turn_state_sent = opened.turn_state_sent,
                        turn_state_saved = opened.turn_state_saved,
                        primary_used_pct = ?opened.primary_used_pct,
                        stream = prepared.stream,
                        ms = started.elapsed().as_millis() as u64,
                        "chatgpt-api: turn opened"
                    );
                    return ws::finish_turn(
                        *opened,
                        api.idle,
                        api.ws_pool.clone(),
                        api.turn_states.clone(),
                        api.reasoning.clone(),
                    )
                    .await;
                }
                ws::OpenOutcome::Unauthorized if !retried => {
                    retried = true;
                    tracing::info!(
                        op = "chatgpt_api.ws",
                        "chatgpt-api: upstream ws 401, refreshing once"
                    );
                    creds = match login(&api, Some(&creds.access_token)).await {
                        Ok(next) => next,
                        Err(reply) => return *reply,
                    };
                }
                ws::OpenOutcome::Unauthorized => {
                    tracing::info!(
                        op = "chatgpt_api.ws",
                        reason = "ws 401 after refresh",
                        next = "fallback_http",
                        "chatgpt-api: falling back to http"
                    );
                    break;
                }
                ws::OpenOutcome::Fallback(reason) => {
                    tracing::info!(
                        op = "chatgpt_api.ws",
                        reason = %reason,
                        next = "fallback_http",
                        "chatgpt-api: falling back to http"
                    );
                    break;
                }
            }
        }
    }

    let url = format!("{}/codex/responses", api.upstream);
    let sent_turn_state = Arc::new(Mutex::new(false));
    let used_account = Arc::new(Mutex::new(lookup_account));
    let response = match authorized(&api, "chatgpt_api.chat", |creds| {
        let turn_state = session_id.as_deref().and_then(|sid| {
            // silent-ok: poisoned turn-state cache falls back to omitting turn state
            api.turn_states.lock().ok()?.get_for_turn(
                sid,
                turn_id.as_deref(),
                &creds.account_id,
                prepared.last_is_user,
            )
        });
        // silent-ok: recording observability flags only
        if let Ok(mut flag) = sent_turn_state.lock() {
            *flag = turn_state.is_some();
        }
        // silent-ok: recording active account id for cache writes
        if let Ok(mut acct) = used_account.lock() {
            *acct = creds.account_id.clone();
        }
        let mut request = api.http.post(&url).body(prepared.body.clone());
        if !prepared.stream {
            request = request.timeout(crate::cc_api::NONSTREAM_TIMEOUT);
        }
        for (name, value) in chat_headers(
            &creds.access_token,
            &creds.account_id,
            &api.version,
            session_id.as_deref(),
            turn_state.as_deref(),
        ) {
            request = request.header(name, value);
        }
        let idle = api.idle;
        async move {
            match tokio::time::timeout(idle, request.send()).await {
                Ok(sent) => sent.map_err(|err| err.to_string()),
                // silent-ok: the elapsed timer becomes the 502 `upstream_error` the client gets
                Err(_) => Err(format!("no answer headers for {} s", idle.as_secs_f64())),
            }
        }
    })
    .await
    {
        Ok(response) => response,
        Err(reply) => return *reply,
    };
    let status = response.status();
    if !status.is_success() {
        let retry_after = response.headers().get(header::RETRY_AFTER).cloned();
        let text = response.text().await.unwrap_or_else(|err| {
            tracing::warn!(op = "chatgpt_api.chat", error = %err, "chatgpt-api: upstream error body unreadable");
            String::new()
        });
        let detail: String = text.chars().take(2000).collect();
        tracing::warn!(op = "chatgpt_api.chat", model = %prepared.model, thread = ?thread, agent = ?agent, status = status.as_u16(), body = %detail.chars().take(300).collect::<String>(), "chatgpt-api: upstream refused the turn");
        let mut reply = error_body(
            StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
            detail,
            "api_error",
        );
        if let Some(value) = retry_after {
            reply.headers_mut().insert(header::RETRY_AFTER, value);
        }
        return reply;
    }
    let active_account = used_account
        .lock()
        .map(|g| g.clone())
        // silent-ok: poisoned flag only affects cache key attribution
        .unwrap_or_default();
    let turn_state_saved = match (
        session_id.as_deref(),
        response
            .headers()
            .get(TURN_STATE_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty()),
    ) {
        (Some(sid), Some(token)) => api
            .turn_states
            .lock()
            // silent-ok: poisoned turn-state cache only skips saving sticky token
            .map(|mut guard| {
                guard.save_if_empty(sid, turn_id.as_deref(), &active_account, token.to_owned())
            })
            .unwrap_or(false),
        _ => false,
    };
    let turn_state_sent = sent_turn_state
        .lock()
        .map(|g| *g)
        // silent-ok: poisoned flag only affects INFO telemetry
        .unwrap_or(false);
    let primary_used_pct = response
        .headers()
        .get("x-codex-primary-used-percent")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    tracing::info!(
        op = "chatgpt_api.chat",
        transport = "http",
        model = %prepared.model,
        effort = ?prepared.effort,
        thread = ?thread,
        agent = ?agent,
        session_uuid = ?session_id,
        turn_state_sent,
        turn_state_saved,
        primary_used_pct = ?primary_used_pct,
        stream = prepared.stream,
        ms = started.elapsed().as_millis() as u64,
        "chatgpt-api: turn opened"
    );
    if prepared.stream {
        streamed(
            response,
            prepared.model,
            api.idle,
            api.reasoning.clone(),
            session_id,
            active_account,
        )
    } else {
        collected(
            response,
            &prepared.model,
            api.idle,
            &api.reasoning,
            session_id.as_deref(),
            &active_account,
        )
        .await
    }
}

/// A one-shot caller: read the upstream stream to its end event, answer one completion.
async fn collected(
    response: reqwest::Response,
    model: &str,
    idle: std::time::Duration,
    reasoning: &Arc<Mutex<ReasoningCache>>,
    session_id: Option<&str>,
    account_id: &str,
) -> Response {
    let mut parser = crate::cc_api::stream::SseParser::default();
    let mut chunks = response.bytes_stream();
    while let Some(chunk) = crate::cc_api::next_chunk(&mut chunks, idle).await {
        let bytes = match chunk {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::warn!(op = "chatgpt_api.chat", error = %err, "chatgpt-api: upstream stream broke");
                return error_body(
                    StatusCode::BAD_GATEWAY,
                    format!("upstream: {err}"),
                    "upstream_error",
                );
            }
        };
        for (event, data) in parser.feed_bytes(&bytes) {
            match stream::finished(&event, &data) {
                Some(Ok(done)) => {
                    let mut translator = stream::Translator::new(model);
                    let body = translator.completion(&done);
                    save_captured_reasoning(
                        reasoning,
                        session_id,
                        account_id,
                        translator.take_captured_reasoning(),
                    );
                    return axum::Json(body).into_response();
                }
                Some(Err(err_text)) => {
                    tracing::warn!(op = "chatgpt_api.chat", error = %err_text, "chatgpt-api: upstream failed the turn");
                    return error_body(StatusCode::BAD_GATEWAY, err_text, "api_error");
                }
                None => {}
            }
        }
    }
    tracing::warn!(
        op = "chatgpt_api.chat",
        "chatgpt-api: upstream stream ended without a response"
    );
    error_body(
        StatusCode::BAD_GATEWAY,
        "upstream: the stream ended without a response",
        "upstream_error",
    )
}

/// A streaming caller: translate every upstream event; an event with nothing to translate goes
/// out as a keepalive so the harness idle guard judges the upstream, not the translation.
fn streamed(
    response: reqwest::Response,
    model: String,
    idle: std::time::Duration,
    reasoning: Arc<Mutex<ReasoningCache>>,
    session_id: Option<String>,
    account_id: String,
) -> Response {
    let mut translator = stream::Translator::new(&model);
    let relay = crate::api_proxy::relay::Events::new(move |event: &str, data: &Value| {
        let chunks = translator.event(event, data);
        let captured = translator.take_captured_reasoning();
        if !captured.is_empty() {
            save_captured_reasoning(&reasoning, session_id.as_deref(), &account_id, captured);
        }
        chunks
    });
    crate::api_proxy::relay_sse(
        response.bytes_stream(),
        idle,
        "chatgpt_api.chat",
        relay,
        StatusCode::BAD_GATEWAY,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Seen {
        hits: AtomicUsize,
        refreshes: AtomicUsize,
        authorization: Mutex<Vec<String>>,
        headers: Mutex<Vec<(String, String)>>,
        body: Mutex<Value>,
        form: Mutex<String>,
    }

    const SSE: &str = concat!(
        "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"model\":\"gpt-6.2-sol\"}}\n\n",
        "event: response.in_progress\ndata: {\"type\":\"response.in_progress\"}\n\n",
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"Pong\"}\n\n",
        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"model\":\"gpt-6.2-sol\",\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"Pong\"}]}],\"usage\":{\"input_tokens\":142,\"output_tokens\":6}}}\n\n",
    );

    /// A stub ChatGPT backend + issuer: `/backend-api/codex/responses` answers 401 for the old
    /// token (when `reject_old`), else [`SSE`] (or a `response.failed` for model `fail`, or an
    /// empty stream for model `empty`); `/oauth/token` rotates both tokens.
    async fn stub(seen: Arc<Seen>, reject_old: bool, old: String) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (chat_seen, usage_seen, token_seen) = (seen.clone(), seen.clone(), seen.clone());
        let (chat_old, usage_old) = (format!("Bearer {old}"), format!("Bearer {old}"));
        let app = Router::new()
            .route(
                "/backend-api/codex/responses",
                post(move |headers: HeaderMap, body: Bytes| {
                    let (seen, old) = (chat_seen.clone(), chat_old.clone());
                    async move {
                        seen.hits.fetch_add(1, Ordering::SeqCst);
                        let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
                        seen.authorization.lock().unwrap().push(auth.clone());
                        *seen.headers.lock().unwrap() = headers
                            .iter()
                            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().to_owned()))
                            .collect();
                        let parsed: Value = serde_json::from_slice(&body).unwrap();
                        *seen.body.lock().unwrap() = parsed.clone();
                        if reject_old && auth == old {
                            return (StatusCode::UNAUTHORIZED, "{\"detail\":\"expired\"}").into_response();
                        }
                        let sse = match parsed["model"].as_str() {
                            Some("fail") => "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"quota\"}}}\n\n",
                            Some("empty") => "data: {\"type\":\"response.in_progress\"}\n\n",
                            Some("limited") => {
                                return (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, "30")], "{\"detail\":\"usage limit\"}").into_response();
                            }
                            _ => SSE,
                        };
                        ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
                    }
                }),
            )
            .route(
                "/backend-api/wham/usage",
                get(move |headers: HeaderMap| {
                    let (seen, old) = (usage_seen.clone(), usage_old.clone());
                    async move {
                        let auth = headers.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or_default();
                        seen.authorization.lock().unwrap().push(auth.to_owned());
                        if reject_old && auth == old {
                            return (StatusCode::UNAUTHORIZED, "{}").into_response();
                        }
                        include_str!("../../../../tests/fixtures/chatgpt_wham_usage.json").into_response()
                    }
                }),
            )
            .route(
                "/oauth/token",
                post(move |body: String| {
                    let seen = token_seen.clone();
                    async move {
                        seen.refreshes.fetch_add(1, Ordering::SeqCst);
                        *seen.form.lock().unwrap() = body;
                        let access = token::tests::jwt(&json!({"exp": 4_102_444_800i64}));
                        axum::Json(json!({"access_token": access, "refresh_token": "rt-new", "id_token": "id-new"}))
                    }
                }),
            );
        tokio::spawn(async move {
            // silent-ok: the stub dies with the test runtime
            let _ = axum::serve(listener, app).await;
        });
        base
    }

    /// An auth.json whose issuer is the stub; `exp` = the access token's expiry (unix s).
    fn auth_file(dir: &Path, issuer: &str, exp: i64) -> (PathBuf, String) {
        let path = dir.join("auth.json");
        let access = token::tests::jwt(&json!({"exp": exp, "client_id": "app_X"}));
        let doc = json!({"auth_mode": "chatgpt", "OPENAI_API_KEY": null, "tokens": {
            "id_token": "id-old", "access_token": access, "refresh_token": "rt-old",
            "oauth_provenance": {"issuer": issuer, "client_id": "app_X"}, "account_id": "acc-1"
        }, "last_refresh": "2026-11-19T00:00:00Z"});
        std::fs::write(&path, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
        (path, access)
    }

    async fn serve(api: impl FnOnce(u16) -> Api) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = routes(Arc::new(api(port)));
        tokio::spawn(async move {
            // silent-ok: the server dies with the test runtime
            let _ = axum::serve(listener, app).await;
        });
        port
    }

    /// A served route on a stub upstream: (port, seen, auth path, old access token, dir).
    async fn rig(
        reject_old: bool,
        exp: i64,
    ) -> (u16, Arc<Seen>, PathBuf, String, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let seen = Arc::new(Seen::default());
        // The stub needs the old token and the file needs the stub's address: write the file with
        // a placeholder issuer, start the stub, then point the issuer at it.
        let (path, old) = auth_file(dir.path(), "http://unset", exp);
        let base = stub(seen.clone(), reject_old, old.clone()).await;
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("http://unset", &base);
        std::fs::write(&path, text).unwrap();
        let auth = path.clone();
        let port = serve(|port| {
            Api::new(port, reqwest::Client::new(), auth, " 0.170.0 ")
                .with_upstream(format!("{base}/backend-api"))
        })
        .await;
        (port, seen, path, old, dir)
    }

    async fn post_chat(port: u16, body: Value) -> reqwest::Response {
        reqwest::Client::new()
            .post(format!(
                "http://127.0.0.1:{port}/chatgpt/v1/chat/completions"
            ))
            .bearer_auth("saengharness-thread-42")
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    const FUTURE: i64 = 4_102_444_800;

    #[test]
    fn ultra_is_clamped_to_max_on_the_luna_models_only_and_windows_follow_the_model() {
        assert_eq!(clamp_effort("gpt-6-luna", "ultra"), Some("max"));
        assert_eq!(clamp_effort("GPT-5.6-Luna", "ultra"), Some("max"));
        assert_eq!(clamp_effort("gpt-6-luna", "max"), None);
        assert_eq!(clamp_effort("gpt-6.2-sol", "ultra"), None);
        assert_eq!(
            efforts_of("gpt-5.6-luna"),
            ["low", "medium", "high", "xhigh", "max"]
        );
        assert_eq!(efforts_of("gpt-6.2-sol"), EFFORTS);
        assert_eq!(context_window("gpt-6.2-sol"), 500_000);
        assert_eq!(context_window("gpt-6.1-terra"), 500_000);
        assert_eq!(context_window("gpt-6-sol"), 272_000);
    }

    #[test]
    fn the_upstream_headers_carry_the_login_account_and_cli_identity() {
        let headers = upstream_headers("tok", "acc", "0.170.0");
        assert!(headers.contains(&("Authorization", "Bearer tok".to_string())));
        assert!(headers.contains(&("chatgpt-account-id", "acc".to_string())));
        assert!(headers.contains(&("originator", "codex_cli_rs".to_string())));
        assert!(headers.contains(&("version", "0.170.0".to_string())));
        assert!(
            headers
                .iter()
                .any(|(n, v)| *n == "User-Agent" && v.starts_with("codex_cli_rs/0.170.0 ("))
        );
        assert!(
            !upstream_headers("tok", "", "1")
                .iter()
                .any(|(n, _)| *n == "chatgpt-account-id")
        );
    }

    #[test]
    fn only_a_base_url_under_chatgpt_is_this_endpoint() {
        let bot = "http://127.0.0.1:8766";
        assert!(serves("http://127.0.0.1:8766/chatgpt/v1", bot));
        assert!(serves("http://localhost:8766/chatgpt/v1/", bot));
        assert!(!serves("http://127.0.0.1:8766/grok/v1", bot));
        assert!(!crate::grok_api::serves(
            "http://127.0.0.1:8766/chatgpt/v1",
            bot
        ));
        assert!(!crate::cc_api::serves(
            "http://127.0.0.1:8766/chatgpt/v1",
            bot
        ));
        assert!(!serves("https://chatgpt.com/backend-api", bot));
        assert!(auth_path(Path::new("h")).ends_with("auth.json"));
    }

    /// Owner 2026-11-19: the card draws 5h + 7d bars with their resets from `wham/usage`.
    #[test]
    fn the_usage_answer_reads_as_the_5h_and_7d_windows_and_nothing_else_does() {
        let body: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/chatgpt_wham_usage.json"
        ))
        .unwrap();
        let limits = parse_usage(&body).unwrap();
        assert_eq!(limits.five_hour, Some(12));
        assert_eq!(limits.seven_day, Some(3));
        assert_eq!(limits.resets.five_hour, Some(1_795_087_585));
        assert_eq!(limits.resets.seven_day, Some(1_795_674_385));
        assert_eq!(limits.month, None);
        let mut only_week = body.clone();
        only_week["rate_limit"]["primary_window"]["used_percent"] = Value::Null;
        only_week["rate_limit"]["secondary_window"]["used_percent"] = json!(140.4);
        let limits = parse_usage(&only_week).unwrap();
        assert_eq!((limits.five_hour, limits.seven_day), (None, Some(100)));
        let mut odd = body.clone();
        odd["rate_limit"]["primary_window"]["limit_window_seconds"] = json!(2_592_000);
        odd["rate_limit"]["secondary_window"] = Value::Null;
        assert!(
            parse_usage(&odd)
                .unwrap_err()
                .contains("no rate_limit window")
        );
        assert!(parse_usage(&json!({})).is_err());
    }

    #[tokio::test]
    async fn a_streaming_turn_goes_out_as_responses_and_comes_back_as_openai_chunks() {
        let (port, seen, _path, old, _dir) = rig(false, FUTURE).await;
        let response = post_chat(
            port,
            json!({"model": "gpt-6-luna", "stream": true, "reasoning_effort": "ultra", "max_tokens": 5,
                   "messages": [{"role": "system", "content": "S"}, {"role": "user", "content": "Ping"}]}),
        )
        .await;
        assert_eq!(response.status(), 200);
        let text = response.text().await.unwrap();
        assert!(text.contains("\"content\":\"Pong\""), "{text}");
        assert!(text.contains("\"finish_reason\":\"stop\""), "{text}");
        assert!(text.contains("\"prompt_tokens\":142"), "{text}");
        assert!(
            text.contains("event: ping"),
            "the in_progress event became a keepalive"
        );
        assert!(text.trim_end().ends_with("data: [DONE]"));
        let body = seen.body.lock().unwrap().clone();
        assert_eq!(body["reasoning"]["effort"], "max", "ultra clamped on Luna");
        assert_eq!(body["instructions"], "S");
        assert_eq!(body["stream"], true);
        assert_eq!(body["store"], false);
        let expected_uuid = session_uuid("saengharness-thread-42", None);
        assert_eq!(body["prompt_cache_key"], expected_uuid);
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        assert!(body.get("max_tokens").is_none());
        let headers = seen.headers.lock().unwrap().clone();
        let header = |name: &str| {
            headers
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(header("authorization"), Some(format!("Bearer {old}")));
        assert_eq!(header("chatgpt-account-id").as_deref(), Some("acc-1"));
        assert_eq!(header("version").as_deref(), Some("0.170.0"));
        assert_eq!(
            header("session_id").as_deref(),
            Some(expected_uuid.as_str())
        );
        assert_eq!(seen.refreshes.load(Ordering::SeqCst), 0, "a fresh login");
    }

    #[tokio::test]
    async fn a_one_shot_turn_is_collected_into_one_completion() {
        let (port, _seen, _path, _old, _dir) = rig(false, FUTURE).await;
        let response = post_chat(
            port,
            json!({"model": "gpt-6.2-sol", "messages": [{"role": "user", "content": "Ping"}]}),
        )
        .await;
        assert_eq!(response.status(), 200);
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["object"], "chat.completion");
        assert_eq!(body["choices"][0]["message"]["content"], "Pong");
        assert_eq!(body["usage"]["total_tokens"], 148);
        let failed = post_chat(port, json!({"model": "fail", "messages": []})).await;
        assert_eq!(failed.status(), 502);
        let failed: Value = failed.json().await.unwrap();
        assert_eq!(failed["error"]["message"], "quota");
        let empty = post_chat(port, json!({"model": "empty", "messages": []})).await;
        assert_eq!(empty.status(), 502);
        let empty: Value = empty.json().await.unwrap();
        assert!(
            empty["error"]["message"]
                .as_str()
                .unwrap()
                .contains("without a response")
        );
    }

    #[tokio::test]
    async fn an_expiring_login_is_refreshed_once_and_written_back() {
        let (port, seen, path, _old, _dir) = rig(false, 1).await;
        let (a, b) = tokio::join!(
            post_chat(port, json!({"model": "gpt-6-sol", "messages": []})),
            post_chat(port, json!({"model": "gpt-6-sol", "messages": []})),
        );
        assert_eq!((a.status().as_u16(), b.status().as_u16()), (200, 200));
        assert_eq!(
            seen.refreshes.load(Ordering::SeqCst),
            1,
            "one refresh for both"
        );
        let form = seen.form.lock().unwrap().clone();
        assert!(form.contains("grant_type=refresh_token") && form.contains("refresh_token=rt-old"));
        assert!(form.contains("client_id=app_X") && form.contains("scope=openid"));
        let creds = token::read(&path).unwrap();
        assert_eq!(creds.refresh_token, "rt-new");
        assert_eq!(creds.id_token, "id-new");
        assert_eq!(creds.expires_at_ms, 4_102_444_800_000);
        assert_eq!(creds.account_id, "acc-1", "account kept");
    }

    #[tokio::test]
    async fn an_upstream_401_refreshes_and_retries_once() {
        let (port, seen, _path, old, _dir) = rig(true, FUTURE).await;
        let response = post_chat(port, json!({"model": "gpt-6-sol", "messages": []})).await;
        assert_eq!(response.status(), 200);
        assert_eq!(seen.hits.load(Ordering::SeqCst), 2);
        assert_eq!(seen.refreshes.load(Ordering::SeqCst), 1);
        let auths = seen.authorization.lock().unwrap().clone();
        assert_eq!(auths[0], format!("Bearer {old}"));
        assert_ne!(auths[1], auths[0]);
        let usage = reqwest::get(format!("http://127.0.0.1:{port}/chatgpt/v1/usage"))
            .await
            .unwrap();
        assert_eq!(usage.status(), 200, "the refreshed token from the cache");
        let usage: Value = usage.json().await.unwrap();
        assert_eq!(parse_usage(&usage).unwrap().five_hour, Some(12));
    }

    #[tokio::test]
    async fn refusals_are_openai_shaped() {
        let (port, _seen, path, _old, _dir) = rig(false, FUTURE).await;
        let bad = post_chat(port, json!({"messages": []})).await;
        assert_eq!(bad.status(), 400);
        let bad: Value = bad.json().await.unwrap();
        assert_eq!(bad["error"]["type"], "invalid_request_error");
        let limited = post_chat(port, json!({"model": "limited", "messages": []})).await;
        assert_eq!(limited.status(), 429);
        assert_eq!(limited.headers()[header::RETRY_AFTER], "30");
        let limited: Value = limited.json().await.unwrap();
        assert!(
            limited["error"]["message"]
                .as_str()
                .unwrap()
                .contains("usage limit")
        );
        // A stranger's Host is refused before anything else.
        let foreign = reqwest::Client::new()
            .get(format!("http://127.0.0.1:{port}/chatgpt/v1/models"))
            .header(header::HOST, "evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(foreign.status(), 403);
        // No login on disk: 401 naming `codex login`, for a turn and for usage.
        let api = Api::new(
            port,
            reqwest::Client::new(),
            path.with_file_name("none.json"),
            "1",
        );
        let none = login(&api, None).await.unwrap_err();
        assert_eq!(none.status(), 401);
    }

    #[tokio::test]
    async fn a_refresh_without_a_refresh_token_or_a_dead_issuer_answers_401() {
        let dir = tempfile::tempdir().unwrap();
        let (path, _) = auth_file(dir.path(), "http://127.0.0.1:9", 1);
        let api = Api::new(0, reqwest::Client::new(), path.clone(), "1");
        let dead = login(&api, None).await.unwrap_err();
        assert_eq!(dead.status(), 401);
        let text = std::fs::read_to_string(&path)
            .unwrap()
            .replace("rt-old", "");
        std::fs::write(&path, text).unwrap();
        let reply = login(&api, None).await.unwrap_err();
        let body = axum::body::to_bytes(reply.into_body(), 4096).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains("codex login"));
        // A dead upstream after a good login: 502 upstream_error.
        let (good, _) = auth_file(dir.path(), "http://127.0.0.1:9", FUTURE);
        let port = serve(|port| {
            Api::new(port, reqwest::Client::new(), good, "1")
                .with_upstream("http://127.0.0.1:9/backend-api")
        })
        .await;
        let dead = post_chat(port, json!({"model": "gpt-6-sol", "messages": []})).await;
        assert_eq!(dead.status(), 502);
        let usage = reqwest::get(format!("http://127.0.0.1:{port}/chatgpt/v1/usage"))
            .await
            .unwrap();
        assert_eq!(usage.status(), 502);
        assert!(
            fetch_limits(&format!("http://127.0.0.1:{port}/chatgpt/v1"))
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn models_lists_the_taxonomy_with_window_and_efforts_and_usage_reads_as_bars() {
        let (port, _seen, _path, _old, _dir) = rig(false, FUTURE).await;
        let models: Value = reqwest::get(format!("http://127.0.0.1:{port}/chatgpt/v1/models"))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let data = models["data"].as_array().unwrap();
        assert_eq!(data.len(), 10);
        assert_eq!(data[0]["id"], "gpt-6.2-sol");
        assert_eq!(data[0]["name"], "GPT-6.2-Sol");
        assert_eq!(data[0]["context_window"], 500_000);
        assert_eq!(data[0]["reasoning_efforts"].as_array().unwrap().len(), 6);
        let luna = data.iter().find(|m| m["id"] == "gpt-6-luna").unwrap();
        assert_eq!(luna["reasoning_efforts"].as_array().unwrap().len(), 5);
        let limits = fetch_limits(&format!("http://localhost:{port}/chatgpt/v1/"))
            .await
            .unwrap();
        assert_eq!((limits.five_hour, limits.seven_day), (Some(12), Some(3)));
    }

    #[tokio::test]
    async fn sticky_routing_sends_uuid_session_id_and_echoes_turn_state_per_turn_and_agent() {
        let dir = tempfile::tempdir().unwrap();
        let seen_reqs: Arc<Mutex<Vec<(Vec<(String, String)>, Value)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let reqs_clone = seen_reqs.clone();
        let reply_state = Arc::new(Mutex::new(Some("state-alpha".to_owned())));
        let state_clone = reply_state.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().route(
            "/backend-api/codex/responses",
            post(move |headers: HeaderMap, body: Bytes| {
                let (reqs, reply_state) = (reqs_clone.clone(), state_clone.clone());
                async move {
                    let hdrs: Vec<(String, String)> = headers
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().to_owned()))
                        .collect();
                    let parsed: Value = serde_json::from_slice(&body).unwrap();
                    reqs.lock().unwrap().push((hdrs, parsed));
                    let mut resp =
                        ([(header::CONTENT_TYPE, "text/event-stream")], SSE).into_response();
                    if let Some(ts) = reply_state.lock().unwrap().clone() {
                        resp.headers_mut()
                            .insert("x-codex-turn-state", ts.parse().unwrap());
                    }
                    resp.headers_mut()
                        .insert("x-codex-primary-used-percent", "12".parse().unwrap());
                    resp
                }
            }),
        );
        tokio::spawn(async move {
            // silent-ok: test stub dies with runtime
            let _ = axum::serve(listener, app).await;
        });
        let (path, _) = auth_file(dir.path(), &base, FUTURE);
        let port = serve(|port| {
            Api::new(port, reqwest::Client::new(), path, "0.174.0")
                .with_upstream(format!("{base}/backend-api"))
        })
        .await;
        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{port}/chatgpt/v1/chat/completions");
        let send = |agent: Option<&str>, turn: Option<&str>, msgs: Value| {
            let mut req = client
                .post(&url)
                .bearer_auth("saengharness-thread-42")
                .json(&json!({
                    "model": "gpt-6.2-sol",
                    "stream": true,
                    "reasoning_effort": "high",
                    "messages": msgs,
                }));
            if let Some(a) = agent {
                req = req.header("x-saengharness-agent", a);
            }
            if let Some(t) = turn {
                req = req.header("x-saengharness-turn", t);
            }
            async move {
                let r = req.send().await.unwrap();
                assert_eq!(r.status(), 200);
                let _ = r.text().await.unwrap();
            }
        };

        // Call 1 (main, turn t1): captures state-alpha.
        send(
            Some("main"),
            Some("t1"),
            json!([{"role": "user", "content": "step 1"}]),
        )
        .await;
        // Stub would return state-beta on call 2, but first-write-only must keep state-alpha.
        *reply_state.lock().unwrap() = Some("state-beta".to_owned());
        send(
            Some("main"),
            Some("t1"),
            json!([{"role": "user", "content": "step 1"}, {"role": "tool", "tool_call_id": "c1", "content": "ok"}]),
        )
        .await;
        // Call 3 (main, same turn t1): still echoes state-alpha.
        send(
            Some("main"),
            Some("t1"),
            json!([{"role": "user", "content": "step 1"}, {"role": "tool", "tool_call_id": "c2", "content": "ok"}]),
        )
        .await;
        // Call 4 (main, new turn t2): clears turn state, keeps same session_id.
        *reply_state.lock().unwrap() = Some("state-t2".to_owned());
        send(
            Some("main"),
            Some("t2"),
            json!([{"role": "user", "content": "next turn"}]),
        )
        .await;
        // Call 5 (sub-agent coder-w1, turn t3): gets distinct UUID session_id and no main turn state.
        send(
            Some("coder-w1"),
            Some("t3"),
            json!([{"role": "user", "content": "subagent"}]),
        )
        .await;

        let reqs = seen_reqs.lock().unwrap().clone();
        assert_eq!(reqs.len(), 5);
        let hdr = |idx: usize, name: &str| {
            reqs[idx]
                .0
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.clone())
        };
        let sid_main = hdr(0, "session_id").expect("session_id header on call 1");
        assert_eq!(sid_main.len(), 36, "UUID shape: {sid_main}");
        assert_eq!(sid_main.as_bytes()[14], b'5', "UUIDv5 version: {sid_main}");
        assert_eq!(reqs[0].1["prompt_cache_key"], sid_main);
        assert_eq!(reqs[0].1["include"], json!(["reasoning.encrypted_content"]));
        assert_eq!(
            hdr(0, "x-codex-turn-state"),
            None,
            "none before first response"
        );
        assert_eq!(
            hdr(0, "x-saengharness-agent"),
            None,
            "internal header stripped"
        );
        assert_eq!(
            hdr(0, "x-saengharness-turn"),
            None,
            "internal header stripped"
        );

        assert_eq!(hdr(1, "session_id").as_deref(), Some(sid_main.as_str()));
        assert_eq!(hdr(1, "x-codex-turn-state").as_deref(), Some("state-alpha"));
        assert_eq!(
            hdr(2, "x-codex-turn-state").as_deref(),
            Some("state-alpha"),
            "first-write-only must not overwrite with state-beta"
        );
        assert_eq!(hdr(3, "session_id").as_deref(), Some(sid_main.as_str()));
        assert_eq!(
            hdr(3, "x-codex-turn-state"),
            None,
            "new turn clears old state"
        );

        let sid_sub = hdr(4, "session_id").expect("sub-agent session_id");
        assert_eq!(sid_sub.len(), 36);
        assert_ne!(sid_sub, sid_main, "sub-agent gets isolated cache key");
        assert_eq!(reqs[4].1["prompt_cache_key"], sid_sub);
        assert_eq!(hdr(4, "x-codex-turn-state"), None);
    }

    #[tokio::test]
    async fn reasoning_encrypted_content_is_captured_from_stream_and_replayed_before_tool_call() {
        let dir = tempfile::tempdir().unwrap();
        let seen_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let bodies_clone = seen_bodies.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let sse_step1 = concat!(
            "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_r1\",\"model\":\"gpt-6.2-sol\"}}\n\n",
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"thought\"}],\"encrypted_content\":\"ENC_BLOB_1\"}}\n\n",
            "event: response.output_item.added\ndata: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_abc\",\"name\":\"read\",\"arguments\":\"{\\\"p\\\":1}\"}}\n\n",
            "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_abc\",\"name\":\"read\",\"arguments\":\"{\\\"p\\\":1}\"}}\n\n",
            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_r1\",\"model\":\"gpt-6.2-sol\",\"output\":[],\"usage\":{\"input_tokens\":100,\"output_tokens\":10}}}\n\n",
        );
        let app = Router::new().route(
            "/backend-api/codex/responses",
            post(move |body: Bytes| {
                let bodies = bodies_clone.clone();
                async move {
                    let parsed: Value = serde_json::from_slice(&body).unwrap();
                    let n = {
                        let mut guard = bodies.lock().unwrap();
                        guard.push(parsed);
                        guard.len()
                    };
                    let sse = if n == 1 { sse_step1 } else { SSE };
                    ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
                }
            }),
        );
        tokio::spawn(async move {
            // silent-ok: test stub dies with runtime
            let _ = axum::serve(listener, app).await;
        });
        let (path, _) = auth_file(dir.path(), &base, FUTURE);
        let port = serve(|port| {
            Api::new(port, reqwest::Client::new(), path, "0.174.0")
                .with_upstream(format!("{base}/backend-api"))
        })
        .await;
        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{port}/chatgpt/v1/chat/completions");

        let r1 = client
            .post(&url)
            .bearer_auth("saengharness-thread-77")
            .header("x-saengharness-agent", "main")
            .header("x-saengharness-turn", "t1")
            .json(&json!({
                "model": "gpt-6.2-sol",
                "stream": true,
                "reasoning_effort": "high",
                "messages": [{"role": "user", "content": "Read file"}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r1.status(), 200);
        let _ = r1.text().await.unwrap();

        let r2 = client
            .post(&url)
            .bearer_auth("saengharness-thread-77")
            .header("x-saengharness-agent", "main")
            .header("x-saengharness-turn", "t1")
            .json(&json!({
                "model": "gpt-6.2-sol",
                "stream": true,
                "reasoning_effort": "high",
                "messages": [
                    {"role": "user", "content": "Read file"},
                    {"role": "assistant", "content": "", "tool_calls": [
                        {"id": "call_abc", "type": "function", "function": {"name": "read", "arguments": "{\"p\":1}"}}
                    ]},
                    {"role": "tool", "tool_call_id": "call_abc", "content": "hello"}
                ]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r2.status(), 200);
        let _ = r2.text().await.unwrap();

        let bodies = seen_bodies.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2);
        let input2 = bodies[1]["input"].as_array().unwrap();
        assert_eq!(
            input2[1],
            json!({
                "type": "reasoning",
                "id": "rs_1",
                "summary": [{"type": "summary_text", "text": "thought"}],
                "encrypted_content": "ENC_BLOB_1"
            }),
            "cached reasoning item must replay immediately before function_call: {input2:?}"
        );
        assert_eq!(input2[2]["type"], "function_call");
        assert_eq!(input2[2]["call_id"], "call_abc");
    }

    #[tokio::test]
    async fn ws_primary_reuses_socket_sends_incremental_delta_and_falls_back_with_turn_state() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message as WsMsg;

        let dir = tempfile::tempdir().unwrap();
        let ws_conns = Arc::new(AtomicUsize::new(0));
        let ws_frames: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let ws_hdrs: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let http_reqs: Arc<Mutex<Vec<(Vec<(String, String)>, Value)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let reject_ws = Arc::new(std::sync::atomic::AtomicBool::new(false));

        // Dual WS + HTTP server on one TCP listener: GET Upgrade: websocket -> WS, else HTTP/1.1 POST.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let (c_conns, c_frames, c_hdrs, c_http, c_reject) = (
            ws_conns.clone(),
            ws_frames.clone(),
            ws_hdrs.clone(),
            http_reqs.clone(),
            reject_ws.clone(),
        );
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let (c_conns, c_frames, c_hdrs, c_http, c_reject) = (
                    c_conns.clone(),
                    c_frames.clone(),
                    c_hdrs.clone(),
                    c_http.clone(),
                    c_reject.clone(),
                );
                tokio::spawn(async move {
                    let mut peek = [0u8; 4096];
                    let n = stream.peek(&mut peek).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&peek[..n]);
                    let is_ws = head.to_ascii_lowercase().contains("upgrade: websocket");
                    if is_ws && !c_reject.load(Ordering::SeqCst) {
                        c_conns.fetch_add(1, Ordering::SeqCst);
                        let hdrs_capture = c_hdrs.clone();
                        let ws = tokio_tungstenite::accept_hdr_async(
                            stream,
                            move |req: &tokio_tungstenite::tungstenite::handshake::server::Request,
                                  resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                                *hdrs_capture.lock().unwrap() = req
                                    .headers()
                                    .iter()
                                    .map(|(k, v)| {
                                        (k.to_string(), v.to_str().unwrap_or_default().to_owned())
                                    })
                                    .collect();
                                Ok(resp)
                            },
                        )
                        .await
                        .unwrap();
                        let (mut tx, mut rx) = ws.split();
                        let mut step = 0usize;
                        while let Some(Ok(msg)) = rx.next().await {
                            let Ok(text) = msg.into_text() else {
                                continue;
                            };
                            let frame: Value = serde_json::from_str(&text).unwrap();
                            c_frames.lock().unwrap().push(frame);
                            step += 1;
                            if step == 1 {
                                for ev in [
                                    json!({"type": "codex.response.metadata", "headers": {"x-codex-turn-state": "ws-ts-99"}}),
                                    json!({"type": "codex.rate_limits", "rate_limits": {"primary": {"used_percent": 7}}}),
                                    json!({"type": "response.created", "response": {"id": "resp_ws_1", "model": "gpt-6.2-sol"}}),
                                    json!({"type": "response.output_item.done", "item": {"type": "reasoning", "id": "rs_ws", "summary": [{"type": "summary_text", "text": "t"}], "encrypted_content": "ENC_WS_1"}}),
                                    json!({"type": "response.output_item.added", "item": {"type": "function_call", "id": "fc_1", "call_id": "call_ws_1", "name": "read", "arguments": "{\"p\":1}"}}),
                                    json!({"type": "response.output_item.done", "item": {"type": "function_call", "id": "fc_1", "call_id": "call_ws_1", "name": "read", "arguments": "{\"p\":1}"}}),
                                    json!({"type": "response.completed", "response": {"id": "resp_ws_1", "model": "gpt-6.2-sol", "output": [], "usage": {"input_tokens": 200, "output_tokens": 10}}}),
                                ] {
                                    tx.send(WsMsg::text(ev.to_string())).await.unwrap();
                                }
                            } else if step == 2 {
                                for ev in [
                                    json!({"type": "response.created", "response": {"id": "resp_ws_2", "model": "gpt-6.2-sol"}}),
                                    json!({"type": "response.output_text.delta", "delta": "Step2Done"}),
                                    json!({"type": "response.output_item.done", "item": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Step2Done"}]}}),
                                    json!({"type": "response.completed", "response": {"id": "resp_ws_2", "model": "gpt-6.2-sol", "output": [], "usage": {"input_tokens": 220, "input_tokens_details": {"cached_tokens": 200}, "output_tokens": 5}}}),
                                ] {
                                    tx.send(WsMsg::text(ev.to_string())).await.unwrap();
                                }
                                // Close socket after step 2 so step 3 tests reconnect/fallback.
                                break;
                            }
                        }
                    } else {
                        // Read plain HTTP request (GET WS rejection -> 403, POST -> HTTP SSE fallback).
                        use tokio::io::{AsyncReadExt, AsyncWriteExt};
                        let mut buf = Vec::new();
                        let mut tmp = [0u8; 4096];
                        let mut content_len = 0usize;
                        let mut header_end = None;
                        loop {
                            let r = stream.read(&mut tmp).await.unwrap_or(0);
                            if r == 0 {
                                break;
                            }
                            buf.extend_from_slice(&tmp[..r]);
                            if header_end.is_none()
                                && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                            {
                                header_end = Some(pos + 4);
                                let h = String::from_utf8_lossy(&buf[..pos]);
                                for line in h.lines() {
                                    if let Some((k, v)) = line.split_once(':')
                                        && k.eq_ignore_ascii_case("content-length")
                                    {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                            if let Some(end) = header_end
                                && buf.len() >= end + content_len
                            {
                                break;
                            }
                        }
                        if is_ws {
                            let _ = stream
                                .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        } else if let Some(end) = header_end {
                            let head_str = String::from_utf8_lossy(&buf[..end - 4]);
                            let hdrs: Vec<(String, String)> = head_str
                                .lines()
                                .skip(1)
                                .filter_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    Some((k.trim().to_ascii_lowercase(), v.trim().to_owned()))
                                })
                                .collect();
                            let body_val: Value =
                                serde_json::from_slice(&buf[end..end + content_len]).unwrap();
                            c_http.lock().unwrap().push((hdrs, body_val));
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                SSE.len(),
                                SSE
                            );
                            let _ = stream.write_all(resp.as_bytes()).await;
                        }
                    }
                });
            }
        });

        let (path, _) = auth_file(dir.path(), &base, FUTURE);
        let port = serve(|port| {
            Api::new(port, reqwest::Client::new(), path, "0.174.0")
                .with_upstream(format!("{base}/backend-api"))
        })
        .await;
        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{port}/chatgpt/v1/chat/completions");

        // Step 1 over WS: full frame + captures ws-ts-99 & reasoning ENC_WS_1.
        let r1 = client
            .post(&url)
            .bearer_auth("saengharness-thread-88")
            .header("x-saengharness-agent", "main")
            .header("x-saengharness-turn", "t-ws")
            .json(&json!({
                "model": "gpt-6.2-sol",
                "stream": true,
                "reasoning_effort": "high",
                "messages": [{"role": "user", "content": "Call read"}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r1.status(), 200);
        let t1 = r1.text().await.unwrap();
        assert!(t1.contains("call_ws_1"), "{t1}");

        // Step 2 over SAME WS connection: incremental previous_response_id + delta input only.
        let r2 = client
            .post(&url)
            .bearer_auth("saengharness-thread-88")
            .header("x-saengharness-agent", "main")
            .header("x-saengharness-turn", "t-ws")
            .json(&json!({
                "model": "gpt-6.2-sol",
                "stream": true,
                "reasoning_effort": "high",
                "messages": [
                    {"role": "user", "content": "Call read"},
                    {"role": "assistant", "content": "", "tool_calls": [
                        {"id": "call_ws_1", "type": "function", "function": {"name": "read", "arguments": "{\"p\":1}"}}
                    ]},
                    {"role": "tool", "tool_call_id": "call_ws_1", "content": "file-data"}
                ]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r2.status(), 200);
        let t2 = r2.text().await.unwrap();
        assert!(t2.contains("Step2Done"), "{t2}");

        assert_eq!(
            ws_conns.load(Ordering::SeqCst),
            1,
            "reused one WS connection"
        );
        let frames = ws_frames.lock().unwrap().clone();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0]["type"], "response.create");
        assert!(frames[0].get("stream").is_none(), "WS omits stream");
        assert!(frames[0].get("previous_response_id").is_none());
        assert_eq!(frames[1]["type"], "response.create");
        assert_eq!(frames[1]["previous_response_id"], "resp_ws_1");
        assert_eq!(
            frames[1]["input"],
            json!([{"type": "function_call_output", "call_id": "call_ws_1", "output": "file-data"}]),
            "incremental step sends only delta input"
        );
        let up_hdrs = ws_hdrs.lock().unwrap().clone();
        assert!(
            up_hdrs
                .iter()
                .any(|(k, v)| k == "openai-beta" && v.starts_with("responses_websockets="))
        );
        assert!(
            up_hdrs
                .iter()
                .any(|(k, v)| k == "session_id" && v.len() == 36)
        );

        // Step 3: reject WS upgrade (403) -> auto-fallback to HTTP carrying WS-captured turn_state & reasoning!
        reject_ws.store(true, Ordering::SeqCst);
        let r3 = client
            .post(&url)
            .bearer_auth("saengharness-thread-88")
            .header("x-saengharness-agent", "main")
            .header("x-saengharness-turn", "t-ws")
            .json(&json!({
                "model": "gpt-6.2-sol",
                "stream": true,
                "reasoning_effort": "high",
                "messages": [
                    {"role": "user", "content": "Call read"},
                    {"role": "assistant", "content": "", "tool_calls": [
                        {"id": "call_ws_1", "type": "function", "function": {"name": "read", "arguments": "{\"p\":1}"}}
                    ]},
                    {"role": "tool", "tool_call_id": "call_ws_1", "content": "file-data"},
                    {"role": "assistant", "content": "Step2Done"},
                    {"role": "user", "content": "Continue"}
                ]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r3.status(), 200);
        let t3 = r3.text().await.unwrap();
        assert!(t3.contains("Pong"), "{t3}");
        let http = http_reqs.lock().unwrap().clone();
        assert_eq!(http.len(), 1);
        assert!(
            http[0]
                .0
                .iter()
                .any(|(k, v)| k == "x-codex-turn-state" && v == "ws-ts-99"),
            "HTTP fallback must carry WS-captured turn_state: {:?}",
            http[0].0
        );
        assert_eq!(
            http[0].1["input"][1]["encrypted_content"], "ENC_WS_1",
            "HTTP fallback must replay WS-captured reasoning"
        );
    }

    #[tokio::test]
    async fn ws_stale_previous_response_id_retries_full_and_one_shot_collects_over_ws() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message as WsMsg;

        let dir = tempfile::tempdir().unwrap();
        let ws_frames: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let c_frames = ws_frames.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let conn_idx = Arc::new(AtomicUsize::new(0));
        let c_idx = conn_idx.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let (frames, idx_ctr) = (c_frames.clone(), c_idx.clone());
                tokio::spawn(async move {
                    let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                    let my_conn = idx_ctr.fetch_add(1, Ordering::SeqCst) + 1;
                    let (mut tx, mut rx) = ws.split();
                    while let Some(Ok(msg)) = rx.next().await {
                        let Ok(text) = msg.into_text() else {
                            continue;
                        };
                        let frame: Value = serde_json::from_str(&text).unwrap();
                        let has_prev = frame.get("previous_response_id").is_some();
                        frames.lock().unwrap().push(frame);
                        if my_conn == 1 && has_prev {
                            // Simulate server evicting previous_response_id before response.created.
                            let err = json!({"type": "error", "error": {"message": "previous_response_not_found"}});
                            tx.send(WsMsg::text(err.to_string())).await.unwrap();
                            break;
                        }
                        let resp_id = format!("resp_c{my_conn}");
                        let done = json!({
                            "id": resp_id, "model": "gpt-6.2-sol",
                            "output": [{"type": "message", "content": [{"type": "output_text", "text": format!("ok-{my_conn}")}]}],
                            "usage": {"input_tokens": 50, "output_tokens": 4}
                        });
                        tx.send(WsMsg::text(
                            json!({"type": "response.created", "response": {"id": resp_id, "model": "gpt-6.2-sol"}}).to_string(),
                        ))
                        .await
                        .unwrap();
                        tx.send(WsMsg::text(
                            json!({"type": "response.completed", "response": done}).to_string(),
                        ))
                        .await
                        .unwrap();
                    }
                });
            }
        });
        let (path, _) = auth_file(dir.path(), &base, FUTURE);
        let port = serve(|port| {
            Api::new(port, reqwest::Client::new(), path, "0.174.0")
                .with_upstream(format!("{base}/backend-api"))
        })
        .await;
        let client = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{port}/chatgpt/v1/chat/completions");

        // Call 1 (one-shot, stream: false): succeeds on conn 1.
        let r1 = client
            .post(&url)
            .bearer_auth("saengharness-thread-91")
            .header("x-saengharness-turn", "t1")
            .json(&json!({
                "model": "gpt-6.2-sol",
                "messages": [{"role": "user", "content": "hi"}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r1.status(), 200);
        let b1: Value = r1.json().await.unwrap();
        assert_eq!(b1["choices"][0]["message"]["content"], "ok-1");

        // Call 2 (append-only): tries incremental on conn 1 -> server sends previous_response_not_found ->
        // client seamlessly retries FULL frame on conn 2!
        let r2 = client
            .post(&url)
            .bearer_auth("saengharness-thread-91")
            .header("x-saengharness-turn", "t1")
            .json(&json!({
                "model": "gpt-6.2-sol",
                "messages": [
                    {"role": "user", "content": "hi"},
                    {"role": "assistant", "content": "ok-1"},
                    {"role": "user", "content": "again"}
                ]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r2.status(), 200);
        let b2: Value = r2.json().await.unwrap();
        assert_eq!(b2["choices"][0]["message"]["content"], "ok-2");

        let frames = ws_frames.lock().unwrap().clone();
        assert_eq!(
            frames.len(),
            3,
            "call1 + rejected incremental + retried full"
        );
        assert!(frames[1].get("previous_response_id").is_some());
        assert!(frames[2].get("previous_response_id").is_none());
        assert_eq!(frames[2]["input"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn turn_state_cache_falls_back_to_user_role_boundary_and_account_isolation() {
        let mut cache = TurnStateCache::default();
        assert!(cache.save_if_empty("sid-1", None, "acc-1", "tok-1".into()));
        // Without turn_id: tool continuation keeps tok-1; new user message clears it.
        assert_eq!(
            cache.get_for_turn("sid-1", None, "acc-1", false).as_deref(),
            Some("tok-1")
        );
        assert_eq!(cache.get_for_turn("sid-1", None, "acc-1", true), None);
        // Account mismatch clears state even within same turn_id.
        assert!(cache.save_if_empty("sid-1", Some("t1"), "acc-1", "tok-2".into()));
        assert_eq!(
            cache.get_for_turn("sid-1", Some("t1"), "acc-2", false),
            None
        );
    }
}
