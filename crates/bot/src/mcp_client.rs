//! Minimal stdio MCP client (newline-delimited JSON-RPC 2.0): `initialize`, `tools/list`,
//! `tools/call`. Used by the craft gateway (`bot::craft`, docs/craft.md). Blocking; one request at a
//! time. Server-to-client requests (roots, sampling) get "not supported".

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};
use serde_json::{Value, json};

pub const PROTOCOL_VERSION: &str = "2024-11-05";

/// The request/reply half, over any writer: tests feed `inbox` by hand.
pub struct Rpc<W: Write> {
    out: W,
    inbox: Receiver<Value>,
    next_id: u64,
    timeout: Duration,
}

impl<W: Write> Rpc<W> {
    pub fn new(out: W, inbox: Receiver<Value>, timeout: Duration) -> Self {
        Self {
            out,
            inbox,
            next_id: 0,
            timeout,
        }
    }

    fn send(&mut self, message: &Value) -> Result<(), String> {
        writeln!(self.out, "{message}")
            .and_then(|()| self.out.flush())
            .map_err(|e| format!("server stdin closed: {e}"))
    }

    pub fn notify(&mut self, method: &str) -> Result<(), String> {
        self.send(&json!({"jsonrpc": "2.0", "method": method}))
    }

    /// The `result` of the reply to this request; `Err` on a JSON-RPC error, a timeout or EOF.
    pub fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        loop {
            let message = match self.inbox.recv_timeout(self.timeout) {
                Ok(m) => m,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!(
                        "timed out after {}s on {method}",
                        self.timeout.as_secs()
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!("server exited during {method}"));
                }
            };
            if message.get("method").is_some() {
                if let Some(rid) = message.get("id") {
                    let refuse = json!({"jsonrpc": "2.0", "id": rid,
                        "error": {"code": -32601, "message": "not supported"}});
                    self.send(&refuse)?;
                }
                continue;
            }
            if message.get("id") != Some(&json!(id)) {
                continue;
            }
            if let Some(err) = message.get("error") {
                let text = err.get("message").and_then(Value::as_str);
                return Err(text.map_or_else(|| err.to_string(), str::to_string));
            }
            return Ok(message.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    pub fn initialize(&mut self) -> Result<(), String> {
        self.request(
            "initialize",
            json!({"protocolVersion": PROTOCOL_VERSION, "capabilities": {},
                "clientInfo": {"name": "saengharness", "version": env!("CARGO_PKG_VERSION")}}),
        )?;
        self.notify("notifications/initialized")
    }

    /// Every tool, following `nextCursor`.
    pub fn list_tools(&mut self) -> Result<Vec<Value>, String> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = cursor.map_or_else(|| json!({}), |c| json!({"cursor": c}));
            let result = self.request("tools/list", params)?;
            tools.extend(result["tools"].as_array().cloned().unwrap_or_default()); // silent-ok: server omitted the tools array means no tools on this page
            match result["nextCursor"].as_str().filter(|c| !c.is_empty()) {
                Some(c) => cursor = Some(c.to_string()),
                None => return Ok(tools),
            }
        }
    }

    /// `(text, isError)`: text items joined by newlines (other items as JSON), else
    /// `structuredContent` as JSON.
    pub fn call_tool(&mut self, name: &str, args: Value) -> Result<(String, bool), String> {
        let result = self.call_raw(name, args)?;
        Ok((text_of(&result), result["isError"] == true))
    }

    /// The `tools/call` result as the server sent it (image items kept as base64).
    pub fn call_raw(&mut self, name: &str, args: Value) -> Result<Value, String> {
        self.request("tools/call", json!({"name": name, "arguments": args}))
    }
}

pub fn text_of(result: &Value) -> String {
    let parts: Vec<String> = result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .map(
            |item| match (item["type"].as_str(), item["text"].as_str()) {
                (Some("text"), Some(t)) => t.to_string(),
                _ => item.to_string(),
            },
        )
        .collect();
    if parts.is_empty() {
        result
            .get("structuredContent")
            .map_or_else(String::new, Value::to_string)
    } else {
        parts.join("\n")
    }
}

/// A spawned server: [`Rpc`] over its stdin, a reader thread on its stdout. Drop kills its tree.
pub struct McpClient {
    child: Child,
    pub rpc: Rpc<ChildStdin>,
}

impl McpClient {
    /// Spawns `argv` with exactly `env` (cleared first), then `initialize`s.
    pub fn start(
        argv: &[String],
        env: Vec<(String, String)>,
        cwd: Option<PathBuf>,
        timeout: Duration,
    ) -> Result<Self, String> {
        let (program, args) = argv.split_first().ok_or("empty command")?;
        let program = Program::McpServer(program.clone());
        let spec = SpawnSpec {
            program: &program,
            inputs: &ProgramInputs::default(),
            args: args.iter().map(Into::into).collect(),
            cwd,
            console: ConsoleMode::NoWindow,
            show_tool_consoles: false,
        };
        let mut child = std_command(&spec)
            .map_err(|e| e.to_string())?
            .env_clear()
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawn failed: {e}"))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let (tx, inbox) = channel();
        std::thread::spawn(move || {
            // Bytes, not `lines()`: npm notices and other stray lines are skipped, not fatal.
            // silent-ok: read error ends the reader thread, the request side then reports the disconnect
            for line in BufReader::new(stdout).split(b'\n').map_while(Result::ok) {
                // silent-ok: stray non-JSON-object lines are skipped by design, see comment above
                if let Ok(message @ Value::Object(_)) = serde_json::from_slice(&line)
                    && tx.send(message).is_err()
                {
                    return;
                }
            }
        });
        let mut client = Self {
            child,
            rpc: Rpc::new(stdin, inbox, timeout),
        };
        client.rpc.initialize()?;
        Ok(client)
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            common::process::kill_process_tree(self.child.id());
        }
        // silent-ok: best-effort reap on drop, nothing left to do on error
        let _ = self.child.wait();
    }
}
