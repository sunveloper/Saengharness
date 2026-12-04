//! `saengharness mcp subagent`: the MCP server (JSON-RPC over stdio) that lets a claude run call
//! Gemini through the agy CLI mid-turn as tool `gemini_subagent` (M3; a gemini
//! sub-agent MCP server). Claude spawns it through `--mcp-config` (`bot::hooks`), so a crash
//! here never takes the bot down. Each call runs one agy turn in the session dir, resuming
//! the conversation id kept in [`CONVERSATION_FILE`]. See docs/ctx.md.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::time::Duration;

use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};
use serde_json::{Value, json};

pub const PROTOCOL_VERSION: &str = "2024-11-05";
/// The refusal text a sub-agent call returns instead of running (2026-12-02: Gemini disabled).
pub const DISABLED: &str = "Gemini error: Gemini (agy) is disabled";
pub const TOOL_NAME: &str = "gemini_subagent";
pub const SERVER_NAME: &str = "saengharness-gemini-subagent";
/// Env: the session dir agy runs in (and the conversation file lives in).
pub const SESSION_DIR_ENV: &str = "SAENGHARNESS_SUBAGENT_SESSION_DIR";
/// Env: passed through to agy untouched (inherited).
pub const LOUNGE_URL_ENV: &str = "SAENGHARNESS_LOUNGE_URL";
/// Not the session's own agy conversation file: a thread bound to the agy backend and
/// claude's sub-agent calls would stomp on each other's conversation id.
pub const CONVERSATION_FILE: &str = "agy_subagent_conversation_id.txt";
/// Extra seconds past agy's own `--print-timeout` before the call is killed.
pub const KILL_MARGIN_S: f64 = 15.0;

const NO_REPLY: &str = "(Gemini did not return a reply)";

/// The one tool, as `tools/list` returns it.
pub fn tools() -> Value {
    json!([{
        "name": TOOL_NAME,
        "description": "Delegate a sub-task to Gemini (via the agy CLI) and get its reply back as \
            text. Use this to fan out research, a second opinion, translation between \
            languages, or other work you want done by a different model - not for \
            anything requiring this session's own file edits or tool access, since the \
            sub-agent runs in a separate, isolated turn.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "prompt": {
                    "type": "string",
                    "description": "The task or question to hand to the Gemini sub-agent.",
                }
            },
            "required": ["prompt"],
        },
    }])
}

/// The sub-agent tool for the in-process harness, named like MCP tools
/// (`<server>__<tool>`, the server as the claude MCP config names it).
pub fn harness_tool() -> crate::mcp_memory::HarnessTool {
    let def = &tools()[0];
    crate::mcp_memory::HarnessTool {
        name: format!("{}__{TOOL_NAME}", crate::hooks::SUBAGENT_SERVER),
        tool: TOOL_NAME,
        description: def["description"].as_str().unwrap_or_default().to_string(), // silent-ok: tool definition without a description means empty text
        parameters: def["inputSchema"].clone(),
    }
}

/// One harness call through [`handle`]: the reply text as a JSON string, as an
/// MCP result renders. Blocking for as long as `call` (agy) runs.
pub fn harness_call(args: Value, call: &mut dyn FnMut(&str) -> String) -> Value {
    let request = crate::mcp_memory::harness_request(TOOL_NAME, args);
    crate::mcp_memory::harness_result(handle(&request, call))
}

/// Repr of a JSON value as printed in "Unknown tool" (strings
/// quoted, null = None).
fn repr(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "None".into(),
        Some(Value::String(s)) => crate::ctx::cli::quote_repr(s),
        Some(other) => other.to_string(),
    }
}

/// The reply to one request, or `None` for a notification. `call` runs one Gemini prompt.
pub fn handle(request: &Value, call: &mut dyn FnMut(&str) -> String) -> Option<Value> {
    let method = request.get("method").and_then(Value::as_str);
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let ok = |result: Value| Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    let err = |code: i64, message: String| {
        Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}))
    };
    tracing::info!(method = method.unwrap_or(""), "mcp: request");
    if method == Some("initialize") {
        return ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": SERVER_NAME, "version": "1.0.0"},
        }));
    }
    if method == Some("notifications/initialized") || request.get("id").is_none() {
        tracing::info!(
            method = method.unwrap_or(""),
            reason = "notification",
            "mcp: no reply"
        );
        return None;
    }
    match method {
        Some("ping") => ok(json!({})),
        Some("tools/list") => ok(json!({ "tools": tools() })),
        Some("tools/call") => {
            let params = request.get("params").filter(|p| p.is_object());
            let name = params.and_then(|p| p.get("name"));
            if name.and_then(Value::as_str) != Some(TOOL_NAME) {
                tracing::warn!(tool = %repr(name), "mcp: unknown tool");
                return err(-32602, format!("Unknown tool {}", repr(name)));
            }
            let prompt = match params
                .and_then(|p| p.get("arguments"))
                .and_then(|a| a.get("prompt"))
            {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) => s.trim().to_string(),
                Some(other) => other.to_string().trim().to_string(),
            };
            let text_result = |text: String, is_error: bool| {
                ok(json!({"content": [{"type": "text", "text": text}], "isError": is_error}))
            };
            if prompt.is_empty() {
                tracing::warn!(reason = "empty prompt", "mcp: subagent call rejected");
                return text_result("prompt is required".into(), true);
            }
            let text = call(&prompt);
            let is_error = text.starts_with("Gemini error");
            text_result(text, is_error)
        }
        _ => {
            tracing::warn!(method = method.unwrap_or(""), "mcp: method not found");
            err(
                -32601,
                format!(
                    "Method not found: {}",
                    method.map_or("None".into(), str::to_string)
                ),
            )
        }
    }
}

