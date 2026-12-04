//! A local OpenAI-compatible endpoint in front of the Grok CLI's subscription login.
//!
//! `POST /grok/v1/chat/completions` and `GET /grok/v1/models` on the memory-API socket. The body
//! is already OpenAI chat-completions, so it goes upstream as is (stream and one-shot
//! passthrough) to `https://cli-chat-proxy.grok.com/v1/chat/completions`, with the CLI login's
//! access token as `Bearer` and the `x-grok-client-version` header the proxy requires (without it:
//! `426 Your Grok CLI version (none) is outdated`, measured 2026-11-17). One change on the way:
//! `reasoning_effort` `xhigh` on a model without it (`grok-4.5`) is clamped to `high`.
//!
//! The credential is `<grok home>/auth.json` (the CLI's own file, [`token`]). The bot refreshes it
//! itself when it is within 5 min of expiry or upstream answers 401: one refresh at a time
//! (`refresh_lock`), the file re-read first (the CLI may have refreshed already), the new tokens
//! merged back atomically. A harness profile reaches it with
//! `[provider_grok] base_url = "http://127.0.0.1:<port>/grok/v1"`.
//!
//! Images and videos ([`media`], owner 2026-11-25) ride the same login to the same proxy.
//!
//! Risk: xAI expects this traffic from the Grok CLI; the owner accepted that (docs/grok.md).

mod media;
pub mod token;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use common::config::Settings;
use common::config::keys;
use serde_json::{Value, json};

/// The provider key (`[provider_grok]`).
pub const PROVIDER: &str = "grok";
/// The CLI chat proxy (OpenAI-compatible).
pub const UPSTREAM: &str = "https://cli-chat-proxy.grok.com/v1";
/// The header the proxy requires; its value is `[saengharness] grok_client_version`.
pub const VERSION_HEADER: &str = "x-grok-client-version";
/// Effort ladder of every Grok model but [`NO_XHIGH`] (upstream `/v1/models`, 2026-11-17).
pub const EFFORTS: [&str; 4] = ["low", "medium", "high", "xhigh"];
/// Models whose upstream ladder stops at `high`.
pub const NO_XHIGH: [&str; 1] = ["grok-4.5"];
/// Context window of every model (upstream `/v1/models` `context_window`, 2026-11-17).
pub const CONTEXT_WINDOW: u64 = 256_000;
/// Appended to a 426 refusal: the proxy raised its CLI version floor.
const VERSION_HINT: &str =
    " (raise [saengharness] grok_client_version to the current Grok CLI version)";

/// `[saengharness] grok_api` + `grok_client_version`.
pub struct Config {
    pub enabled: bool,
    pub client_version: String,
}

impl Config {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            enabled: settings.bool(keys::SAENGHARNESS_GROK_API),
            client_version: settings.str(keys::SAENGHARNESS_GROK_CLIENT_VERSION),
        }
    }
}

/// `auth.json` under env `GROK_HOME`, else `<home>/.grok` (the CLI's own rule).
pub fn auth_path(home: &Path) -> PathBuf {
    // config-ok: the Grok CLI's own env, not a bot setting
    let grok_home = std::env::var("GROK_HOME").ok(); // silent-ok: unset = `<home>/.grok`
    token::path_in(home, grok_home.as_deref())
}

/// Whether a provider `base_url` points at this endpoint on the bot's socket (`bot_url` =
/// `http://127.0.0.1:<port>`); the `/grok/v1` prefix keeps it clear of `cc_api::serves` (`/v1`).
pub fn serves(base_url: &str, bot_url: &str) -> bool {
    crate::api_proxy::serves(base_url, bot_url, "/grok/v1")
}

/// The effort a model takes: `xhigh` on a [`NO_XHIGH`] model becomes `high`; anything else is
/// left for upstream to judge. `None` = unchanged.
pub fn clamp_effort(model: &str, effort: &str) -> Option<&'static str> {
    crate::api_proxy::clamp_effort(model, effort, "xhigh", &NO_XHIGH, "high")
}

/// The efforts upstream offers for `model`.
pub fn efforts_of(model: &str) -> &'static [&'static str] {
    if crate::api_proxy::listed(&NO_XHIGH, model) {
        &EFFORTS[..3]
    } else {
        &EFFORTS
    }
}

