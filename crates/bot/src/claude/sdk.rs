//! Agent SDK protocol client for the `claude` CLI: one long-lived process speaking stream-json
//! both ways (`SDK_ARGS`), prompts as `user` messages on stdin, `control_request` /
//! `control_response` in both directions.
//!
//! Wire facts confirmed by the spike against CLI 2.1.334 (`docs/spikes.md`, fixtures
//! `tests/fixtures/claude_sdk/`): the client's `initialize` is answered before any prompt (models,
//! commands, version); `system`/`init` (session id, tools, model) arrives after the first `user`
//! message; the CLI asks `can_use_tool` for tools its own rules do not already allow; an unknown
//! subtype is answered with `subtype: "error"`; `interrupt` ends the turn with an error `result`.
//! Behaviour follows nightly-labs/openbot's Claude client, re-implemented here; no CLI sign-in file
//! is read. Generic over the reader/writer so tests drive it with a scripted CLI.
//! Doc: `docs/claude.md#sdk-protocol-client-claudesdkrs`.

use serde_json::{Value, json};
use std::fmt;
use std::io::{BufRead, Write};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use super::permission::Policy;
use super::stream::{ClaudeResult, parse_claude_result};

/// argv after the exe for the SDK transport (flags confirmed on CLI 2.1.334).
pub const SDK_ARGS: [&str; 8] = [
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--permission-prompt-tool",
    "stdio",
];
/// Wait for the turn's `result` after `interrupt` before giving up.
pub const INTERRUPT_GRACE: Duration = Duration::from_secs(5);

/// Starts `claude` in SDK mode (`Launch::args` = [`SDK_ARGS`] + the turn's flags): piped stdio, a
/// kill-on-close job, the pid on the job map so `!kill` reaches it.
/// ponytail: reuses `agy::acp::real_spawn` with the claude path put in `agy_command`
/// (`acp::Launch` has no program field, so the spawn logs read `agy: acp ...`); upgrade: add a
/// `program` field to `acp::Launch`.
pub fn real_spawn() -> std::sync::Arc<crate::agy::acp::Spawn> {
    let spawn = crate::agy::acp::real_spawn();
    std::sync::Arc::new(move |launch, procs| {
        let mut launch = launch.clone();
        launch.inputs.agy_command = Some(
            launch
                .inputs
                .claude_command
                .clone()
                .unwrap_or_else(|| "claude".into()),
        );
        spawn(&launch, procs)
    })
}

#[derive(Debug, Clone, PartialEq)]
pub enum SdkError {
    /// The CLI answered our control request with `subtype: "error"`.
    Control { subtype: String, message: String },
    /// No answer within the limit; for a prompt an `interrupt` was sent and `answered` says
    /// whether the turn's `result` came within the grace.
    Timeout {
        what: String,
        ms: u64,
        answered: bool,
    },
    /// The CLI's stdout closed before the answer.
    Closed,
    /// Writing to the CLI failed.
    Io(String),
}

impl fmt::Display for SdkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SdkError::Control { subtype, message } => {
                write!(f, "claude sdk {subtype} refused: {message}")
            }
            SdkError::Timeout { what, ms, answered } => {
                write!(
                    f,
                    "claude sdk {what} timed out after {ms} ms (interrupt answered: {answered})"
                )
            }
            SdkError::Closed => write!(f, "claude sdk: CLI closed its output"),
            SdkError::Io(e) => write!(f, "claude sdk write failed: {e}"),
        }
    }
}

impl std::error::Error for SdkError {}

/// One entry of the `initialize` answer's `models`, CLI order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdkModel {
    /// Value for `--model` / `set_model` (`default`, `opus`, `claude-opus-4-8`, ...).
    pub value: String,
    pub resolved_model: Option<String>,
    pub display_name: String,
}

/// What the `initialize` answer advertised.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InitInfo {
    pub models: Vec<SdkModel>,
    /// `commands[].name` (slash commands).
    pub commands: Vec<String>,
    pub version: Option<String>,
    pub permission_mode: Option<String>,
}

/// The `system`/`init` event of a turn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SystemInit {
    pub session_id: String,
    pub model: String,
    pub tools: Vec<String>,
    pub permission_mode: String,
}

