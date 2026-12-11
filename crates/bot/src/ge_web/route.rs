//! `/ge/v1` on the memory-API socket: an OpenAI-compatible chat-completions route that drives the
//! Gemini Enterprise web chat ([`super::page`]) with [`super::codec`] (docs/ge-web.md). One global
//! lock serializes every request: one tab, one chat at a time. Logs carry lengths, never text, except
//! the raw answer (first 2000 chars) of a repaired or malformed `tool_call` answer.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use common::config::Settings;
use common::config::keys;
use serde_json::{Value, json};

use super::codec::{self, Parsed, Request};
use super::page::{Page, PageError};
use crate::api_proxy::{error_body, openai};

/// The one model the route offers (the page's model label is `[ge_web] model_label`).
pub const MODEL: &str = "gemini-4-neon";
/// Provider key (`[provider_ge_web]`).
pub const PROVIDER: &str = "ge_web";
/// The 503 message of a blank `[ge_web] url`.
pub const BLANK_URL: &str =
    "ge_web is not configured: set [ge_web] url to the Gemini Enterprise home URL";
pub const SIGNED_OUT: &str = "Gemini Enterprise is signed out in the bot's Chrome: log in there (aipass LINE/Microsoft button) and retry";

/// `[saengharness] ge_web` + `[ge_web]`.
#[derive(Debug, Clone)]
pub struct Config {
    pub enabled: bool,
    pub url: String,
    /// `[ge_web] provider_name`: typed into Google Cloud's `Provider Sign in` page; blank = skip.
    pub provider_name: String,
    pub model_label: String,
    pub answer_timeout_s: u64,
    pub min_gap_ms: u64,
    pub max_result_chars: usize,
}

impl Config {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            enabled: settings.bool(keys::SAENGHARNESS_GE_WEB),
            url: settings.str(keys::GE_WEB_URL).trim().to_owned(),
            provider_name: settings.str(keys::GE_WEB_PROVIDER_NAME).trim().to_owned(),
            model_label: settings.str(keys::GE_WEB_MODEL_LABEL).trim().to_owned(),
            answer_timeout_s: settings.int(keys::GE_WEB_ANSWER_TIMEOUT_S, 10, 86_400) as u64,
            min_gap_ms: settings.int(keys::GE_WEB_MIN_GAP_MS, 0, 600_000) as u64,
            max_result_chars: settings.int(keys::GE_WEB_MAX_RESULT_CHARS, 100, 10_000_000) as usize,
        }
    }
}

/// Whether a provider `base_url` points at this route on the bot's socket.
pub fn serves(base_url: &str, bot_url: &str) -> bool {
    crate::api_proxy::serves(base_url, bot_url, "/ge/v1")
}

pub type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The page operations the route needs (test seam; production = [`Page`]).
pub trait Driver: Send {
    fn ensure_model<'a>(&'a mut self, label: &'a str) -> Fut<'a, Result<(), PageError>>;
    fn new_chat(&mut self) -> Fut<'_, Result<(), PageError>>;
    fn send<'a>(
        &'a mut self,
        text: &'a str,
        timeout: Duration,
    ) -> Fut<'a, Result<String, PageError>>;
}

impl Driver for Page {
    fn ensure_model<'a>(&'a mut self, label: &'a str) -> Fut<'a, Result<(), PageError>> {
        Box::pin(Page::ensure_model(self, label))
    }
    fn new_chat(&mut self) -> Fut<'_, Result<(), PageError>> {
        Box::pin(Page::new_chat(self))
    }
    fn send<'a>(
        &'a mut self,
        text: &'a str,
        timeout: Duration,
    ) -> Fut<'a, Result<String, PageError>> {
        Box::pin(Page::send(self, text, timeout))
    }
}

/// Opens a [`Driver`] on the signed-in tab.
pub trait Attach: Send + Sync {
    fn attach(&self) -> Fut<'_, Result<Box<dyn Driver>, PageError>>;
}

/// Production attach: the bot's own Chrome profile dir.
pub struct ProfileAttach(pub PathBuf);

impl Attach for ProfileAttach {
    fn attach(&self) -> Fut<'_, Result<Box<dyn Driver>, PageError>> {
        Box::pin(async move {
            let page = Page::attach(&self.0).await?;
            Ok(Box::new(page) as Box<dyn Driver>)
        })
    }
}

#[derive(Default)]
struct Session {
    /// Messages already in the GE chat.
    sent: usize,
    /// Answers given; part of every tool call id.
    turns: u64,
}

#[derive(Default)]
struct Shared {
    page: Option<Box<dyn Driver>>,
    last_send: Option<Instant>,
    sessions: HashMap<String, Session>,
}

pub struct Api {
    port: u16,
    config: Config,
    attach: Arc<dyn Attach>,
    state: tokio::sync::Mutex<Shared>,
    /// `sessions.len()` as of the last finished turn (readable while a turn holds `state`).
    known: AtomicUsize,
}