/// The upstream request headers (names and values; the token is the caller's).
pub fn upstream_headers(access_token: &str, version: &str) -> Vec<(&'static str, String)> {
    vec![
        ("Authorization", format!("Bearer {access_token}")),
        (VERSION_HEADER, version.to_owned()),
        ("Content-Type", "application/json".to_owned()),
        ("Accept", "application/json, text/event-stream".to_owned()),
    ]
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
    /// (issuer, token endpoint) from discovery, once per process.
    token_url: Mutex<Option<(String, String)>>,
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
            token_url: Mutex::new(None),
            idle: crate::cc_api::UPSTREAM_IDLE,
        }
    }

    /// Test seam: point the endpoint at a stub upstream (`<stub>/v1`-like base).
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
        common::redact::global().add_value(&creds.access_token);
        common::redact::global().add_value(&creds.refresh_token);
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
        op: "grok_api.guard",
    };
    let router = Router::new()
        .route("/grok/v1/chat/completions", post(chat))
        .route("/grok/v1/models", get(models))
        .route("/grok/v1/usage", get(usage))
        .route(
            "/grok/v1/images/generations",
            post(media::images_generations),
        )
        .route("/grok/v1/images/edits", post(media::images_edits))
        .route(
            "/grok/v1/videos/generations",
            post(media::videos_generations),
        )
        .route("/grok/v1/videos/{id}", get(media::video));
    crate::api_proxy::guarded(router, guard).with_state(api)
}

use crate::api_proxy::error_body;
use crate::api_proxy::oauth::now_ms;

/// `GET /grok/v1/models`: the taxonomy's Grok models (the names every renderer shows), with the
/// window and the efforts upstream offers each.
async fn models() -> Response {
    let data: Vec<Value> = crate::backend_taxonomy::ANVIL_PROVIDERS
        .iter()
        .filter(|provider| provider.key == PROVIDER)
        .flat_map(|provider| provider.models.iter())
        .map(|model| {
            json!({
                "id": model.id,
                "object": "model",
                "owned_by": "xai",
                "name": model.display,
                "context_window": CONTEXT_WINDOW,
                "reasoning_efforts": efforts_of(model.id),
            })
        })
        .collect();
    axum::Json(json!({"object": "list", "data": data})).into_response()
}

/// The plan's weekly use: `(percent 0..=100, reset unix s)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Weekly {
    pub percent: i64,
    pub reset: Option<i64>,
}

/// The weekly window of `GET <proxy>/v1/billing?format=credits` (recorded 2026-11-19,
/// `tests/fixtures/grok_billing_credits.json`): `config.creditUsagePercent` over
/// `config.currentPeriod` of type `USAGE_PERIOD_TYPE_WEEKLY`, reset = `currentPeriod.end`.
/// Another period type or no percent: `Err` (the reason), never a guessed window.
pub fn parse_usage(body: &Value) -> Result<Weekly, String> {
    let config = &body["config"];
    let period = &config["currentPeriod"];
    let kind = period["type"].as_str().unwrap_or("-");
    if kind != "USAGE_PERIOD_TYPE_WEEKLY" {
        return Err(format!("currentPeriod.type {kind} is not weekly"));
    }
    let percent = config["creditUsagePercent"]
        .as_f64()
        .ok_or_else(|| "no creditUsagePercent".to_string())?;
    let reset = period["end"]
        .as_str()
        .and_then(crate::claude::usage::parse_iso)
        .map(|at| at.timestamp());
    Ok(Weekly {
        percent: (percent.round() as i64).clamp(0, 100),
        reset,
    })
}

/// `GET /grok/v1/usage`: upstream `GET /billing?format=credits` with the login (the same
/// refresh path as a turn), passed through as is; the bot's `grok_usage` reads it.
async fn usage(State(api): State<Arc<Api>>) -> Response {
    let url = format!("{}/billing?format=credits", api.upstream);
    let build = |token: &str| {
        let mut request = api.http.get(&url).timeout(USAGE_TIMEOUT);
        for (name, value) in upstream_headers(token, &api.version) {
            request = request.header(name, value);
        }
        request
    };
    let response = match with_login(&api, "grok_api.usage", "billing", &build).await {
        Ok(response) => response,
        Err(reply) => return *reply,
    };
    let status = response.status();
    let text = match response.text().await {
        Ok(text) => text,
        Err(err) => {
            tracing::warn!(op = "grok_api.usage", error = %err, "grok-api: billing body unreadable");
            return error_body(
                StatusCode::BAD_GATEWAY,
                format!("upstream body: {err}"),
                "upstream_error",
            );
        }
    };
    tracing::info!(
        op = "grok_api.usage",
        status = status.as_u16(),
        "grok-api: billing answered"
    );
    Response::builder()
        .status(status.as_u16())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(text))
        .unwrap_or_else(|_| error_body(StatusCode::BAD_GATEWAY, "response body", "api_error"))
}

