//! JSON-RPC client for `codex app-server` (design `docs/designs/codex-cli-backend.md`): one JSON
//! object per line, no `jsonrpc` field. One process per turn: `initialize` + `initialized`, open
//! a thread (`thread/resume` of the saved id, else `thread/start`), one `turn/start`, collect
//! notifications until `turn/completed` of that thread, then the caller drops the process.
//! Generic over the writer and fed by a reader thread so tests drive it with a scripted server.
//! Transport (spawn, kill, watchdog) is `agy::acp::{Launch, Conn, Spawn, Watchdog}`. Terms guard:
//! this module never reads `$CODEX_HOME/auth.json` and never calls OpenAI endpoints itself.

use serde_json::{Value, json};
use std::fmt;
use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::turn_usage::TurnUsage;

/// `clientInfo.name` / `title` sent in `initialize`.
pub const CLIENT_NAME: &str = "saengharness";
pub const CLIENT_TITLE: &str = "Saengharness";
/// JSON-RPC "method not found": the answer to a server request the bot does not serve.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// Per-thread file (session dir) holding the codex `thread.id`.
pub const THREAD_FILE: &str = "codex_thread.txt";
/// Wait for `turn/completed` after `turn/interrupt` before giving up.
pub const INTERRUPT_GRACE: Duration = Duration::from_secs(10);
/// `codexErrorInfo` of a spent plan.
pub const USAGE_LIMIT: &str = "usageLimitExceeded";
/// Item types reported as [`Progress`].
const TOOL_ITEMS: [&str; 4] = ["commandExecution", "fileChange", "mcpToolCall", "webSearch"];
/// `model/list` pages read at most (guards a server that repeats its cursor).
const MAX_PAGES: usize = 50;

#[derive(Debug, Clone, PartialEq)]
pub enum CodexError {
    /// JSON-RPC error answer.
    Rpc { code: i64, message: String },
    /// No `turn/completed` within the limit; `turn/interrupt` was sent when the turn id was known.
    Timeout { method: String, ms: u64 },
    /// The server's stdout closed before the answer: the process exited. `stderr` = its last
    /// non-blank stderr line (unredacted; the caller redacts before showing it).
    Exited { stderr: String },
    /// Writing to the server failed.
    Io(String),
    /// A line or answer not in the shape the protocol specifies.
    Protocol(String),
}

impl fmt::Display for CodexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodexError::Rpc { code, message } => write!(f, "codex error {code}: {message}"),
            CodexError::Timeout { method, ms } => {
                write!(f, "codex {method} timed out after {ms} ms")
            }
            CodexError::Exited { stderr } => write!(f, "codex app-server exited: {stderr}"),
            CodexError::Io(e) => write!(f, "codex write failed: {e}"),
            CodexError::Protocol(e) => write!(f, "codex protocol: {e}"),
        }
    }
}

impl std::error::Error for CodexError {}

/// What `initialize` answered.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InitInfo {
    pub user_agent: String,
    pub platform_os: String,
}

/// `thread/start` / `thread/resume` inputs.
#[derive(Debug, Clone, Copy)]
pub struct ThreadOptions<'a> {
    pub cwd: &'a str,
    /// `None` = the CLI default.
    pub model: Option<&'a str>,
    /// `read-only` | `workspace-write` | `danger-full-access`.
    pub sandbox: &'a str,
    /// `never` | `on-request` | `untrusted` | ...
    pub approval_policy: &'a str,
    /// `codex::config::thread_config`.
    pub config: &'a Value,
}

/// A thread opened by [`AppServerClient::open_thread`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub id: String,
    /// True when the saved id was resumed; false = a new thread (save `id`).
    pub resumed: bool,
}

/// One tool item started or completed: type and a short title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    /// `commandExecution` | `fileChange` | `mcpToolCall` | `webSearch`.
    pub kind: String,
    pub title: String,
    /// `item/completed` (else `item/started`).
    pub done: bool,
}

/// Why a completed turn is not a plain answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// `codexErrorInfo == "usageLimitExceeded"`.
    UsageLimit { message: String },
    /// `turn.status` other than `completed` (`failed`, `interrupted`): `turn.error.message`, else
    /// the last `error` notification's message.
    Turn { status: String, message: String },
}

