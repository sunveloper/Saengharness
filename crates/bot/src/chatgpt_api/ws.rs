//! Persistent WebSocket primary transport for `chatgpt_api` (`wss://chatgpt.com/backend-api/codex/responses`),
//! with append-only `previous_response_id` delta framing and automatic fallback to HTTP/2 SSE.
//!
//! Wire contract (probed live 2026-12-09, CLI 0.174.0):
//! - Upgrade headers: `Authorization`, `chatgpt-account-id`, `originator`, `version`, `User-Agent`,
//!   `OpenAI-Beta: responses_websockets=2026-02-06`, `session_id` (UUIDv5), and `x-codex-turn-state`
//!   when cached for the current logical turn.
//! - Request frame: `{"type": "response.create", ...}` with `store: false` and NO `stream` field.
//!   When a warm socket's recorded history matches a strict prefix of the incoming `input` (and
//!   `model`, `instructions`, `tools` are unchanged), the frame carries `previous_response_id` and
//!   only the delta `input` items.
//! - Server events mirror HTTP SSE (`response.*`) plus `codex.response.metadata` (which carries
//!   `headers["x-codex-turn-state"]`) and `codex.rate_limits`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Map, Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{HeaderName, HeaderValue};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::{
    ReasoningCache, SESSION_ID_HEADER, TURN_STATE_HEADER, TurnStateCache, save_captured_reasoning,
    stream, token, upstream_headers,
};
use crate::api_proxy::error_body;
use crate::api_proxy::relay::{DONE, data as sse_data, frames as sse_frames};

/// Upstream beta header required for Codex Responses WebSocket mode (probed 2026-12-09).
pub const BETA_HEADER: &str = "OpenAI-Beta";
pub const BETA_VALUE: &str = "responses_websockets=2026-02-06";

const MAX_CONNS: usize = 32;
const IDLE_TTL: Duration = Duration::from_secs(300);
const CONNECT_CAP: Duration = Duration::from_secs(15);

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;
pub(crate) type WsKey = (String, String);

/// Converts an HTTP(S) upstream base (`https://chatgpt.com/backend-api`) into the Responses WS URL.
pub fn ws_url(upstream: &str) -> Option<String> {
    let base = upstream.trim().trim_end_matches('/');
    if let Some(rest) = base.strip_prefix("https://") {
        Some(format!("wss://{rest}/codex/responses"))
    } else {
        base.strip_prefix("http://")
            .map(|rest| format!("ws://{rest}/codex/responses"))
    }
}

/// Snapshot of the last completed response on a pooled socket for incremental prefix diffing.
#[derive(Debug, Clone, Default)]
pub struct ConnState {
    pub last_response_id: Option<String>,
    pub last_model: String,
    pub last_instructions: String,
    pub last_tools: Value,
    pub last_history: Vec<Value>,
}

/// Builds a WS `response.create` JSON frame. Returns `(frame, incremental)`.
/// Uses `previous_response_id` + delta `input` only when `model`, `instructions`, `tools` match
/// `prev` and `prev.last_history` is a strict prefix of the incoming `input`.
pub fn build_frame(payload: &Map<String, Value>, prev: Option<&ConnState>) -> (Value, bool) {
    let model = payload.get("model").and_then(Value::as_str).unwrap_or("");
    let instructions = payload
        .get("instructions")
        .and_then(Value::as_str)
        .unwrap_or("");
    let tools = payload.get("tools").unwrap_or(&Value::Null);
    let input = payload
        .get("input")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);

    let mut frame = payload.clone();
    frame.remove("stream");
    frame.insert("type".into(), json!("response.create"));

    if let Some(state) = prev
        && let Some(prev_id) = state.last_response_id.as_deref().filter(|s| !s.is_empty())
        && !state.last_history.is_empty()
        && state.last_model == model
        && state.last_instructions == instructions
        && &state.last_tools == tools
        && input.len() > state.last_history.len()
        && input[..state.last_history.len()] == state.last_history[..]
    {
        let delta = input[state.last_history.len()..].to_vec();
        frame.insert("previous_response_id".into(), json!(prev_id));
        frame.insert("input".into(), Value::Array(delta));
        return (Value::Object(frame), true);
    }

    frame.remove("previous_response_id");
    (Value::Object(frame), false)
}