/// One finished turn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnOutcome {
    /// `stream::parse_claude_result` over [`TurnOutcome::stdout`]: reply, session id, usage, cost.
    pub result: ClaudeResult,
    /// `result.subtype` (`success`, `error_during_execution`, `error_max_turns`, ...).
    pub subtype: String,
    pub system: Option<SystemInit>,
    /// Every non-control line of the turn, newline-joined: input for the other `stream.rs`
    /// parsers (`compacted`, `turn_pushed`, `last_call_prefix_tokens`).
    pub stdout: String,
}

fn s(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        // silent-ok: Option field: a missing string field reads as empty
        .unwrap_or_default()
        .to_string()
}

fn strings(v: &Value, k: &str) -> Vec<String> {
    v.get(k)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(str::to_string))
        .collect()
}

fn init_info(r: &Value) -> InitInfo {
    let opt = |k: &str| r.get(k).and_then(Value::as_str).map(str::to_string);
    InitInfo {
        models: r
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| {
                let value = m.get("value")?.as_str()?.to_string();
                Some(SdkModel {
                    display_name: m
                        .get("displayName")
                        .and_then(Value::as_str)
                        .map_or_else(|| value.clone(), str::to_string),
                    resolved_model: m
                        .get("resolvedModel")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    value,
                })
            })
            .collect(),
        commands: r
            .get("commands")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|c| c.get("name").and_then(Value::as_str).map(str::to_string))
            .collect(),
        version: opt("claude_code_version"),
        permission_mode: opt("current_permission_mode"),
    }
}

fn ms_since(t: Instant) -> u64 {
    t.elapsed().as_millis() as u64
}

/// Client talking to one `claude` SDK-mode process.
pub struct SdkClient<W: Write> {
    writer: W,
    lines: Receiver<String>,
    next_id: u64,
    /// Answers the CLI's `can_use_tool`; allow all by default.
    pub policy: Policy,
    /// Wait after `interrupt`; [`INTERRUPT_GRACE`] by default.
    pub interrupt_grace: Duration,
    /// Set by [`SdkClient::initialize`].
    pub init: InitInfo,
}