/// What `!ge status` shows of the route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteSnapshot {
    /// A turn holds the route mutex.
    pub busy: bool,
    pub sessions: usize,
}

impl Api {
    /// Never waits: `busy` = the mutex is held by a turn.
    pub fn snapshot(&self) -> RouteSnapshot {
        RouteSnapshot {
            busy: self.state.try_lock().is_err(),
            sessions: self.known.load(Ordering::Relaxed),
        }
    }

    pub fn new(port: u16, config: Config, attach: Arc<dyn Attach>) -> Self {
        Self {
            port,
            config,
            attach,
            state: tokio::sync::Mutex::new(Shared::default()),
            known: AtomicUsize::new(0),
        }
    }
}

/// Behind the loopback guard (no LAN peers: the route drives the owner's browser).
pub fn routes(api: Arc<Api>) -> Router {
    let guard = crate::lan::ProxyGuard {
        port: api.port,
        lan: false,
        message: "host or origin",
        op: "ge_web.guard",
    };
    let router = Router::new()
        .route("/ge/v1/chat/completions", post(chat))
        .route("/ge/v1/models", get(models));
    crate::api_proxy::guarded(router, guard).with_state(api)
}

async fn models() -> Response {
    axum::Json(json!({"object": "list", "data": [{
        "id": MODEL, "object": "model", "owned_by": "google", "name": "Gemini 4 Neon",
    }]}))
    .into_response()
}

/// What one exchange produced.
struct Answer {
    parsed: Parsed,
    sent_chars: usize,
    answer_chars: usize,
}

impl Shared {
    /// Sleeps out `min_gap_ms` since the last send, then sends.
    async fn send(
        &mut self,
        cfg: &Config,
        text: &str,
        sent_chars: &mut usize,
    ) -> Result<String, PageError> {
        if let Some(at) = self.last_send {
            let gap = Duration::from_millis(cfg.min_gap_ms);
            if let Some(wait) = gap.checked_sub(at.elapsed()) {
                tokio::time::sleep(wait).await;
            }
        }
        *sent_chars += text.chars().count();
        self.last_send = Some(Instant::now());
        let Some(page) = self.page.as_mut() else {
            return Err(PageError::NoTab);
        };
        page.send(text, Duration::from_secs(cfg.answer_timeout_s))
            .await
    }

    /// One planned exchange on the page: open/choose, send, parse, one retry on a bad block.
    async fn exchange(
        &mut self,
        api: &Api,
        plan: &codec::Send,
    ) -> Result<(Answer, String), PageError> {
        if self.page.is_none() {
            self.page = Some(api.attach.attach().await?);
        }
        {
            let Some(page) = self.page.as_mut() else {
                return Err(PageError::NoTab);
            };
            if plan.new_chat {
                page.new_chat().await?;
            }
            page.ensure_model(&api.config.model_label).await?;
        }
        let mut sent_chars = 0;
        let mut raw = self.send(&api.config, &plan.text, &mut sent_chars).await?;
        let mut parsed = codec::parse_answer(&raw);
        if let Some(cause) = &parsed.repaired {
            tracing::warn!(op = "ge_web.codec", step = "repaired", cause = %cause, raw = %log_raw(&raw), "ge-web: tool_call repaired, text after the first JSON object dropped");
        }
        if let Some(reason) = parsed.error.clone() {
            tracing::warn!(op = "ge_web.codec", step = "malformed", cause = %reason, raw = %log_raw(&raw), "ge-web: malformed tool_call");
            tracing::warn!(op = "ge_web.chat", step = "retry", cause = %reason, "ge-web: malformed tool_call, asking once more");
            raw = self
                .send(&api.config, &codec::retry_prompt(&reason), &mut sent_chars)
                .await?;
            parsed = codec::parse_answer(&raw);
            if let Some(cause) = &parsed.repaired {
                tracing::warn!(op = "ge_web.codec", step = "repaired", cause = %cause, raw = %log_raw(&raw), "ge-web: tool_call repaired on retry");
            }
            if let Some(cause) = &parsed.error {
                tracing::error!(op = "ge_web.chat", step = "retry_failed", cause = %cause, raw = %log_raw(&raw), next = "content", "ge-web: retry answer still malformed, returning it as text");
                parsed = Parsed {
                    content: Some(raw.clone()),
                    ..Parsed::default()
                };
            }
        }
        let answer_chars = raw.chars().count();
        Ok((
            Answer {
                parsed,
                sent_chars,
                answer_chars,
            },
            raw,
        ))
    }
}

/// First 2000 chars of a model answer for a log line (char-boundary safe).
fn log_raw(raw: &str) -> &str {
    raw.char_indices().nth(2000).map_or(raw, |(i, _)| &raw[..i])
}