pub(crate) struct WsConn {
    stream: WsStream,
    state: ConnState,
    last_used: Instant,
}

/// Bounded pool of idle WebSockets keyed by `(session_uuid, account_id)`.
/// Connections are removed on checkout and re-inserted only after `response.completed`, so no
/// mutex is ever held across `.await` and a broken/aborted socket never re-enters the pool.
#[derive(Default)]
pub(crate) struct WsPool {
    conns: Mutex<HashMap<WsKey, WsConn>>,
}

impl WsPool {
    pub(crate) fn checkout(&self, key: &WsKey) -> Option<WsConn> {
        // silent-ok: poisoned pool falls back to opening a fresh connection
        let mut guard = self.conns.lock().ok()?;
        let now = Instant::now();
        guard.retain(|_, c| now.saturating_duration_since(c.last_used) < IDLE_TTL);
        guard.remove(key)
    }

    pub(crate) fn checkin(&self, key: WsKey, mut conn: WsConn) {
        let now = Instant::now();
        conn.last_used = now;
        // silent-ok: poisoned pool simply drops the idle connection
        let Ok(mut guard) = self.conns.lock() else {
            return;
        };
        guard.retain(|_, c| now.saturating_duration_since(c.last_used) < IDLE_TTL);
        if guard.len() >= MAX_CONNS
            && !guard.contains_key(&key)
            && let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, c)| c.last_used)
                .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest);
        }
        guard.insert(key, conn);
    }
}

pub(crate) struct OpenCtx<'a> {
    pub upstream: &'a str,
    pub version: &'a str,
    pub idle: Duration,
    pub creds: &'a token::Creds,
    pub session_id: &'a str,
    pub turn_id: Option<&'a str>,
    pub turn_state: Option<&'a str>,
    pub prepared: &'a super::request::Prepared,
}

pub(crate) struct OpenedTurn {
    conn: WsConn,
    translator: stream::Translator,
    initial_chunks: Vec<Value>,
    already_done: Option<Result<Value, String>>,
    pub reused: bool,
    pub incremental: bool,
    pub turn_state_sent: bool,
    pub turn_state_saved: bool,
    pub primary_used_pct: Option<String>,
    key: WsKey,
    full_input: Vec<Value>,
    model: String,
    instructions: String,
    tools: Value,
    turn_id: Option<String>,
    stream_mode: bool,
}

pub(crate) enum OpenOutcome {
    Opened(Box<OpenedTurn>),
    Unauthorized,
    Fallback(String),
}

enum StepErr {
    RetryFresh(String),
    Fallback(String),
}

/// Extracts `x-codex-turn-state` from a WS `codex.response.metadata` event's `headers` object.
pub fn extract_metadata_turn_state(ev: &Value) -> Option<String> {
    if ev.get("type").and_then(Value::as_str) != Some("codex.response.metadata") {
        return None;
    }
    let headers = ev.get("headers")?.as_object()?;
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(TURN_STATE_HEADER))
        .and_then(|(_, v)| v.as_str())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

/// Extracts `rate_limits.primary.used_percent` from a WS `codex.rate_limits` event for telemetry.
pub fn extract_rate_limit_pct(ev: &Value) -> Option<String> {
    if ev.get("type").and_then(Value::as_str) != Some("codex.rate_limits") {
        return None;
    }
    let val = ev.pointer("/rate_limits/primary/used_percent")?;
    if let Some(s) = val.as_str() {
        Some(s.to_owned())
    } else if let Some(n) = val.as_i64() {
        Some(n.to_string())
    } else {
        val.as_f64().map(|f| format!("{f:.0}"))
    }
}

fn save_turn_state(
    turn_states: &Arc<Mutex<TurnStateCache>>,
    session_id: &str,
    turn_id: Option<&str>,
    account_id: &str,
    token: String,
) -> bool {
    // silent-ok: poisoned turn-state cache only skips saving sticky routing token
    let Ok(mut guard) = turn_states.lock() else {
        return false;
    };
    guard.save_if_empty(session_id, turn_id, account_id, token)
}