impl<W: Write> SdkClient<W> {
    /// `reader` = the CLI's stdout, read line by line on its own thread so a turn can time out.
    pub fn new<R: BufRead + Send + 'static>(reader: R, writer: W, policy: Policy) -> Self {
        let (tx, rx) = channel();
        let spawned = std::thread::Builder::new()
            .name("claude-sdk-reader".into())
            .spawn(move || {
                for line in reader.lines() {
                    match line {
                        Ok(l) => {
                            if tx.send(l).is_err() {
                                return;
                            }
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "claude: sdk read failed");
                            return;
                        }
                    }
                }
            });
        if let Err(e) = spawned {
            // The receiver sees a closed channel: every wait ends with SdkError::Closed.
            tracing::error!(error = %e, "claude: sdk reader spawn failed");
        }
        Self {
            writer,
            lines: rx,
            next_id: 1,
            policy,
            interrupt_grace: INTERRUPT_GRACE,
            init: InitInfo::default(),
        }
    }

    fn send(&mut self, msg: &Value) -> Result<(), SdkError> {
        let mut line = msg.to_string();
        line.push('\n');
        self.writer
            .write_all(line.as_bytes())
            .and_then(|()| self.writer.flush())
            .map_err(|e| {
                tracing::error!(error = %e, kind = %s(msg, "type"), "claude: sdk write failed");
                SdkError::Io(e.to_string())
            })
    }

    fn send_request(&mut self, subtype: &str, body: Value) -> Result<String, SdkError> {
        let request_id = format!("req_{}", self.next_id);
        self.next_id += 1;
        let mut request = json!({"subtype": subtype});
        if let (Some(r), Value::Object(extra)) = (request.as_object_mut(), body) {
            r.extend(extra);
        }
        self.send(
            &json!({"type": "control_request", "request_id": request_id, "request": request}),
        )?;
        Ok(request_id)
    }

    /// Answer a control request the CLI sent: `can_use_tool` by the policy, anything else
    /// (`hook_callback`, `mcp_message`, unknown) with an error (no hooks or SDK MCP servers are
    /// registered).
    fn answer_cli(&mut self, msg: &Value) -> Result<(), SdkError> {
        let request_id = s(msg, "request_id");
        let req = msg.get("request").unwrap_or(&Value::Null);
        let subtype = s(req, "subtype");
        if subtype == "can_use_tool" {
            let tool = s(req, "tool_name");
            let input = req.get("input").cloned().unwrap_or_else(|| json!({}));
            let decision = self.policy.decide(&tool, &input);
            tracing::info!(
                subtype,
                request_id,
                tool,
                decision = decision.label(),
                "claude: sdk permission answered"
            );
            return self.send(&json!({"type": "control_response", "response": {
                "subtype": "success", "request_id": request_id,
                "response": decision.response(&input)}}));
        }
        tracing::warn!(
            subtype,
            request_id,
            next = "error response",
            "claude: sdk cli request refused"
        );
        self.send(&json!({"type": "control_response", "response": {
            "subtype": "error", "request_id": request_id,
            "error": format!("Unsupported control request subtype: {subtype}")}}))
    }

    /// Next message that is not a CLI control request (those are answered here).
    /// `Ok(None)` = `deadline` passed.
    fn recv(&mut self, deadline: Option<Instant>) -> Result<Option<Value>, SdkError> {
        loop {
            let line = match deadline {
                Some(d) => match self
                    .lines
                    .recv_timeout(d.saturating_duration_since(Instant::now()))
                {
                    Ok(l) => l,
                    Err(RecvTimeoutError::Timeout) => return Ok(None),
                    Err(RecvTimeoutError::Disconnected) => return Err(SdkError::Closed),
                },
                None => self.lines.recv().map_err(|_| SdkError::Closed)?,
            };
            let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                tracing::debug!(len = line.len(), "claude: sdk non-json line skipped");
                continue;
            };
            if msg.get("type").and_then(Value::as_str) == Some("control_request") {
                self.answer_cli(&msg)?;
                continue;
            }
            return Ok(Some(msg));
        }
    }

    /// Send a control request (`initialize`, `set_model`, `set_permission_mode`, ...) and wait
    /// for its answer; `body` fields are merged into `request`. Other messages read meanwhile
    /// are dropped (none are expected between turns).
    pub fn request(
        &mut self,
        subtype: &str,
        body: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, SdkError> {
        let started = Instant::now();
        let request_id = self.send_request(subtype, body)?;
        let deadline = timeout.map(|t| started + t);
        let out = loop {
            let Some(msg) = self.recv(deadline)? else {
                break Err(SdkError::Timeout {
                    what: subtype.to_string(),
                    ms: ms_since(started),
                    answered: false,
                });
            };
            let resp = msg.get("response").unwrap_or(&Value::Null);
            if s(&msg, "type") != "control_response" || s(resp, "request_id") != request_id {
                tracing::debug!(kind = %s(&msg, "type"), subtype, "claude: sdk message before answer dropped");
                continue;
            }
            break if s(resp, "subtype") == "error" {
                Err(SdkError::Control {
                    subtype: subtype.to_string(),
                    message: s(resp, "error"),
                })
            } else {
                Ok(resp.get("response").cloned().unwrap_or(Value::Null))
            };
        };
        let ms = ms_since(started);
        match &out {
            Ok(_) => tracing::info!(
                subtype,
                request_id,
                ms,
                outcome = "ok",
                "claude: sdk request done"
            ),
            Err(e) => {
                tracing::warn!(subtype, request_id, ms, error = %e, "claude: sdk request failed")
            }
        }
        out
    }

    /// Handshake; fills [`SdkClient::init`]. `extra` = more `initialize` fields (e.g.
    /// `appendSystemPrompt`), `json!({})` for none.
    pub fn initialize(
        &mut self,
        extra: Value,
        timeout: Option<Duration>,
    ) -> Result<&InitInfo, SdkError> {
        let mut body = json!({"hooks": null});
        if let (Some(b), Value::Object(e)) = (body.as_object_mut(), extra) {
            b.extend(e);
        }
        let r = self.request("initialize", body, timeout)?;
        self.init = init_info(&r);
        tracing::info!(
            models = self.init.models.len(),
            commands = self.init.commands.len(),
            // silent-ok: Option version: logged empty when the answer omits it
            version = self.init.version.as_deref().unwrap_or_default(),
            "claude: sdk initialized"
        );
        Ok(&self.init)
    }

    /// One prompt turn, until its `result`. `on_event` sees every non-control message (live
    /// progress). Past `timeout`: send `interrupt`, wait [`SdkClient::interrupt_grace`] for the
    /// `result`, then `Err(Timeout)` (the caller kills the process).
    pub fn prompt(
        &mut self,
        text: &str,
        timeout: Duration,
        on_event: &mut dyn FnMut(&Value),
    ) -> Result<TurnOutcome, SdkError> {
        self.prompt_with(text, timeout, None, &mut |m| {
            if let Some(m) = m {
                on_event(m);
            }
            false
        })
    }

    /// [`SdkClient::prompt`], plus: `on_event(None)` once per `tick` without a message, and an
    /// `on_event` answer of `true` (the caller's watchdog tripped) ends the turn the way the
    /// timeout does: `interrupt`, grace, `Err(Timeout)`.
    pub fn prompt_with(
        &mut self,
        text: &str,
        timeout: Duration,
        tick: Option<Duration>,
        on_event: &mut dyn FnMut(Option<&Value>) -> bool,
    ) -> Result<TurnOutcome, SdkError> {
        let started = Instant::now();
        self.send(
            &json!({"type": "user", "session_id": "", "parent_tool_use_id": null,
            "message": {"role": "user", "content": [{"type": "text", "text": text}]}}),
        )?;
        let mut out = TurnOutcome::default();
        let mut lines: Vec<String> = Vec::new();
        let mut deadline = started + timeout;
        let mut interrupt: Option<(String, u64)> = None;
        // A stop asked while an interrupt is already out changes nothing.
        let stop = |stop: bool, interrupt: &Option<(String, u64)>| stop && interrupt.is_none();
        let result = loop {
            let wake = tick.map_or(deadline, |t| (Instant::now() + t).min(deadline));
            let Some(msg) = self.recv(Some(wake))? else {
                let now = Instant::now();
                if now < deadline && !stop(on_event(None), &interrupt) {
                    continue;
                }
                if let Some((request_id, ms)) = &interrupt {
                    tracing::warn!(
                        request_id,
                        ms,
                        answered = false,
                        "claude: sdk interrupt done"
                    );
                    return Err(SdkError::Timeout {
                        what: "prompt".into(),
                        ms: *ms,
                        answered: false,
                    });
                }
                let ms = ms_since(started);
                let request_id = self.send_request("interrupt", json!({}))?;
                tracing::warn!(request_id, ms, "claude: sdk turn timed out, interrupt sent");
                interrupt = Some((request_id, ms));
                deadline = Instant::now() + self.interrupt_grace;
                continue;
            };
            match msg.get("type").and_then(Value::as_str) {
                Some("control_response") => {
                    let resp = msg.get("response").unwrap_or(&Value::Null);
                    tracing::debug!(request_id = %s(resp, "request_id"), subtype = %s(resp, "subtype"), "claude: sdk control answer during turn");
                    continue;
                }
                Some("system") if s(&msg, "subtype") == "init" => {
                    out.system = Some(SystemInit {
                        session_id: s(&msg, "session_id"),
                        model: s(&msg, "model"),
                        tools: strings(&msg, "tools"),
                        permission_mode: s(&msg, "permissionMode"),
                    });
                }
                _ => {}
            }
            lines.push(msg.to_string());
            let halt = stop(on_event(Some(&msg)), &interrupt);
            if msg.get("type").and_then(Value::as_str) == Some("result") {
                break msg;
            }
            if halt {
                let ms = ms_since(started);
                let request_id = self.send_request("interrupt", json!({}))?;
                tracing::warn!(
                    request_id,
                    ms,
                    reason = "caller stop",
                    "claude: sdk turn timed out, interrupt sent"
                );
                interrupt = Some((request_id, ms));
                deadline = Instant::now() + self.interrupt_grace;
            }
        };
        if let Some((request_id, ms)) = interrupt {
            tracing::warn!(request_id, ms, answered = true, subtype = %s(&result, "subtype"), "claude: sdk interrupt done");
            return Err(SdkError::Timeout {
                what: "prompt".into(),
                ms,
                answered: true,
            });
        }
        out.subtype = s(&result, "subtype");
        out.stdout = lines.join("\n");
        out.result = parse_claude_result(&out.stdout, "");
        tracing::info!(
            ms = ms_since(started),
            subtype = %out.subtype,
            // silent-ok: Option session: logged empty when the turn reported none
            session = out.result.session_id.as_deref().unwrap_or_default(),
            len = out.result.reply.len(),
            "claude: sdk turn done"
        );
        Ok(out)
    }
}