/// The bot's side of `GET <base_url>/usage` (`base_url` = the profile's
/// `http://127.0.0.1:<port>/grok/v1`): the weekly window, else `None` with an INFO line naming
/// why (the card then draws no Grok bar; the turn is untouched).
pub async fn fetch_weekly(base_url: &str) -> Option<Weekly> {
    let url = format!("{}/usage", base_url.trim().trim_end_matches('/'));
    let Ok(client) = reqwest::Client::builder()
        .timeout(USAGE_TIMEOUT * 2)
        .build()
    else {
        // silent-ok: a client that cannot be built is the same "no bar" as a timeout
        return None;
    };
    let outcome = async {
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
        Ok(weekly) => Some(weekly),
        Err(reason) => {
            let reason: String = reason.chars().take(300).collect();
            tracing::info!(op = "grok_usage.fetch", url = %url, reason = %reason, "grok-usage: no weekly bar");
            None
        }
    }
}

/// How long the billing call may take (the card waits on it at job start).
const USAGE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// The issuer's token endpoint: discovery once per issuer, `<issuer>/oauth2/token` if it fails.
async fn token_endpoint(api: &Api, issuer: &str) -> String {
    let known = api
        .token_url
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .filter(|(cached, _)| cached == issuer);
    if let Some((_, url)) = known {
        return url;
    }
    let found = match api.http.get(token::discovery_url(issuer)).send().await {
        Ok(response) => response
            .json::<Value>()
            .await
            .map_err(|err| err.to_string())
            .and_then(|doc| {
                doc["token_endpoint"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "no token_endpoint".to_string())
            }),
        Err(err) => Err(err.to_string()),
    };
    let url = match found {
        Ok(url) => url,
        Err(reason) => {
            let url = token::fallback_token_url(issuer);
            tracing::warn!(op = "grok_api.discovery", issuer, reason = %reason, fallback = %url, "grok-api: discovery failed");
            return url;
        }
    };
    // silent-ok: a poisoned slot only costs one more discovery call
    if let Ok(mut slot) = api.token_url.lock() {
        *slot = Some((issuer.to_owned(), url.clone()));
    }
    url
}

async fn refresh(api: &Api, creds: &token::Creds) -> Result<token::Creds, String> {
    if creds.refresh_token.is_empty() || creds.client_id.is_empty() {
        return Err("auth.json has no refresh_token or oidc_client_id; run `grok login`".into());
    }
    let url = token_endpoint(api, &creds.issuer).await;
    let response = api
        .http
        .post(&url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(token::refresh_form(&creds.refresh_token, &creds.client_id))
        .send()
        .await
        .map_err(|err| err.to_string())?;
    let status = response.status();
    let text = response.text().await.map_err(|err| err.to_string())?;
    if !status.is_success() {
        let reason = common::redact::global().redact(&text.chars().take(200).collect::<String>());
        return Err(format!("{}: {reason}", status.as_u16()));
    }
    let body: Value =
        serde_json::from_str(&text).map_err(|err| format!("refresh response: {err}"))?;
    token::parse_refresh(&body, creds, now_ms())
        .ok_or_else(|| "refresh response carried no access_token".to_string())
}

/// The login's access token. `rejected` = the token upstream just answered 401 for: refresh
/// even when the clock says it is fresh, unless the file already holds another one (the CLI
/// refreshed). The error is the boxed reply to send.
async fn access_token(api: &Api, rejected: Option<&str>) -> Result<String, Box<Response>> {
    let now = now_ms();
    if rejected.is_none()
        && let Some(creds) = api.cached()
        && token::fresh(creds.expires_at_ms, now)
    {
        return Ok(creds.access_token);
    }
    let _serial = api.refresh_lock.lock().await;
    // Re-read under the lock: the CLI or a turn that held the lock first may have refreshed.
    let creds = token::read(&api.auth_path).map_err(|reason| {
        tracing::error!(op = "grok_api.token", path = %api.auth_path.display(), reason = %reason, "grok-api: no usable login");
        Box::new(error_body(
            StatusCode::UNAUTHORIZED,
            reason,
            "authentication_error",
        ))
    })?;
    let replaced = rejected.is_some_and(|old| old != creds.access_token);
    if replaced || (rejected.is_none() && token::fresh(creds.expires_at_ms, now)) {
        api.cache(&creds);
        return Ok(creds.access_token);
    }
    let reason = if rejected.is_some() {
        "upstream 401"
    } else {
        "expires within 5 min"
    };
    match refresh(api, &creds).await {
        Ok(next) => {
            if let Err(err) = token::write(&api.auth_path, &next) {
                tracing::warn!(op = "grok_api.refresh", error = %err, "grok-api: refreshed token not written back");
            }
            api.cache(&next);
            tracing::info!(
                op = "grok_api.refresh",
                outcome = "ok",
                reason,
                rotated = next.refresh_token != creds.refresh_token,
                expires_at = %token::expiry_text(next.expires_at_ms),
                "grok-api: token refreshed"
            );
            Ok(next.access_token)
        }
        Err(err) => {
            tracing::warn!(op = "grok_api.refresh", outcome = "failed", reason, error = %err, "grok-api: token refresh failed");
            Err(Box::new(error_body(
                StatusCode::UNAUTHORIZED,
                format!("grok token refresh failed: {err}"),
                "authentication_error",
            )))
        }
    }
}

/// One upstream call on the login (`build` makes the request for a bearer token); a 401
/// refreshes the login and sends once more. `what` names the call in the log (model, route).
/// `Err` = the reply to send: 401 no login / refresh failed, 502 unreachable or no answer
/// headers within `api.idle`.
async fn with_login(
    api: &Api,
    op: &'static str,
    what: &str,
    build: &(dyn Fn(&str) -> reqwest::RequestBuilder + Sync),
) -> Result<reqwest::Response, Box<Response>> {
    let mut token = access_token(api, None).await?;
    let mut retried = false;
    loop {
        let sent = match tokio::time::timeout(api.idle, build(&token).send()).await {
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
                tracing::warn!(op, what, error = %err, "grok-api: upstream unreachable");
                return Err(Box::new(error_body(
                    StatusCode::BAD_GATEWAY,
                    format!("upstream: {err}"),
                    "upstream_error",
                )));
            }
        };
        if response.status() == StatusCode::UNAUTHORIZED && !retried {
            retried = true;
            tracing::info!(op, what, "grok-api: upstream 401, refreshing once");
            token = access_token(api, Some(&token)).await?;
            continue;
        }
        return Ok(response);
    }
}