enum ConnectResult {
    Connected(Box<WsConn>, bool),
    Unauthorized,
    Failed(String),
}

async fn connect_ws(
    ctx: &OpenCtx<'_>,
    url: &str,
    turn_states: &Arc<Mutex<TurnStateCache>>,
) -> ConnectResult {
    let mut request = match url.into_client_request() {
        Ok(req) => req,
        Err(err) => return ConnectResult::Failed(format!("ws request: {err}")),
    };
    let mut hdrs = upstream_headers(&ctx.creds.access_token, &ctx.creds.account_id, ctx.version);
    hdrs.retain(|(name, _)| {
        !name.eq_ignore_ascii_case("Content-Type") && !name.eq_ignore_ascii_case("Accept")
    });
    hdrs.push((BETA_HEADER, BETA_VALUE.to_owned()));
    hdrs.push((SESSION_ID_HEADER, ctx.session_id.to_owned()));
    if let Some(ts) = ctx.turn_state.filter(|s| !s.is_empty()) {
        hdrs.push((TURN_STATE_HEADER, ts.to_owned()));
    }
    for (name, value) in hdrs {
        let Ok(hname) = HeaderName::from_bytes(name.as_bytes()) else {
            tracing::warn!(
                op = "chatgpt_api.ws",
                header = name,
                "chatgpt-api: invalid ws header name"
            );
            continue;
        };
        let Ok(hval) = HeaderValue::from_str(&value) else {
            tracing::warn!(
                op = "chatgpt_api.ws",
                header = name,
                "chatgpt-api: invalid ws header value"
            );
            continue;
        };
        request.headers_mut().insert(hname, hval);
    }

    let timeout = ctx.idle.min(CONNECT_CAP);
    let outcome =
        match tokio::time::timeout(timeout, tokio_tungstenite::connect_async(request)).await {
            Ok(res) => res,
            // silent-ok: timeout is surfaced as ConnectResult::Failed for logged HTTP fallback
            Err(_) => {
                return ConnectResult::Failed(format!(
                    "ws handshake timeout after {} s",
                    timeout.as_secs_f64()
                ));
            }
        };
    match outcome {
        Ok((ws, resp)) => {
            let saved = resp
                .headers()
                .get(TURN_STATE_HEADER)
                .and_then(|v| {
                    // silent-ok: non-ASCII upstream header is ignored
                    v.to_str().ok()
                })
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(|token| {
                    save_turn_state(
                        turn_states,
                        ctx.session_id,
                        ctx.turn_id,
                        &ctx.creds.account_id,
                        token.to_owned(),
                    )
                })
                .unwrap_or(false);
            let conn = WsConn {
                stream: ws,
                state: ConnState::default(),
                last_used: Instant::now(),
            };
            ConnectResult::Connected(Box::new(conn), saved)
        }
        Err(tokio_tungstenite::tungstenite::Error::Http(resp))
            if resp.status() == StatusCode::UNAUTHORIZED =>
        {
            ConnectResult::Unauthorized
        }
        Err(tokio_tungstenite::tungstenite::Error::Http(resp)) => {
            ConnectResult::Failed(format!("ws upgrade HTTP {}", resp.status().as_u16()))
        }
        Err(err) => ConnectResult::Failed(format!("ws connect: {err}")),
    }
}