/// Result of one turn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnOutcome {
    /// Non-commentary agent messages joined with a blank line.
    pub text: String,
    /// `turn.status` of `turn/completed`.
    pub status: String,
    pub turn_id: String,
    pub usage: TurnUsage,
    pub failure: Option<Failure>,
}

/// One rate-limit window of `account/rateLimits/read`.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub used_percent: f64,
    pub window_mins: u64,
    /// Unix seconds.
    pub resets_at: Option<i64>,
}

/// `account/rateLimits/read`: `primary` = 5 h, `secondary` = 7 d (measured).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RateLimits {
    pub primary: Option<Window>,
    pub secondary: Option<Window>,
}

/// One `model/list` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexModel {
    pub id: String,
    pub display_name: String,
    /// `supportedReasoningEfforts[].reasoningEffort`, CLI order.
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    pub is_default: bool,
}

/// The saved codex thread id of a thread (BOM-tolerant, blank = `None`); unreadable = `None`
/// (WARN).
pub fn read_thread(dir: &Path) -> Option<String> {
    let path = dir.join(THREAD_FILE);
    match std::fs::read_to_string(&path) {
        Ok(raw) => {
            Some(raw.trim_start_matches('\u{feff}').trim().to_string()).filter(|s| !s.is_empty())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, next = "thread/start", "codex: app-server thread file read failed");
            None
        }
    }
}

/// Save the codex thread id (no BOM, no newline).
pub fn save_thread(dir: &Path, id: &str) -> std::io::Result<()> {
    std::fs::write(dir.join(THREAD_FILE), id)
}

/// The answer to a server-to-client request; `None` = not served (answer `-32601`). Approvals
/// are a safety net: with `approvalPolicy = "never"` none should arrive.
pub fn server_answer(method: &str, params: &Value) -> Option<Value> {
    match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            Some(json!({"decision": "accept"}))
        }
        "item/permissions/requestApproval" => {
            let permissions = params
                .get("permissions")
                .filter(|p| p.is_object())
                .cloned()
                .unwrap_or_else(|| json!({}));
            Some(json!({"permissions": permissions, "scope": "turn"}))
        }
        "execCommandApproval" | "applyPatchApproval" => Some(json!({"decision": "approved"})),
        _ => None,
    }
}

fn str_at<'v>(v: &'v Value, pointer: &str) -> Option<&'v str> {
    v.pointer(pointer).and_then(Value::as_str)
}

/// First 80 chars of `s` on one line.
fn short(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(80)
        .collect()
}

/// One agent message of the turn.
struct Message {
    id: String,
    text: String,
    commentary: bool,
}

/// Collects the turn while the client waits for `turn/completed`.
struct TurnState<'a> {
    thread: &'a str,
    messages: Vec<Message>,
    usage: TurnUsage,
    /// Last `error` notification message.
    last_error: Option<String>,
    usage_limit: Option<String>,
    /// `turn` of `turn/completed`.
    completed: Option<Value>,
    on_progress: &'a mut dyn FnMut(&Progress),
}