/// An upstream refusal as the OpenAI error shape: its status, its text (2000 chars; a 426 names
/// the version key) and its `retry-after`.
async fn refusal(response: reqwest::Response, op: &'static str) -> Response {
    let status = response.status();
    let retry_after = response.headers().get(header::RETRY_AFTER).cloned();
    let text = response.text().await.unwrap_or_else(|err| {
        tracing::warn!(op, error = %err, "grok-api: upstream error body unreadable");
        String::new()
    });
    let mut message: String = text.chars().take(2000).collect();
    if status.as_u16() == 426 {
        message.push_str(VERSION_HINT);
    }
    let mut reply = error_body(
        StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
        message,
        "api_error",
    );
    if let Some(value) = retry_after {
        reply.headers_mut().insert(header::RETRY_AFTER, value);
    }
    reply
}

/// The OpenAI body with the effort clamped for its model; `Err` = 400 text.
fn prepare(body: &[u8]) -> Result<(Vec<u8>, String, bool), String> {
    let mut openai: Value = serde_json::from_slice(body).map_err(|err| format!("body: {err}"))?;
    let model = openai["model"]
        .as_str()
        .map(str::to_owned)
        .filter(|model| !model.trim().is_empty())
        .ok_or_else(|| "body: model is required".to_string())?;
    let stream = openai["stream"].as_bool().unwrap_or(false);
    if let Some(effort) = openai["reasoning_effort"].as_str()
        && let Some(clamped) = clamp_effort(&model, effort)
    {
        tracing::info!(op = "grok_api.effort", model = %model, from = effort, to = clamped, "grok-api: effort clamped");
        openai["reasoning_effort"] = json!(clamped);
    }
    let out = serde_json::to_vec(&openai).map_err(|err| format!("body: {err}"))?;
    Ok((out, model, stream))
}

/// The thread id of a `saengharness-thread-<id>` key (attribution only: one login on disk).
fn thread_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        // silent-ok: a non-ASCII or foreign key is the no-thread case
        .ok()?
        .strip_prefix("Bearer saengharness-thread-")
        .map(str::to_owned)
}