async fn send_and_await_created(
    mut conn: WsConn,
    reused: bool,
    handshake_saved: bool,
    ctx: &OpenCtx<'_>,
    turn_states: &Arc<Mutex<TurnStateCache>>,
    reasoning: &Arc<Mutex<ReasoningCache>>,
) -> Result<OpenedTurn, StepErr> {
    let prev = if reused { Some(&conn.state) } else { None };
    let (frame, incremental) = build_frame(&ctx.prepared.payload, prev);
    if let Err(err) = conn.stream.send(WsMessage::text(frame.to_string())).await {
        let reason = format!("ws send: {err}");
        return Err(if reused {
            StepErr::RetryFresh(reason)
        } else {
            StepErr::Fallback(reason)
        });
    }

    let mut translator = stream::Translator::new(&ctx.prepared.model);
    let mut turn_state_saved = handshake_saved;
    let mut primary_used_pct: Option<String> = None;
    let deadline = tokio::time::Instant::now() + ctx.idle;

    loop {
        let next = match tokio::time::timeout_at(deadline, conn.stream.next()).await {
            Ok(item) => item,
            // silent-ok: elapsed idle timer becomes Fallback / RetryFresh logged by caller
            Err(_) => {
                return Err(StepErr::Fallback(format!(
                    "ws no initial event for {} s",
                    ctx.idle.as_secs_f64()
                )));
            }
        };
        let msg = match next {
            Some(Ok(m)) => m,
            Some(Err(err)) => {
                let reason = format!("ws read before created: {err}");
                return Err(if reused {
                    StepErr::RetryFresh(reason)
                } else {
                    StepErr::Fallback(reason)
                });
            }
            None => {
                let reason = "ws closed before response.created".to_owned();
                return Err(if reused {
                    StepErr::RetryFresh(reason)
                } else {
                    StepErr::Fallback(reason)
                });
            }
        };
        match msg {
            WsMessage::Ping(payload) => {
                if let Err(err) = conn.stream.send(WsMessage::Pong(payload)).await {
                    tracing::warn!(op = "chatgpt_api.ws", error = %err, "chatgpt-api: ws pong failed");
                }
                continue;
            }
            WsMessage::Pong(_) => continue,
            WsMessage::Close(frame) => {
                let reason = format!("ws close before created: {frame:?}");
                return Err(if reused {
                    StepErr::RetryFresh(reason)
                } else {
                    StepErr::Fallback(reason)
                });
            }
            other => {
                // silent-ok: non-text frame (binary/frame) ignored before response.created
                let Ok(text) = other.into_text() else {
                    continue;
                };
                let ev: Value = match serde_json::from_str(&text) {
                    Ok(v) => v,
                    Err(err) => {
                        tracing::warn!(op = "chatgpt_api.ws", error = %err, "chatgpt-api: non-json ws frame");
                        continue;
                    }
                };
                if let Some(ts) = extract_metadata_turn_state(&ev)
                    && save_turn_state(
                        turn_states,
                        ctx.session_id,
                        ctx.turn_id,
                        &ctx.creds.account_id,
                        ts,
                    )
                {
                    turn_state_saved = true;
                }
                if let Some(pct) = extract_rate_limit_pct(&ev) {
                    primary_used_pct = Some(pct);
                }
                let kind = ev.get("type").and_then(Value::as_str).unwrap_or("");
                match kind {
                    "response.failed" | "error" => {
                        let detail = ev
                            .pointer("/response/error/message")
                            .or_else(|| ev.pointer("/error/message"))
                            .or_else(|| ev.get("message"))
                            .and_then(Value::as_str)
                            .unwrap_or("ws error before response.created");
                        let reason = format!("ws pre-created {kind}: {detail}");
                        return Err(if reused || incremental {
                            StepErr::RetryFresh(reason)
                        } else {
                            StepErr::Fallback(reason)
                        });
                    }
                    "response.created" | "response.completed" | "response.incomplete" => {
                        let initial_chunks = translator.event("", &ev);
                        let captured = translator.take_captured_reasoning();
                        if !captured.is_empty() {
                            save_captured_reasoning(
                                reasoning,
                                Some(ctx.session_id),
                                &ctx.creds.account_id,
                                captured,
                            );
                        }
                        let already_done = stream::finished("", &ev);
                        let full_input = ctx
                            .prepared
                            .payload
                            .get("input")
                            .and_then(Value::as_array)
                            .cloned()
                            // silent-ok: Option, payload always carries input array
                            .unwrap_or_default();
                        let instructions = ctx
                            .prepared
                            .payload
                            .get("instructions")
                            .and_then(Value::as_str)
                            // silent-ok: Option, payload always carries instructions
                            .unwrap_or_default()
                            .to_owned();
                        let tools = ctx
                            .prepared
                            .payload
                            .get("tools")
                            .cloned()
                            .unwrap_or(Value::Null);
                        return Ok(OpenedTurn {
                            conn,
                            translator,
                            initial_chunks,
                            already_done,
                            reused,
                            incremental,
                            turn_state_sent: ctx.turn_state.is_some(),
                            turn_state_saved,
                            primary_used_pct,
                            key: (ctx.session_id.to_owned(), ctx.creds.account_id.clone()),
                            full_input,
                            model: ctx.prepared.model.clone(),
                            instructions,
                            tools,
                            turn_id: ctx.turn_id.map(str::to_owned),
                            stream_mode: ctx.prepared.stream,
                        });
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Attempts to open a turn on a pooled or fresh WebSocket; returns `Fallback` on any pre-output
/// transport or upgrade failure so the caller falls back cleanly to HTTP/2 SSE.
pub(crate) async fn try_open(
    ctx: &OpenCtx<'_>,
    pool: &Arc<WsPool>,
    turn_states: &Arc<Mutex<TurnStateCache>>,
    reasoning: &Arc<Mutex<ReasoningCache>>,
) -> OpenOutcome {
    let Some(url) = ws_url(ctx.upstream) else {
        return OpenOutcome::Fallback("unsupported upstream scheme for ws".into());
    };
    let key = (ctx.session_id.to_owned(), ctx.creds.account_id.clone());
    if let Some(pooled) = pool.checkout(&key) {
        match send_and_await_created(pooled, true, false, ctx, turn_states, reasoning).await {
            Ok(opened) => return OpenOutcome::Opened(Box::new(opened)),
            Err(StepErr::RetryFresh(reason)) => {
                tracing::info!(
                    op = "chatgpt_api.ws",
                    reason = %reason,
                    next = "reconnect_fresh",
                    "chatgpt-api: pooled ws reset, opening fresh socket"
                );
            }
            Err(StepErr::Fallback(reason)) => return OpenOutcome::Fallback(reason),
        }
    }
    let (conn, saved) = match connect_ws(ctx, &url, turn_states).await {
        ConnectResult::Connected(conn, saved) => (*conn, saved),
        ConnectResult::Unauthorized => return OpenOutcome::Unauthorized,
        ConnectResult::Failed(reason) => return OpenOutcome::Fallback(reason),
    };
    match send_and_await_created(conn, false, saved, ctx, turn_states, reasoning).await {
        Ok(opened) => OpenOutcome::Opened(Box::new(opened)),
        Err(StepErr::RetryFresh(reason)) | Err(StepErr::Fallback(reason)) => {
            OpenOutcome::Fallback(reason)
        }
    }
}

impl OpenedTurn {
    fn checkin(mut self, pool: &Arc<WsPool>) {
        let Some(resp_id) = self.translator.response_id().map(str::to_owned) else {
            return;
        };
        self.full_input
            .extend(self.translator.canonical_output_items());
        self.conn.state = ConnState {
            last_response_id: Some(resp_id),
            last_model: self.model,
            last_instructions: self.instructions,
            last_tools: self.tools,
            last_history: self.full_input,
        };
        pool.checkin(self.key, self.conn);
    }
}

/// Drives an opened WS turn to completion, returning either an SSE stream or one JSON completion.
pub(crate) async fn finish_turn(
    opened: OpenedTurn,
    idle: Duration,
    pool: Arc<WsPool>,
    turn_states: Arc<Mutex<TurnStateCache>>,
    reasoning: Arc<Mutex<ReasoningCache>>,
) -> Response {
    if opened.stream_mode {
        finish_stream(opened, idle, pool, turn_states, reasoning)
    } else {
        finish_collect(opened, idle, pool, turn_states, reasoning).await
    }
}

fn finish_stream(
    mut opened: OpenedTurn,
    idle: Duration,
    pool: Arc<WsPool>,
    turn_states: Arc<Mutex<TurnStateCache>>,
    reasoning: Arc<Mutex<ReasoningCache>>,
) -> Response {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<Bytes, std::io::Error>>();
    tokio::spawn(async move {
        for frame in sse_frames(&opened.initial_chunks, false) {
            if tx.send(Ok(frame)).is_err() {
                tracing::info!(
                    op = "chatgpt_api.ws",
                    "chatgpt-api: client left before ws stream"
                );
                return;
            }
        }
        if let Some(done) = opened.already_done.take() {
            if done.is_ok() {
                opened.checkin(&pool);
            }
            // silent-ok: client may have closed right after the final chunk
            let _ = tx.send(Ok(Bytes::from_static(DONE)));
            return;
        }
        loop {
            let next = match tokio::time::timeout(idle, opened.conn.stream.next()).await {
                Ok(item) => item,
                Err(_) => {
                    let err = format!("no data from upstream ws for {} s", idle.as_secs_f64());
                    tracing::warn!(op = "chatgpt_api.ws", error = %err, "chatgpt-api: ws stream idle timeout");
                    let line = json!({"error": {"message": format!("upstream: {err}"), "type": "upstream_error"}});
                    // silent-ok: best-effort error frame on idle timeout
                    let _ = tx.send(Ok(sse_data(&line)));
                    // silent-ok: best-effort DONE after error frame
                    let _ = tx.send(Ok(Bytes::from_static(DONE)));
                    return;
                }
            };
            let msg = match next {
                Some(Ok(m)) => m,
                Some(Err(err)) => {
                    tracing::warn!(op = "chatgpt_api.ws", error = %err, "chatgpt-api: ws stream broke");
                    let line = json!({"error": {"message": format!("upstream: {err}"), "type": "upstream_error"}});
                    // silent-ok: best-effort error frame on broken ws
                    let _ = tx.send(Ok(sse_data(&line)));
                    // silent-ok: best-effort DONE after error frame
                    let _ = tx.send(Ok(Bytes::from_static(DONE)));
                    return;
                }
                None => {
                    tracing::warn!(
                        op = "chatgpt_api.ws",
                        "chatgpt-api: ws closed before response.completed"
                    );
                    let line = json!({"error": {"message": "upstream: ws closed before response completed", "type": "upstream_error"}});
                    // silent-ok: best-effort error frame on premature close
                    let _ = tx.send(Ok(sse_data(&line)));
                    // silent-ok: best-effort DONE after error frame
                    let _ = tx.send(Ok(Bytes::from_static(DONE)));
                    return;
                }
            };
            match msg {
                WsMessage::Ping(payload) => {
                    if let Err(err) = opened.conn.stream.send(WsMessage::Pong(payload)).await {
                        tracing::warn!(op = "chatgpt_api.ws", error = %err, "chatgpt-api: ws pong failed");
                    }
                    continue;
                }
                WsMessage::Pong(_) => continue,
                WsMessage::Close(_) => {
                    tracing::warn!(
                        op = "chatgpt_api.ws",
                        "chatgpt-api: ws received close mid-stream"
                    );
                    let line = json!({"error": {"message": "upstream: ws closed mid-stream", "type": "upstream_error"}});
                    // silent-ok: best-effort error frame on mid-stream close
                    let _ = tx.send(Ok(sse_data(&line)));
                    // silent-ok: best-effort DONE after error frame
                    let _ = tx.send(Ok(Bytes::from_static(DONE)));
                    return;
                }
                other => {
                    // silent-ok: non-text ws frame ignored during streaming
                    let Ok(text) = other.into_text() else {
                        continue;
                    };
                    let ev: Value = match serde_json::from_str(&text) {
                        Ok(v) => v,
                        Err(err) => {
                            tracing::warn!(op = "chatgpt_api.ws", error = %err, "chatgpt-api: non-json ws frame");
                            continue;
                        }
                    };
                    if let Some(ts) = extract_metadata_turn_state(&ev) {
                        save_turn_state(
                            &turn_states,
                            &opened.key.0,
                            opened.turn_id.as_deref(),
                            &opened.key.1,
                            ts,
                        );
                    }
                    let kind = ev.get("type").and_then(Value::as_str).unwrap_or("");
                    let chunks = opened.translator.event("", &ev);
                    let captured = opened.translator.take_captured_reasoning();
                    if !captured.is_empty() {
                        save_captured_reasoning(
                            &reasoning,
                            Some(&opened.key.0),
                            &opened.key.1,
                            captured,
                        );
                    }
                    for frame in sse_frames(&chunks, true) {
                        if tx.send(Ok(frame)).is_err() {
                            tracing::info!(
                                op = "chatgpt_api.ws",
                                "chatgpt-api: client left mid-ws-stream"
                            );
                            return;
                        }
                    }
                    match kind {
                        "response.completed" => {
                            opened.checkin(&pool);
                            // silent-ok: client may close after final usage chunk
                            let _ = tx.send(Ok(Bytes::from_static(DONE)));
                            return;
                        }
                        "response.incomplete" | "response.failed" | "error" => {
                            // silent-ok: client may close after terminal chunk
                            let _ = tx.send(Ok(Bytes::from_static(DONE)));
                            return;
                        }
                        _ => {}
                    }
                }
            }
        }
    });
    let body = Body::from_stream(futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    }));
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(body)
        .unwrap_or_else(|err| {
            tracing::error!(op = "chatgpt_api.ws", error = %err, "chatgpt-api: ws stream body not built");
            error_body(StatusCode::BAD_GATEWAY, "stream body", "api_error")
        })
}

async fn finish_collect(
    mut opened: OpenedTurn,
    idle: Duration,
    pool: Arc<WsPool>,
    turn_states: Arc<Mutex<TurnStateCache>>,
    reasoning: Arc<Mutex<ReasoningCache>>,
) -> Response {
    if let Some(done) = opened.already_done.take() {
        return match done {
            Ok(resp) => {
                let body = opened.translator.completion(&resp);
                save_captured_reasoning(
                    &reasoning,
                    Some(&opened.key.0),
                    &opened.key.1,
                    opened.translator.take_captured_reasoning(),
                );
                opened.checkin(&pool);
                axum::Json(body).into_response()
            }
            Err(err_text) => {
                tracing::warn!(op = "chatgpt_api.ws", error = %err_text, "chatgpt-api: ws failed one-shot");
                error_body(StatusCode::BAD_GATEWAY, err_text, "api_error")
            }
        };
    }
    loop {
        let next = match tokio::time::timeout(idle, opened.conn.stream.next()).await {
            Ok(item) => item,
            Err(_) => {
                let err = format!("no data from upstream ws for {} s", idle.as_secs_f64());
                tracing::warn!(op = "chatgpt_api.ws", error = %err, "chatgpt-api: ws one-shot idle timeout");
                return error_body(
                    StatusCode::BAD_GATEWAY,
                    format!("upstream: {err}"),
                    "upstream_error",
                );
            }
        };
        let msg = match next {
            Some(Ok(m)) => m,
            Some(Err(err)) => {
                tracing::warn!(op = "chatgpt_api.ws", error = %err, "chatgpt-api: ws one-shot broke");
                return error_body(
                    StatusCode::BAD_GATEWAY,
                    format!("upstream: {err}"),
                    "upstream_error",
                );
            }
            None => {
                tracing::warn!(
                    op = "chatgpt_api.ws",
                    "chatgpt-api: ws one-shot ended without a response"
                );
                return error_body(
                    StatusCode::BAD_GATEWAY,
                    "upstream: the stream ended without a response",
                    "upstream_error",
                );
            }
        };
        match msg {
            WsMessage::Ping(payload) => {
                if let Err(err) = opened.conn.stream.send(WsMessage::Pong(payload)).await {
                    tracing::warn!(op = "chatgpt_api.ws", error = %err, "chatgpt-api: ws pong failed");
                }
            }
            WsMessage::Pong(_) => {}
            WsMessage::Close(_) => {
                tracing::warn!(
                    op = "chatgpt_api.ws",
                    "chatgpt-api: ws one-shot closed without response"
                );
                return error_body(
                    StatusCode::BAD_GATEWAY,
                    "upstream: the stream ended without a response",
                    "upstream_error",
                );
            }
            other => {
                // silent-ok: non-text ws frame ignored during one-shot collect
                let Ok(text) = other.into_text() else {
                    continue;
                };
                let ev: Value = match serde_json::from_str(&text) {
                    Ok(v) => v,
                    Err(err) => {
                        tracing::warn!(op = "chatgpt_api.ws", error = %err, "chatgpt-api: non-json ws frame");
                        continue;
                    }
                };
                if let Some(ts) = extract_metadata_turn_state(&ev) {
                    save_turn_state(
                        &turn_states,
                        &opened.key.0,
                        opened.turn_id.as_deref(),
                        &opened.key.1,
                        ts,
                    );
                }
                let kind = ev.get("type").and_then(Value::as_str).unwrap_or("");
                if kind == "response.output_item.done" {
                    drop(opened.translator.event("", &ev));
                }
                match stream::finished("", &ev) {
                    Some(Ok(done)) => {
                        let body = opened.translator.completion(&done);
                        save_captured_reasoning(
                            &reasoning,
                            Some(&opened.key.0),
                            &opened.key.1,
                            opened.translator.take_captured_reasoning(),
                        );
                        if kind == "response.completed" {
                            opened.checkin(&pool);
                        }
                        return axum::Json(body).into_response();
                    }
                    Some(Err(err_text)) => {
                        tracing::warn!(op = "chatgpt_api.ws", error = %err_text, "chatgpt-api: ws failed one-shot");
                        return error_body(StatusCode::BAD_GATEWAY, err_text, "api_error");
                    }
                    None => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ws_url_rewrites_http_and_https_to_ws_and_wss() {
        assert_eq!(
            ws_url("https://chatgpt.com/backend-api").as_deref(),
            Some("wss://chatgpt.com/backend-api/codex/responses")
        );
        assert_eq!(
            ws_url("http://127.0.0.1:8766/backend-api/").as_deref(),
            Some("ws://127.0.0.1:8766/backend-api/codex/responses")
        );
        assert_eq!(ws_url("ftp://example.com"), None);
    }

    #[test]
    fn build_frame_uses_previous_response_id_only_on_strict_append_only_prefix() {
        let u1 = json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "hi"}]});
        let fc =
            json!({"type": "function_call", "call_id": "c1", "name": "read", "arguments": "{}"});
        let fco = json!({"type": "function_call_output", "call_id": "c1", "output": "ok"});
        let mut payload = Map::new();
        payload.insert("model".into(), json!("gpt-6.2-sol"));
        payload.insert("instructions".into(), json!("SYS"));
        payload.insert(
            "tools".into(),
            json!([{"type": "function", "name": "read"}]),
        );
        payload.insert("input".into(), json!([u1.clone(), fc.clone(), fco.clone()]));
        payload.insert("store".into(), json!(false));

        // Cold socket: full frame.
        let (cold, inc) = build_frame(&payload, None);
        assert!(!inc);
        assert_eq!(cold["type"], "response.create");
        assert!(cold.get("previous_response_id").is_none());
        assert_eq!(cold["input"].as_array().unwrap().len(), 3);

        // Matching prefix: delta only + previous_response_id.
        let prev = ConnState {
            last_response_id: Some("resp_1".into()),
            last_model: "gpt-6.2-sol".into(),
            last_instructions: "SYS".into(),
            last_tools: json!([{"type": "function", "name": "read"}]),
            last_history: vec![u1.clone(), fc.clone()],
        };
        let (delta, inc) = build_frame(&payload, Some(&prev));
        assert!(inc);
        assert_eq!(delta["previous_response_id"], "resp_1");
        assert_eq!(delta["input"], json!([fco]));

        // Compacted/mutated history: full frame again.
        let mut mutated = payload.clone();
        mutated.insert(
            "input".into(),
            json!([{"type": "message", "role": "user", "content": [{"type": "input_text", "text": "summary"}]}, fco]),
        );
        let (full, inc) = build_frame(&mutated, Some(&prev));
        assert!(!inc);
        assert!(full.get("previous_response_id").is_none());

        // Changed instructions: full frame again.
        let mut new_sys = payload;
        new_sys.insert("instructions".into(), json!("SYS2"));
        let (full, inc) = build_frame(&new_sys, Some(&prev));
        assert!(!inc);
        assert!(full.get("previous_response_id").is_none());
    }

    #[test]
    fn metadata_and_rate_limit_extractors_read_ws_events() {
        assert_eq!(
            extract_metadata_turn_state(&json!({
                "type": "codex.response.metadata",
                "headers": {"X-Codex-Turn-State": "opaque-123"}
            }))
            .as_deref(),
            Some("opaque-123")
        );
        assert_eq!(
            extract_rate_limit_pct(&json!({
                "type": "codex.rate_limits",
                "rate_limits": {"primary": {"used_percent": 14}}
            }))
            .as_deref(),
            Some("14")
        );
    }
}