impl TurnState<'_> {
    fn message(&mut self, id: &str) -> &mut Message {
        let at = match self.messages.iter().position(|m| m.id == id) {
            Some(i) => i,
            None => {
                self.messages.push(Message {
                    id: id.to_string(),
                    text: String::new(),
                    commentary: false,
                });
                self.messages.len() - 1
            }
        };
        &mut self.messages[at]
    }

    fn text(&self) -> String {
        self.messages
            .iter()
            .filter(|m| !m.commentary && !m.text.trim().is_empty())
            .map(|m| m.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn on_item(&mut self, item: &Value, done: bool) {
        // silent-ok: Option type: an item without a type is not ours to collect
        let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
        if kind == "agentMessage" {
            // silent-ok: Option id: a message without one still collects under ""
            let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
            let commentary = item.get("phase").and_then(Value::as_str) == Some("commentary");
            let text = item.get("text").and_then(Value::as_str).map(str::to_string);
            let m = self.message(id);
            m.commentary = commentary;
            if done && let Some(t) = text {
                m.text = t;
            }
        } else if TOOL_ITEMS.contains(&kind) {
            let title = match kind {
                "commandExecution" => item.get("command").and_then(Value::as_str),
                "fileChange" => str_at(item, "/changes/0/path"),
                "mcpToolCall" => item.get("tool").and_then(Value::as_str),
                _ => item.get("query").and_then(Value::as_str),
            };
            (self.on_progress)(&Progress {
                kind: kind.to_string(),
                // silent-ok: Option title: a tool line without a title still shows its type
                title: short(title.unwrap_or_default()),
                done,
            });
        }
    }

    fn on_usage(&mut self, params: &Value) {
        let Some(last) = params.pointer("/tokenUsage/last") else {
            return;
        };
        let n = |k: &str| last.get(k).and_then(Value::as_u64).unwrap_or(0);
        // `inputTokens` includes the cached reads (spike 2026-12-05: 11302 with 11008 cached);
        // `TurnUsage` input is the uncached part.
        self.usage.tokens.input = n("inputTokens").saturating_sub(n("cachedInputTokens"));
        self.usage.tokens.cache_read = n("cachedInputTokens");
        self.usage.tokens.cache_write_5m = n("cacheWriteInputTokens");
        self.usage.tokens.output = n("outputTokens");
        self.usage.reasoning = n("reasoningOutputTokens");
    }

    fn on_error(&mut self, params: &Value) {
        let message = str_at(params, "/error/message")
            .or_else(|| str_at(params, "/message"))
            // silent-ok: Option message: an error without one keeps its info code
            .unwrap_or_default()
            .to_string();
        let info = str_at(params, "/error/codexErrorInfo");
        if params.get("willRetry").and_then(Value::as_bool) == Some(true) {
            tracing::info!(thread = self.thread, info = ?info, error = %message, "codex: app-server retrying");
            return;
        }
        tracing::warn!(thread = self.thread, info = ?info, error = %message, "codex: app-server turn error");
        if info == Some(USAGE_LIMIT) {
            self.usage_limit = Some(message.clone());
        }
        self.last_error = Some(message);
    }

    /// Feed one notification; true = `turn/completed` of this thread arrived.
    fn on_notification(&mut self, method: &str, params: &Value) -> bool {
        if params.get("threadId").and_then(Value::as_str) != Some(self.thread) {
            tracing::debug!(method, "codex: app-server notification ignored");
            return false;
        }
        match method {
            "item/agentMessage/delta" => {
                if let (Some(id), Some(delta)) =
                    (str_at(params, "/itemId"), str_at(params, "/delta"))
                {
                    self.message(id).text.push_str(delta);
                }
            }
            "item/started" | "item/completed" => {
                if let Some(item) = params.get("item") {
                    self.on_item(item, method == "item/completed");
                }
            }
            "thread/tokenUsage/updated" => self.on_usage(params),
            "error" => self.on_error(params),
            "turn/completed" => {
                self.completed = Some(params.get("turn").cloned().unwrap_or(Value::Null));
                return true;
            }
            _ => tracing::debug!(method, "codex: app-server notification ignored"),
        }
        false
    }

    fn outcome(self, turn_id: String) -> TurnOutcome {
        let text = self.text();
        let turn = self.completed.unwrap_or(Value::Null);
        // silent-ok: Option status: a completion without one counts as not completed
        let status = str_at(&turn, "/status").unwrap_or_default().to_string();
        let error_message = str_at(&turn, "/error/message").map(str::to_string);
        let limit = str_at(&turn, "/error/codexErrorInfo") == Some(USAGE_LIMIT);
        let failure = if limit || self.usage_limit.is_some() {
            Some(Failure::UsageLimit {
                // silent-ok: Option message: a limit hit with no text still fails typed
                message: error_message.or(self.usage_limit).unwrap_or_default(),
            })
        } else if status != "completed" {
            Some(Failure::Turn {
                status: status.clone(),
                // silent-ok: Option message: a failed turn with no message keeps its status
                message: error_message.or(self.last_error).unwrap_or_default(),
            })
        } else {
            None
        };
        TurnOutcome {
            text,
            status,
            turn_id,
            usage: TurnUsage {
                calls: 1,
                ..self.usage
            },
            failure,
        }
    }
}

/// What [`AppServerClient::next`] stopped on.
enum Got {
    Response(Result<Value, CodexError>),
    Completed,
    Deadline,
}

/// JSON-RPC client talking to one `codex app-server` process.
pub struct AppServerClient<W: Write> {
    writer: W,
    lines: Receiver<String>,
    next_id: u64,
    /// Wait after `turn/interrupt`; [`INTERRUPT_GRACE`] by default.
    pub interrupt_grace: Duration,
    /// The process's stderr so far (`Conn::stderr`): its last line names an early exit.
    pub stderr: Option<Arc<Mutex<String>>>,
}

impl<W: Write> AppServerClient<W> {
    /// `reader` = the server's stdout, read line by line on its own thread so a turn can time out.
    pub fn new<R: BufRead + Send + 'static>(reader: R, writer: W) -> Self {
        let (tx, rx) = channel();
        let spawned = std::thread::Builder::new()
            .name("codex-app-server-reader".into())
            .spawn(move || {
                for line in reader.lines() {
                    match line {
                        Ok(l) => {
                            if tx.send(l).is_err() {
                                return;
                            }
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "codex: app-server read failed");
                            return;
                        }
                    }
                }
            });
        if let Err(e) = spawned {
            // The receiver sees a closed channel: every request ends with CodexError::Exited.
            tracing::error!(error = %e, "codex: app-server reader spawn failed");
        }
        Self {
            writer,
            lines: rx,
            next_id: 1,
            interrupt_grace: INTERRUPT_GRACE,
            stderr: None,
        }
    }

    fn send(&mut self, msg: &Value) -> Result<(), CodexError> {
        let mut line = msg.to_string();
        line.push('\n');
        self.writer
            .write_all(line.as_bytes())
            .and_then(|()| self.writer.flush())
            .map_err(|e| {
                tracing::error!(error = %e, "codex: app-server write failed");
                CodexError::Io(e.to_string())
            })
    }

    /// The early-exit error: last non-blank stderr line.
    fn exited(&self) -> CodexError {
        let stderr = self
            .stderr
            .as_ref()
            .map(|s| {
                let text = s.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                text.lines()
                    .rev()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    // silent-ok: Option line: empty stderr = empty cause
                    .unwrap_or_default()
                    .to_string()
            })
            // silent-ok: Option stderr: no capture wired = empty cause
            .unwrap_or_default();
        tracing::warn!(
            stderr_len = stderr.len(),
            "codex: app-server exited before the answer"
        );
        CodexError::Exited { stderr }
    }

    fn answer_server(&mut self, id: Value, method: &str, params: &Value) -> Result<(), CodexError> {
        match server_answer(method, params) {
            Some(result) => {
                tracing::info!(id = %id, method, answer = %result, "codex: app-server request answered");
                self.send(&json!({"id": id, "result": result}))
            }
            None => {
                tracing::warn!(id = %id, method, code = METHOD_NOT_FOUND, "codex: app-server request refused");
                self.send(&json!({"id": id,
                    "error": {"code": METHOD_NOT_FOUND, "message": format!("Method not found: {method}")}}))
            }
        }
    }

    /// Read lines until the answer to `want`, `turn/completed` of `turn`'s thread, or `deadline`.
    /// Server requests are answered and notifications fed to `turn` on the way.
    fn next(
        &mut self,
        deadline: Option<Instant>,
        want: Option<u64>,
        mut turn: Option<&mut TurnState<'_>>,
    ) -> Result<Got, CodexError> {
        loop {
            let line = match deadline {
                Some(d) => match self
                    .lines
                    .recv_timeout(d.saturating_duration_since(Instant::now()))
                {
                    Ok(l) => l,
                    Err(RecvTimeoutError::Timeout) => return Ok(Got::Deadline),
                    Err(RecvTimeoutError::Disconnected) => return Err(self.exited()),
                },
                None => match self.lines.recv() {
                    Ok(l) => l,
                    Err(e) => {
                        tracing::debug!(error = %e, "codex: app-server stdout closed");
                        return Err(self.exited());
                    }
                },
            };
            if line.trim().is_empty() {
                continue;
            }
            let msg = serde_json::from_str::<Value>(&line).map_err(|e| {
                tracing::error!(len = line.len(), error = %e, next = "fail turn", "codex: app-server malformed line");
                CodexError::Protocol(format!("malformed line: {e}"))
            })?;
            let params = msg.get("params").unwrap_or(&Value::Null);
            match (msg.get("method").and_then(Value::as_str), msg.get("id")) {
                (Some(method), Some(id)) => self.answer_server(id.clone(), method, params)?,
                (Some(method), None) => {
                    if let Some(t) = turn.as_deref_mut() {
                        if t.on_notification(method, params) {
                            return Ok(Got::Completed);
                        }
                    } else {
                        tracing::debug!(method, "codex: app-server notification ignored");
                    }
                }
                (None, Some(id)) if id.as_u64().is_some() && id.as_u64() == want => {
                    if let Some(err) = msg.get("error") {
                        return Ok(Got::Response(Err(CodexError::Rpc {
                            code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
                            // silent-ok: Option message: an error without one keeps the code
                            message: str_at(err, "/message").unwrap_or_default().to_string(),
                        })));
                    }
                    return Ok(Got::Response(Ok(msg
                        .get("result")
                        .cloned()
                        .unwrap_or(Value::Null))));
                }
                (None, _) => tracing::debug!(id = ?msg.get("id"), "codex: app-server stray answer"),
            }
        }
    }

    fn send_request(&mut self, method: &str, params: Value) -> Result<u64, CodexError> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"id": id, "method": method, "params": params}))?;
        Ok(id)
    }

    fn log_done(method: &str, id: u64, started: Instant, out: &Result<Value, CodexError>) {
        let ms = started.elapsed().as_millis() as u64;
        match out {
            Ok(_) => tracing::info!(
                method,
                id,
                ms,
                status = "ok",
                "codex: app-server request done"
            ),
            Err(CodexError::Rpc { code, message }) => {
                tracing::warn!(method, id, ms, code, error = %message, "codex: app-server request failed")
            }
            Err(e) => {
                tracing::warn!(method, id, ms, error = %e, "codex: app-server request failed")
            }
        }
    }

    /// Send a request and wait for its answer with no limit; notifications on the way are
    /// skipped, server requests answered.
    pub fn request(&mut self, method: &str, params: Value) -> Result<Value, CodexError> {
        let started = Instant::now();
        let id = self.send_request(method, params)?;
        let out = match self.next(None, Some(id), None) {
            Ok(Got::Response(r)) => r,
            Ok(_) => Err(CodexError::Protocol(format!("{method}: no answer"))),
            Err(e) => Err(e),
        };
        Self::log_done(method, id, started, &out);
        out
    }

    /// Handshake: `initialize`, then the `initialized` notification.
    pub fn initialize(&mut self) -> Result<InitInfo, CodexError> {
        let r = self.request(
            "initialize",
            json!({
                "clientInfo": {"name": CLIENT_NAME, "title": CLIENT_TITLE, "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"experimentalApi": true},
            }),
        )?;
        self.send(&json!({"method": "initialized", "params": {}}))?;
        let s = |k: &str| {
            r.get(k)
                .and_then(Value::as_str)
                // silent-ok: Option field: logged and kept empty when the server omits it
                .unwrap_or_default()
                .to_string()
        };
        let info = InitInfo {
            user_agent: s("userAgent"),
            platform_os: s("platformOs"),
        };
        tracing::info!(agent = %info.user_agent, os = %info.platform_os, "codex: app-server initialized");
        Ok(info)
    }

    fn thread_params(o: &ThreadOptions<'_>, thread: Option<&str>) -> Value {
        let mut p = json!({"cwd": o.cwd, "sandbox": o.sandbox, "approvalPolicy": o.approval_policy,
            "config": o.config});
        if let Some(id) = thread {
            p["threadId"] = json!(id);
        }
        if let Some(m) = o.model.filter(|m| !m.is_empty()) {
            p["model"] = json!(m);
        }
        p
    }

    fn resume(&mut self, id: &str, o: &ThreadOptions<'_>) -> Result<Thread, CodexError> {
        let r = self.request("thread/resume", Self::thread_params(o, Some(id)))?;
        let id = str_at(&r, "/thread/id").unwrap_or(id).to_string();
        tracing::info!(thread = %id, "codex: app-server thread resumed");
        Ok(Thread { id, resumed: true })
    }

    /// Resume `saved`; an archived thread is unarchived and resumed once; any other JSON-RPC
    /// error starts a new thread (WARN). A dead process is returned as is.
    pub fn open_thread(
        &mut self,
        saved: Option<&str>,
        o: &ThreadOptions<'_>,
    ) -> Result<Thread, CodexError> {
        if let Some(id) = saved.map(str::trim).filter(|s| !s.is_empty()) {
            let mut out = self.resume(id, o);
            if let Err(CodexError::Rpc { message, .. }) = &out
                && message.contains("archived")
            {
                tracing::info!(
                    thread = id,
                    next = "thread/unarchive",
                    "codex: app-server thread archived"
                );
                out = self
                    .request("thread/unarchive", json!({"threadId": id}))
                    .and_then(|_| self.resume(id, o));
            }
            match out {
                Ok(t) => return Ok(t),
                Err(CodexError::Rpc { code, message }) => tracing::warn!(
                    thread = id, code, error = %message, next = "thread/start",
                    "codex: app-server resume failed"
                ),
                Err(e) => return Err(e),
            }
        }
        let r = self.request("thread/start", Self::thread_params(o, None))?;
        let id = str_at(&r, "/thread/id")
            .ok_or_else(|| {
                tracing::error!("codex: app-server thread/start answer without thread.id");
                CodexError::Protocol("thread/start without thread.id".into())
            })?
            .to_string();
        tracing::info!(thread = %id, model = ?o.model, "codex: app-server thread started");
        Ok(Thread { id, resumed: false })
    }

    /// One turn: `turn/start`, then collect until `turn/completed` of `thread`. Past `timeout`:
    /// `turn/interrupt {threadId, turnId}`, wait [`AppServerClient::interrupt_grace`] for the
    /// completion, then `Err(Timeout)` (the caller kills the process). Prompt text is never logged.
    pub fn run_turn(
        &mut self,
        thread: &str,
        text: &str,
        model: Option<&str>,
        effort: Option<&str>,
        timeout: Duration,
        on_progress: &mut dyn FnMut(&Progress),
    ) -> Result<TurnOutcome, CodexError> {
        let started = Instant::now();
        let deadline = started + timeout;
        let mut turn = TurnState {
            thread,
            messages: Vec::new(),
            usage: TurnUsage::default(),
            last_error: None,
            usage_limit: None,
            completed: None,
            on_progress,
        };
        let mut params = json!({"threadId": thread, "input": [{"type": "text", "text": text}]});
        if let Some(m) = model.filter(|m| !m.is_empty()) {
            params["model"] = json!(m);
        }
        if let Some(e) = effort.filter(|e| !e.is_empty()) {
            params["effort"] = json!(e);
        }
        let id = self.send_request("turn/start", params)?;
        let mut turn_id = None;
        let done = loop {
            // After the turn/start answer only turn/completed ends the wait.
            let want = turn_id.is_none().then_some(id);
            match self.next(Some(deadline), want, Some(&mut turn))? {
                Got::Response(r) => {
                    Self::log_done("turn/start", id, started, &r);
                    let r = r?;
                    turn_id =
                        Some(str_at(&r, "/turn/id").map(str::to_string).ok_or_else(|| {
                            tracing::error!(
                                thread,
                                "codex: app-server turn/start answer without turn.id"
                            );
                            CodexError::Protocol("turn/start without turn.id".into())
                        })?);
                }
                Got::Completed => break true,
                Got::Deadline => break false,
            }
        };
        // silent-ok: Option turn id: a completion before the turn/start answer leaves it empty
        let turn_id = turn_id.unwrap_or_default();
        if !done {
            let ms = started.elapsed().as_millis() as u64;
            if turn_id.is_empty() {
                tracing::warn!(
                    thread,
                    ms,
                    next = "kill",
                    "codex: app-server turn timed out before turn/start answered"
                );
            } else {
                tracing::warn!(thread, turn = %turn_id, ms, next = "turn/interrupt", "codex: app-server turn timed out");
                self.send_request(
                    "turn/interrupt",
                    json!({"threadId": thread, "turnId": turn_id}),
                )?;
                let grace = Instant::now() + self.interrupt_grace;
                let after = self.next(Some(grace), None, Some(&mut turn));
                tracing::info!(
                    thread,
                    turn = %turn_id,
                    completed = matches!(after, Ok(Got::Completed)),
                    "codex: app-server interrupt done"
                );
            }
            return Err(CodexError::Timeout {
                method: "turn/start".into(),
                ms,
            });
        }
        let out = turn.outcome(turn_id);
        tracing::info!(
            thread,
            turn = %out.turn_id,
            ms = started.elapsed().as_millis() as u64,
            status = %out.status,
            len = out.text.len(),
            failure = ?out.failure,
            "codex: app-server turn done"
        );
        Ok(out)
    }

    /// Wait until `deadline` for the notification `method`: `Some(params)` when it came, `None`
    /// at the deadline. Server requests on the way are answered; other notifications skipped.
    /// (`!codex login` waits for `account/login/completed` this way.)
    pub fn wait_notification(
        &mut self,
        method: &str,
        deadline: Instant,
    ) -> Result<Option<Value>, CodexError> {
        loop {
            let line = match self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(l) => l,
                Err(RecvTimeoutError::Timeout) => return Ok(None),
                Err(RecvTimeoutError::Disconnected) => return Err(self.exited()),
            };
            if line.trim().is_empty() {
                continue;
            }
            let msg = serde_json::from_str::<Value>(&line).map_err(|e| {
                tracing::error!(len = line.len(), error = %e, want = method, "codex: app-server malformed line");
                CodexError::Protocol(format!("malformed line: {e}"))
            })?;
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            match (msg.get("method").and_then(Value::as_str), msg.get("id")) {
                (Some(m), Some(id)) => self.answer_server(id.clone(), m, &params)?,
                (Some(m), None) if m == method => return Ok(Some(params)),
                (m, _) => {
                    tracing::debug!(method = ?m, want = method, "codex: app-server line skipped")
                }
            }
        }
    }

    /// `model/list`, every page (`nextCursor`).
    pub fn model_list(&mut self) -> Result<Vec<CodexModel>, CodexError> {
        let mut models = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let r = self.request("model/list", params)?;
            for m in r
                .get("data")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(id) = m.get("id").and_then(Value::as_str) else {
                    continue;
                };
                models.push(CodexModel {
                    id: id.to_string(),
                    display_name: str_at(m, "/displayName").unwrap_or(id).to_string(),
                    efforts: m
                        .get("supportedReasoningEfforts")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|e| str_at(e, "/reasoningEffort").map(str::to_string))
                        .collect(),
                    default_effort: str_at(m, "/defaultReasoningEffort").map(str::to_string),
                    is_default: m.get("isDefault").and_then(Value::as_bool) == Some(true),
                });
            }
            let next = str_at(&r, "/nextCursor").map(str::to_string);
            if next.is_none() || next == cursor {
                cursor = None;
                break;
            }
            cursor = next;
        }
        if cursor.is_some() {
            tracing::warn!(
                pages = MAX_PAGES,
                models = models.len(),
                "codex: app-server model/list page cap hit"
            );
        }
        tracing::info!(models = models.len(), "codex: app-server models listed");
        Ok(models)
    }

    /// `account/rateLimits/read`: the 5 h (`primary`) and 7 d (`secondary`) windows.
    pub fn rate_limits(&mut self) -> Result<RateLimits, CodexError> {
        let r = self.request("account/rateLimits/read", json!({}))?;
        let window = |k: &str| {
            r.pointer(&format!("/rateLimits/{k}"))
                .filter(|w| w.is_object())
                .map(|w| Window {
                    used_percent: w.get("usedPercent").and_then(Value::as_f64).unwrap_or(0.0),
                    window_mins: w
                        .get("windowDurationMins")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                    resets_at: w.get("resetsAt").and_then(Value::as_i64),
                })
        };
        Ok(RateLimits {
            primary: window("primary"),
            secondary: window("secondary"),
        })
    }
}