async fn chat(State(api): State<Arc<Api>>, headers: HeaderMap, body: Bytes) -> Response {
    let (body, model, stream) = match prepare(&body) {
        Ok(prepared) => prepared,
        Err(reason) => return error_body(StatusCode::BAD_REQUEST, reason, "invalid_request_error"),
    };
    let thread = thread_of(&headers);
    let started = std::time::Instant::now();
    let url = format!("{}/chat/completions", api.upstream);
    let build = |token: &str| {
        let mut request = api.http.post(&url).body(body.clone());
        if !stream {
            request = request.timeout(crate::cc_api::NONSTREAM_TIMEOUT);
        }
        for (name, value) in upstream_headers(token, &api.version) {
            request = request.header(name, value);
        }
        request
    };
    let response = match with_login(&api, "grok_api.chat", &model, &build).await {
        Ok(response) => response,
        Err(reply) => return *reply,
    };
    let status = response.status();
    if !status.is_success() {
        tracing::warn!(op = "grok_api.chat", model = %model, thread = ?thread, status = status.as_u16(), "grok-api: upstream refused the turn");
        return refusal(response, "grok_api.chat").await;
    }
    tracing::info!(
        op = "grok_api.chat",
        model = %model,
        thread = ?thread,
        stream,
        ms = started.elapsed().as_millis() as u64,
        "grok-api: turn opened"
    );
    if !stream {
        return match response.bytes().await {
            Ok(bytes) => Response::builder()
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(bytes))
                .unwrap_or_else(|_| {
                    error_body(StatusCode::BAD_GATEWAY, "response body", "api_error")
                }),
            Err(err) => error_body(
                StatusCode::BAD_GATEWAY,
                format!("upstream body: {err}"),
                "upstream_error",
            ),
        };
    }
    crate::api_proxy::relay_sse(
        response.bytes_stream(),
        api.idle,
        "grok_api.chat",
        crate::api_proxy::relay::Passthrough,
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
        version: Mutex<String>,
        body: Mutex<Value>,
        form: Mutex<String>,
    }

    /// A stub proxy + issuer: `/v1/chat/completions` answers 401 for `eyJ.old` (when
    /// `reject_old`), 426 without the version header, else a canned completion or SSE;
    /// discovery names `/oauth2/token`, which rotates both tokens.
    async fn stub(seen: Arc<Seen>, reject_old: bool) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let issuer = base.clone();
        let chat_seen = seen.clone();
        let token_seen = seen.clone();
        let app = Router::new()
            .route(
                "/v1/chat/completions",
                post(move |headers: HeaderMap, body: Bytes| {
                    let seen = chat_seen.clone();
                    async move {
                        seen.hits.fetch_add(1, Ordering::SeqCst);
                        let text = |name: &str| {
                            headers
                                .get(name)
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or_default()
                                .to_owned()
                        };
                        let auth = text("authorization");
                        seen.authorization.lock().unwrap().push(auth.clone());
                        *seen.version.lock().unwrap() = text(VERSION_HEADER);
                        let parsed: Value = serde_json::from_slice(&body).unwrap();
                        *seen.body.lock().unwrap() = parsed.clone();
                        if text(VERSION_HEADER).is_empty() {
                            return (StatusCode::UPGRADE_REQUIRED, "{\"error\":\"Your Grok CLI version (none) is outdated\"}").into_response();
                        }
                        if reject_old && auth == "Bearer eyJ.old" {
                            return (StatusCode::UNAUTHORIZED, "{\"error\":\"expired\"}").into_response();
                        }
                        if parsed["stream"].as_bool() == Some(true) {
                            return (
                                [(header::CONTENT_TYPE, "text/event-stream")],
                                "data: {\"choices\":[{\"delta\":{\"content\":\"Pong\"}}]}\n\ndata: [DONE]\n\n",
                            )
                                .into_response();
                        }
                        axum::Json(json!({"object": "chat.completion", "choices": [{"message": {"role": "assistant", "content": "Pong"}}]})).into_response()
                    }
                }),
            )
            .route(
                "/v1/billing",
                get(
                    move |headers: HeaderMap,
                          query: axum::extract::RawQuery| async move {
                        let auth = headers
                            .get("authorization")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_owned();
                        if reject_old && auth == "Bearer eyJ.old" {
                            return (StatusCode::UNAUTHORIZED, "{\"error\":\"expired\"}")
                                .into_response();
                        }
                        assert_eq!(query.0.as_deref(), Some("format=credits"));
                        include_str!("../../../../tests/fixtures/grok_billing_credits.json")
                            .into_response()
                    },
                ),
            )
            .route(
                "/.well-known/openid-configuration",
                get(move || {
                    let issuer = issuer.clone();
                    async move { axum::Json(json!({"token_endpoint": format!("{issuer}/oauth2/token")})) }
                }),
            )
            .route(
                "/oauth2/token",
                post(move |body: String| {
                    let seen = token_seen.clone();
                    async move {
                        seen.refreshes.fetch_add(1, Ordering::SeqCst);
                        *seen.form.lock().unwrap() = body;
                        axum::Json(json!({"access_token": "eyJ.new", "refresh_token": "rt-new", "expires_in": 21600}))
                    }
                }),
            );
        tokio::spawn(async move {
            // silent-ok: the stub dies with the test runtime
            let _ = axum::serve(listener, app).await;
        });
        base
    }

    pub(super) fn auth_file(dir: &Path, issuer: &str, expires_at: &str) -> PathBuf {
        let path = dir.join("auth.json");
        let doc = json!({format!("{issuer}::cid"): {
            "key": "eyJ.old", "auth_mode": "oidc", "email": "a@b.c",
            "refresh_token": "rt-old", "expires_at": expires_at,
            "oidc_issuer": issuer, "oidc_client_id": "cid"
        }});
        std::fs::write(&path, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
        path
    }

    pub(super) async fn serve(api: impl FnOnce(u16) -> Api) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = routes(Arc::new(api(port)));
        tokio::spawn(async move {
            // silent-ok: the server dies with the test runtime
            let _ = axum::serve(listener, app).await;
        });
        port
    }

    async fn post_chat(port: u16, body: Value) -> reqwest::Response {
        reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/grok/v1/chat/completions"))
            .bearer_auth("saengharness-thread-42")
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    /// Owner 2026-11-19: the Grok card draws a 7d bar with its reset from the billing answer.
    #[test]
    fn the_billing_answer_reads_as_the_weekly_window_and_nothing_else_does() {
        let body: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/grok_billing_credits.json"
        ))
        .unwrap();
        let end = chrono::DateTime::parse_from_rfc3339("2026-11-24T06:15:13.645+00:00")
            .unwrap()
            .timestamp();
        assert_eq!(
            parse_usage(&body),
            Ok(Weekly {
                percent: 100,
                reset: Some(end)
            })
        );
        let mut monthly = body.clone();
        monthly["config"]["currentPeriod"]["type"] = json!("USAGE_PERIOD_TYPE_MONTHLY");
        assert!(parse_usage(&monthly).unwrap_err().contains("not weekly"));
        let mut no_pct = body.clone();
        no_pct["config"]["creditUsagePercent"] = Value::Null;
        assert_eq!(
            parse_usage(&no_pct),
            Err("no creditUsagePercent".to_string())
        );
        let mut over = body;
        over["config"]["creditUsagePercent"] = json!(140.2);
        over["config"]["currentPeriod"]["end"] = json!("soon");
        assert_eq!(
            parse_usage(&over),
            Ok(Weekly {
                percent: 100,
                reset: None
            })
        );
    }

    #[tokio::test]
    async fn the_usage_route_refreshes_an_expired_login_and_passes_the_billing_through() {
        let seen = Arc::new(Seen::default());
        let base = stub(seen.clone(), true).await;
        let dir = tempfile::tempdir().unwrap();
        let path = auth_file(dir.path(), &base, "2099-01-01T00:00:00Z");
        let port = serve(|port| {
            Api::new(port, reqwest::Client::new(), path.clone(), "1.0.88")
                .with_upstream(format!("{base}/v1"))
        })
        .await;
        let response = reqwest::get(format!("http://127.0.0.1:{port}/grok/v1/usage"))
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        let body: Value = response.json().await.unwrap();
        assert_eq!(parse_usage(&body).unwrap().percent, 100);
        assert_eq!(
            seen.refreshes.load(Ordering::SeqCst),
            1,
            "the 401 refreshed once"
        );
        assert_eq!(token::read(&path).unwrap().access_token, "eyJ.new");
    }

    #[test]
    fn xhigh_is_clamped_to_high_on_grok_45_only() {
        assert_eq!(clamp_effort("grok-4.5", "xhigh"), Some("high"));
        assert_eq!(clamp_effort("GROK-4.5", "xhigh"), Some("high"));
        assert_eq!(clamp_effort("grok-4.5", "high"), None);
        assert_eq!(clamp_effort("grok-4.7", "xhigh"), None);
        assert_eq!(efforts_of("grok-4.5"), ["low", "medium", "high"]);
        assert_eq!(efforts_of("grok-4.7-build-fast"), EFFORTS);
    }

    #[test]
    fn the_upstream_headers_carry_the_bearer_and_the_client_version() {
        let headers = upstream_headers("tok", "1.0.88");
        assert!(headers.contains(&("Authorization", "Bearer tok".to_string())));
        assert!(headers.contains(&(VERSION_HEADER, "1.0.88".to_string())));
        assert_eq!(VERSION_HEADER, "x-grok-client-version");
    }

    #[test]
    fn only_a_base_url_under_grok_is_this_endpoint() {
        let bot = "http://127.0.0.1:8766";
        assert!(serves("http://127.0.0.1:8766/grok/v1", bot));
        assert!(serves("http://localhost:8766/grok/v1/", bot));
        assert!(!serves("http://127.0.0.1:8766/v1", bot), "cc-api");
        assert!(!crate::cc_api::serves("http://127.0.0.1:8766/grok/v1", bot));
        assert!(!serves("https://cli-chat-proxy.grok.com/v1", bot));
        let home = Path::new("h");
        assert!(auth_path(home).ends_with("auth.json"));
    }

    #[tokio::test]
    async fn a_fresh_login_goes_upstream_with_bearer_version_and_a_clamped_effort() {
        let seen = Arc::new(Seen::default());
        let base = stub(seen.clone(), false).await;
        let dir = tempfile::tempdir().unwrap();
        let path = auth_file(dir.path(), &base, "2099-01-01T00:00:00Z");
        let port = serve(|port| {
            Api::new(port, reqwest::Client::new(), path.clone(), " 1.0.88 ")
                .with_upstream(format!("{base}/v1"))
        })
        .await;
        let response = post_chat(
            port,
            json!({"model": "grok-4.5", "reasoning_effort": "xhigh", "messages": [{"role": "user", "content": "Ping"}]}),
        )
        .await;
        assert_eq!(response.status(), 200);
        let answer: Value = response.json().await.unwrap();
        assert_eq!(answer["choices"][0]["message"]["content"], "Pong");
        assert_eq!(*seen.authorization.lock().unwrap(), ["Bearer eyJ.old"]);
        assert_eq!(*seen.version.lock().unwrap(), "1.0.88");
        assert_eq!(seen.body.lock().unwrap()["reasoning_effort"], "high");
        assert_eq!(seen.refreshes.load(Ordering::SeqCst), 0);

        let response = post_chat(
            port,
            json!({"model": "grok-4.7", "stream": true, "reasoning_effort": "xhigh", "messages": []}),
        )
        .await;
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/event-stream"
        );
        let text = response.text().await.unwrap();
        assert!(
            text.contains("Pong") && text.ends_with("data: [DONE]\n\n"),
            "{text}"
        );
        assert_eq!(seen.body.lock().unwrap()["reasoning_effort"], "xhigh");
        assert_eq!(seen.hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn an_expiring_login_is_refreshed_once_and_written_back() {
        let seen = Arc::new(Seen::default());
        let base = stub(seen.clone(), true).await;
        let dir = tempfile::tempdir().unwrap();
        let path = auth_file(dir.path(), &base, "2020-01-01T00:00:00Z");
        let port = serve(|port| {
            Api::new(port, reqwest::Client::new(), path.clone(), "1.0.88")
                .with_upstream(format!("{base}/v1"))
        })
        .await;
        let body = json!({"model": "grok-4.6", "messages": []});
        let (a, b) = tokio::join!(post_chat(port, body.clone()), post_chat(port, body));
        assert_eq!((a.status(), b.status()), (StatusCode::OK, StatusCode::OK));
        assert_eq!(
            seen.refreshes.load(Ordering::SeqCst),
            1,
            "one refresh for two turns"
        );
        assert_eq!(
            *seen.form.lock().unwrap(),
            "grant_type=refresh_token&refresh_token=rt-old&client_id=cid"
        );
        let creds = token::read(&path).unwrap();
        assert_eq!(creds.access_token, "eyJ.new");
        assert_eq!(creds.refresh_token, "rt-new");
        assert!(token::fresh(creds.expires_at_ms, now_ms()));
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(doc[&creds.entry]["email"], "a@b.c", "other fields kept");
        assert!(
            seen.authorization
                .lock()
                .unwrap()
                .iter()
                .all(|auth| auth == "Bearer eyJ.new")
        );
    }

    #[tokio::test]
    async fn an_upstream_401_refreshes_and_retries_once() {
        let seen = Arc::new(Seen::default());
        let base = stub(seen.clone(), true).await;
        let dir = tempfile::tempdir().unwrap();
        let path = auth_file(dir.path(), &base, "2099-01-01T00:00:00Z");
        let port = serve(|port| {
            Api::new(port, reqwest::Client::new(), path.clone(), "1.0.88")
                .with_upstream(format!("{base}/v1"))
        })
        .await;
        let response = post_chat(port, json!({"model": "grok-4.7", "messages": []})).await;
        assert_eq!(response.status(), 200);
        assert_eq!(
            *seen.authorization.lock().unwrap(),
            ["Bearer eyJ.old", "Bearer eyJ.new"]
        );
        assert_eq!(seen.refreshes.load(Ordering::SeqCst), 1);
        assert_eq!(token::read(&path).unwrap().access_token, "eyJ.new");
    }

    #[tokio::test]
    async fn refusals_are_openai_shaped() {
        let seen = Arc::new(Seen::default());
        let base = stub(seen.clone(), false).await;
        let dir = tempfile::tempdir().unwrap();
        let path = auth_file(dir.path(), &base, "2099-01-01T00:00:00Z");
        // No version header -> the proxy's 426 comes back with the config hint.
        let port = serve(|port| {
            Api::new(port, reqwest::Client::new(), path.clone(), "")
                .with_upstream(format!("{base}/v1"))
        })
        .await;
        let response = post_chat(port, json!({"model": "grok-4.7", "messages": []})).await;
        assert_eq!(response.status(), 426);
        let error: Value = response.json().await.unwrap();
        assert!(
            error["error"]["message"]
                .as_str()
                .unwrap()
                .contains("grok_client_version")
        );
        let response = post_chat(port, json!({"messages": []})).await;
        assert_eq!(response.status(), 400);
        let response = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/grok/v1/chat/completions"))
            .body("{")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 400);
        // No login on disk -> 401 naming `grok login`, nothing upstream.
        let hits = seen.hits.load(Ordering::SeqCst);
        let missing = dir.path().join("none.json");
        let port = serve(|port| Api::new(port, reqwest::Client::new(), missing, "1.0.88")).await;
        let response = post_chat(port, json!({"model": "grok-4.7", "messages": []})).await;
        assert_eq!(response.status(), 401);
        assert!(response.text().await.unwrap().contains("grok login"));
        assert_eq!(seen.hits.load(Ordering::SeqCst), hits);
        // A dead upstream -> 502 upstream_error.
        let port = serve(|port| {
            Api::new(port, reqwest::Client::new(), path.clone(), "1.0.88")
                .with_upstream("http://127.0.0.1:9/v1")
                .with_idle(std::time::Duration::from_secs(2))
        })
        .await;
        let response = post_chat(port, json!({"model": "grok-4.7", "messages": []})).await;
        assert_eq!(response.status(), 502);
        assert!(response.text().await.unwrap().contains("upstream_error"));
    }

    #[tokio::test]
    async fn a_refresh_without_a_refresh_token_or_a_dead_issuer_answers_401() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        std::fs::write(
            &path,
            json!({"x": {"key": "k", "expires_at": "2020-01-01T00:00:00Z"}}).to_string(),
        )
        .unwrap();
        let port = serve(|port| Api::new(port, reqwest::Client::new(), path.clone(), "1")).await;
        let response = post_chat(port, json!({"model": "grok-4.7", "messages": []})).await;
        assert_eq!(response.status(), 401);
        assert!(response.text().await.unwrap().contains("refresh failed"));
        // Discovery and token endpoint both dead: the fallback URL is tried and fails.
        let path = auth_file(dir.path(), "http://127.0.0.1:9", "2020-01-01T00:00:00Z");
        let port = serve(|port| Api::new(port, reqwest::Client::new(), path.clone(), "1")).await;
        let response = post_chat(port, json!({"model": "grok-4.7", "messages": []})).await;
        assert_eq!(response.status(), 401);
    }

    #[tokio::test]
    async fn models_lists_the_taxonomy_with_window_and_efforts_and_strangers_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let port =
            serve(|port| Api::new(port, reqwest::Client::new(), dir.path().join("a.json"), "1"))
                .await;
        let list: Value = reqwest::get(format!("http://127.0.0.1:{port}/grok/v1/models"))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let ids: Vec<_> = list["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            ids,
            ["grok-4.7-build-fast", "grok-4.7", "grok-4.6", "grok-4.5"]
        );
        assert_eq!(list["data"][0]["name"], "Grok 4.7 Fast");
        assert_eq!(
            list["data"][3]["reasoning_efforts"],
            json!(["low", "medium", "high"])
        );
        assert_eq!(list["data"][1]["context_window"], 256000);
        let response = reqwest::Client::new()
            .get(format!("http://127.0.0.1:{port}/grok/v1/models"))
            .header(header::HOST, "evil:1")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403);
    }
}