/// agy's reply text and conversation id from its stream-json stdout: the final `result`
/// event's response, else its error, else stderr, else the raw stdout.
pub fn parse_agy_stream_result(stdout: &str, stderr: &str) -> (String, Option<String>) {
    let mut result: Option<serde_json::Map<String, Value>> = None;
    let mut conv: Option<String> = None;
    let non_empty = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    for line in stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let Ok(Value::Object(event)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match event.get("event").and_then(Value::as_str) {
            Some("init") => conv = non_empty(event.get("conversation_id")).or(conv),
            Some("result") => {
                if let Some(Value::Object(r)) = event.get("result") {
                    conv = non_empty(r.get("conversation_id")).or(conv);
                    result = Some(r.clone());
                }
            }
            _ => {}
        }
    }
    let field = |r: &serde_json::Map<String, Value>, key: &str| match r.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(other) => other.to_string().trim().to_string(),
    };
    if let Some(r) = result {
        let response = field(&r, "response");
        let error = field(&r, "error");
        let text = if !response.is_empty() {
            response
        } else if !error.is_empty() {
            format!("Gemini error: {error}")
        } else {
            NO_REPLY.into()
        };
        return (text, conv);
    }
    let error = stderr.trim();
    if !error.is_empty() {
        return (format!("Gemini error:\n{error}"), conv);
    }
    let tail = stdout.trim();
    (
        if tail.is_empty() {
            NO_REPLY.into()
        } else {
            tail.into()
        },
        conv,
    )
}

/// One agy sub-agent call's settings (from the env `bot::hooks::mcp_config_args` writes).
#[derive(Clone, Debug)]
pub struct AgyCall {
    /// `AGY_COMMAND`; `None` = `agy` on PATH.
    pub agy_command: Option<String>,
    /// `AGY_MODEL`; blank = agy's default.
    pub model: String,
    pub session_dir: PathBuf,
    pub timeout_s: f64,
}