fn page_error(err: &PageError) -> Response {
    match err {
        PageError::NotLoggedIn => {
            error_body(StatusCode::UNAUTHORIZED, SIGNED_OUT, "authentication_error")
        }
        PageError::ModelMissing { wanted, seen } => error_body(
            StatusCode::BAD_REQUEST,
            format!("model {wanted:?} not in the Gemini Enterprise model menu (seen: {seen:?})"),
            "invalid_request_error",
        ),
        PageError::Timeout(s) => error_body(
            StatusCode::GATEWAY_TIMEOUT,
            format!("no finished answer within {s} s"),
            "timeout_error",
        ),
        other => error_body(
            StatusCode::BAD_GATEWAY,
            format!("gemini enterprise page: {other}"),
            "upstream_error",
        ),
    }
}

async fn chat(State(api): State<Arc<Api>>, body: Bytes) -> Response {
    if api.config.url.is_empty() {
        tracing::error!(
            op = "ge_web.chat",
            step = "config",
            cause = "[ge_web] url is blank"
        );
        return error_body(StatusCode::SERVICE_UNAVAILABLE, BLANK_URL, "api_error");
    }
    let value: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(err) => {
            tracing::error!(op = "ge_web.chat", step = "parse_body", cause = %err);
            return error_body(
                StatusCode::BAD_REQUEST,
                format!("body: {err}"),
                "invalid_request_error",
            );
        }
    };
    let stream = value["stream"].as_bool().unwrap_or(false);
    let model = value["model"].as_str().unwrap_or(MODEL).to_owned();
    let req: Request = match serde_json::from_value(value) {
        Ok(r) => r,
        Err(err) => {
            tracing::error!(op = "ge_web.chat", step = "parse_request", cause = %err);
            return error_body(
                StatusCode::BAD_REQUEST,
                format!("body: {err}"),
                "invalid_request_error",
            );
        }
    };
    let started = Instant::now();
    let key = codec::session_key(&req);
    let mut st = api.state.lock().await;
    let sent = st.sessions.get(&key).map_or(0, |s| s.sent);
    let plan = codec::plan_send(&req, sent, api.config.max_result_chars);
    let mut attempt = 0;
    let result = loop {
        match st.exchange(&api, &plan).await {
            Err(PageError::Cdp(cause)) if attempt == 0 => {
                attempt += 1;
                st.page = None;
                tracing::warn!(op = "ge_web.chat", step = "reattach", cause = %cause, "ge-web: cdp error, re-attaching once");
            }
            other => break other,
        }
    };
    let session = st.sessions.entry(key.clone()).or_default();
    let session_tag: String = key.chars().take(8).collect();
    let (answer, _raw) = match result {
        Ok(ok) => ok,
        Err(err) => {
            // The chat state is unknown: the next request opens a new chat.
            session.sent = 0;
            if matches!(err, PageError::Cdp(_)) {
                st.page = None;
            }
            api.known.store(st.sessions.len(), Ordering::Relaxed);
            tracing::error!(op = "ge_web.chat", step = "exchange", session = %session_tag, new_chat = plan.new_chat, cause = %err, "ge-web: turn failed");
            return page_error(&err);
        }
    };
    session.sent = plan.new_sent_count;
    session.turns += 1;
    let turn = session.turns;
    api.known.store(st.sessions.len(), Ordering::Relaxed);
    drop(st);
    let calls: Vec<Value> = answer
        .parsed
        .tool_calls
        .iter()
        .enumerate()
        .map(|(i, c)| {
            json!({
                "id": format!("call_{turn}_{i}"),
                "type": "function",
                "function": {"name": c.name, "arguments": c.arguments_json},
            })
        })
        .collect();
    tracing::info!(
        op = "ge_web.chat",
        session = %session_tag,
        new_chat = plan.new_chat,
        sent_chars = answer.sent_chars,
        answer_chars = answer.answer_chars,
        tool_calls = calls.len(),
        ms = started.elapsed().as_millis() as u64,
        "ge-web: turn done"
    );
    let finish = if calls.is_empty() {
        "stop"
    } else {
        "tool_calls"
    };
    let id = format!("chatcmpl-{}", crate::api_proxy::uuid_v4());
    let usage = openai::usage(answer.sent_chars as u64 / 4, answer.answer_chars as u64 / 4);
    let content = answer.parsed.content;
    if !stream {
        let mut message = json!({"role": "assistant", "content": content});
        if !calls.is_empty() {
            message["tool_calls"] = Value::Array(calls);
        }
        return axum::Json(openai::completion(&id, &model, message, finish, usage)).into_response();
    }
    let mut delta = json!({"role": "assistant"});
    if let Some(text) = content {
        delta["content"] = json!(text);
    }
    if !calls.is_empty() {
        delta["tool_calls"] = Value::Array(
            calls
                .into_iter()
                .enumerate()
                .map(|(i, mut c)| {
                    c["index"] = json!(i);
                    c
                })
                .collect(),
        );
    }
    let mut out = String::new();
    for frame in [
        openai::chunk(&id, &model, delta, None),
        openai::chunk(&id, &model, json!({}), Some(finish)),
    ] {
        out.push_str(&format!("data: {frame}\n\n"));
    }
    out.push_str("data: [DONE]\n\n");
    ([(header::CONTENT_TYPE, "text/event-stream")], out).into_response()
}