impl AgyCall {
    pub fn from_env() -> AgyCall {
        let var = |key: &str| std::env::var(key).ok().map(|v| v.trim().to_string());
        let timeout_s = var(crate::hooks::SUBAGENT_TIMEOUT_KEY.name)
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|t| t.is_finite() && *t > 0.0)
            .unwrap_or(crate::hooks::SUBAGENT_TIMEOUT_DEFAULT as f64);
        AgyCall {
            agy_command: var("AGY_COMMAND").filter(|v| !v.is_empty()),
            model: var("AGY_MODEL").unwrap_or_default(), // silent-ok: unset AGY_MODEL means default model
            session_dir: var(SESSION_DIR_ENV)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_default(), // silent-ok: no current directory means empty session dir
            timeout_s,
        }
    }

    fn conversation(&self) -> Option<String> {
        let path = self.session_dir.join(CONVERSATION_FILE);
        match std::fs::read_to_string(&path) {
            Ok(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "mcp: conversation read failed");
                None
            }
        }
    }

    /// agy's args (after the program), resuming the saved conversation when there is one.
    pub fn argv(&self) -> Vec<String> {
        let mut args: Vec<String> = [
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--print-timeout",
        ]
        .map(String::from)
        .into();
        args.push(format!("{}s", self.timeout_s as i64));
        args.push("--dangerously-skip-permissions".into());
        if !self.model.trim().is_empty() {
            args.extend(["--model".into(), self.model.trim().to_string()]);
        }
        if let Some(conv) = self.conversation() {
            args.extend(["--conversation".into(), conv]);
        }
        args
    }

    /// Run one prompt; always returns text (errors start with "Gemini error").
    ///
    /// Retired 2026-12-02: Gemini (`agy`) is disabled, so this refuses before any spawn. The
    /// body below stays compiled and reachable only through [`Self::call_agy`], which nothing in
    /// production calls any more (its own tests keep covering it).
    pub fn call(&self, _prompt: &str) -> String {
        tracing::error!(
            op = "mcp_subagent.call",
            model = %self.model,
            path = %self.session_dir.display(),
            outcome = "refused",
            reason = "Gemini (agy) is disabled",
            next = "use the anvil or claude backend",
            "mcp: subagent call refused"
        );
        DISABLED.into()
    }

    /// The retained body of [`Self::call`]: one real agy turn in the session dir.
    pub fn call_agy(&self, prompt: &str) -> String {
        let shown = self.agy_command.clone().unwrap_or_else(|| "agy".into());
        let not_found = || {
            format!(
                "Gemini error: agy binary not found at {}",
                crate::ctx::cli::quote_repr(&shown)
            )
        };
        let path = self.session_dir.display();
        if let Err(e) = std::fs::create_dir_all(&self.session_dir) {
            tracing::warn!(path = %path, error = %e, "mcp: session dir not created");
        }
        let inputs = ProgramInputs {
            agy_command: self.agy_command.clone(),
            ..ProgramInputs::default()
        };
        let argv = self.argv();
        let resumed = argv.iter().any(|a| a == "--conversation");
        // argv holds flags and the conversation id only; the prompt goes on stdin.
        tracing::info!(
            model = %self.model,
            conversation = if resumed { "resumed" } else { "new" },
            path = %path,
            len = prompt.len(),
            preview = %crate::log_preview(prompt),
            argv = %argv.join(" "),
            "mcp: subagent call start"
        );
        let started = std::time::Instant::now();
        let ms = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let cmd = std_command(&SpawnSpec {
            program: &Program::Agy,
            inputs: &inputs,
            args: argv.into_iter().map(Into::into).collect(),
            cwd: Some(self.session_dir.clone()),
            console: ConsoleMode::NoWindow,
            show_tool_consoles: false,
        });
        let cmd = match cmd {
            Ok(cmd) => cmd,
            Err(e) => {
                tracing::warn!(path = %shown, error = %e, outcome = "error", "mcp: agy not found");
                return not_found();
            }
        };
        let input = json!({"event": "user", "message": {"content": prompt}}).to_string() + "\n";
        let timeout =
            Duration::try_from_secs_f64(self.timeout_s + KILL_MARGIN_S).unwrap_or(Duration::MAX);
        let got = match crate::ctx::exec::capture(cmd, Some(input.into_bytes()), false, timeout) {
            Ok(got) => got,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                tracing::warn!(path = %shown, error = %e, outcome = "error", "mcp: agy not found");
                return not_found();
            }
            Err(e) => {
                tracing::warn!(ms = ms(), error = %e, outcome = "error", "mcp: subagent spawn failed");
                return format!("Gemini error: {e}");
            }
        };
        if got.timed_out {
            tracing::warn!(
                ms = ms(),
                timeout_s = self.timeout_s,
                outcome = "killed",
                "mcp: subagent call timed out"
            );
            return "Gemini error: sub-agent call timed out".into();
        }
        let (text, conv) = parse_agy_stream_result(
            &String::from_utf8_lossy(&got.stdout),
            &String::from_utf8_lossy(&got.stderr),
        );
        tracing::info!(
            ms = ms(),
            code = ?got.code,
            outcome = if text.starts_with("Gemini error") { "error" } else { "ok" },
            len = text.len(),
            "mcp: subagent call done"
        );
        if let Some(conv) = conv {
            match std::fs::write(self.session_dir.join(CONVERSATION_FILE), &conv) {
                Ok(()) => tracing::info!(session = %conv, path = %path, "mcp: conversation saved"),
                Err(e) => {
                    tracing::warn!(session = %conv, path = %path, error = %e, "mcp: conversation save failed")
                }
            }
        }
        text
    }
}

/// Answer each JSON-object line of `input` on one line of `output`; blank, garbage and
/// non-object lines are skipped. Ends at EOF.
pub fn serve(
    input: impl BufRead,
    mut output: impl Write,
    call: &mut dyn FnMut(&str) -> String,
) -> io::Result<()> {
    // Bytes, not `lines()`: one non-UTF-8 line must not end the server.
    for line in input.split(b'\n') {
        let line = String::from_utf8_lossy(&line?).into_owned();
        let Ok(request @ Value::Object(_)) = serde_json::from_str::<Value>(line.trim()) else {
            if !line.trim().is_empty() {
                tracing::warn!(
                    len = line.len(),
                    reason = "not a JSON object",
                    "mcp: line skipped"
                );
            }
            continue;
        };
        if let Some(reply) = handle(&request, call) {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
    Ok(())
}
