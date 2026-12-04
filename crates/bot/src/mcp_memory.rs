// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! `saengharness mcp memory`: stdio MCP server with `mem_search` (through the memory API, bearer
//! from env), `outline` and `unfold` (folded views of a file in the turn's repo).
//! docs/memory-api.md.

use std::io::{self, BufRead, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::mcp_subagent::PROTOCOL_VERSION;
use crate::read_gate::{inside, normalize, relative};

pub const SERVER_NAME: &str = "repo-memory";
pub const TOOLS: [&str; 3] = ["mem_search", "outline", "unfold"];
/// Env: memory API base URL (`http://127.0.0.1:<port>`); unset = API not running this turn.
pub const URL_ENV: &str = "SAENGHARNESS_MEMORY_URL";
/// Env: memory API bearer token.
pub const TOKEN_ENV: &str = "SAENGHARNESS_MEMORY_TOKEN";
/// Env: the turn repo's project key, the default `project` of `mem_search`.
pub const PROJECT_ENV: &str = "SAENGHARNESS_MEMORY_PROJECT";
/// Env: seconds one API call may take; unset/0 = [`DEFAULT_TIMEOUT_S`].
pub const TIMEOUT_ENV: &str = "SAENGHARNESS_MEMORY_TIMEOUT_S";
/// Env: the turn's granted repo root; unset = outline/unfold refuse.
pub const REPO_ROOT_ENV: &str = "SAENGHARNESS_REPO_ROOT";
pub const DEFAULT_TIMEOUT_S: u64 = 20;
/// Longest query forwarded, in chars.
pub const MAX_QUERY_CHARS: usize = 500;
/// Largest file `outline`/`unfold` will read.
pub const MAX_SOURCE_BYTES: u64 = 2_000_000;
pub const MAX_OUTLINE_CHARS: usize = 6000;
const MAX_DETAIL_CHARS: usize = 400;

/// Everything the server reads from its env.
#[derive(Clone, Debug, Default)]
pub struct Config {
    pub url: String,
    pub token: String,
    pub project: String,
    /// 0 = [`DEFAULT_TIMEOUT_S`].
    pub timeout_s: u64,
    pub repo_root: String,
}

impl Config {
    pub fn from_env() -> Self {
        let var = |k| std::env::var(k).unwrap_or_default().trim().to_string(); // silent-ok: unset env var means empty setting, caller checks for blank
        Self {
            url: var(URL_ENV),
            token: var(TOKEN_ENV),
            project: var(PROJECT_ENV),
            timeout_s: var(TIMEOUT_ENV).parse().unwrap_or(0),
            repo_root: var(REPO_ROOT_ENV),
        }
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(if self.timeout_s == 0 {
            DEFAULT_TIMEOUT_S
        } else {
            self.timeout_s
        })
    }
}

/// Folded views of one source file (the codegraph renderer). `rel` = repo-relative, `/`-joined.
pub trait Folds {
    /// Folded outline within `max_chars`; `None` = not parsed / no definitions.
    fn outline(&self, rel: &str, source: &str, max_chars: usize) -> Option<String>;
    /// The body of `symbol`; `None` = no such symbol.
    fn unfold(&self, _rel: &str, _source: &str, _symbol: &str) -> Option<String> {
        None
    }
    /// The symbols `unfold` would accept, one per line; `None` = the file does not parse.
    fn closest(&self, _rel: &str, _source: &str, _symbol: &str) -> Option<String> {
        None
    }
}

/// No renderer: every outline is `None` (outline/unfold report "read it instead").
pub struct NoFolds;

impl Folds for NoFolds {
    fn outline(&self, _: &str, _: &str, _: usize) -> Option<String> {
        None
    }
}

/// Byte cap of the "closest symbols" list.
const AVAILABLE_BYTES: usize = 1024;

/// The production renderer: `common::codegraph` folded views.
pub struct CodegraphFolds;

impl Folds for CodegraphFolds {
    fn outline(&self, rel: &str, source: &str, max_chars: usize) -> Option<String> {
        common::codegraph::render_outline(rel, source, max_chars)
    }
    fn unfold(&self, rel: &str, source: &str, symbol: &str) -> Option<String> {
        common::codegraph::render_unfold(rel, source, symbol)
    }
    fn closest(&self, rel: &str, source: &str, symbol: &str) -> Option<String> {
        let list =
            common::codegraph::render_available_symbols(rel, source, symbol, AVAILABLE_BYTES);
        (!list.is_empty()).then_some(list)
    }
}

pub fn tools() -> Value {
    json!([
        {
            "name": "mem_search",
            "description": "Search this repo's memory (past decisions, fixes, findings) in guided steps: \
                step 1 lists matches by title, a follow-up call with `continuation` and `selectedIds` \
                unfolds the chosen ones. Start with a `query`; pass `project` only to search another repo.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "mode": {"type": "string", "enum": ["guided", "auto"]},
                    "query": {"type": "string", "description": "What to look for (new search)."},
                    "project": {"type": "string", "description": "Project key; default = this turn's repo."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 20, "default": 20},
                    "maxDetails": {"type": "integer", "minimum": 1, "maximum": 5, "default": 3},
                    "depthBefore": {"type": "integer", "minimum": 0, "maximum": 3, "default": 2},
                    "depthAfter": {"type": "integer", "minimum": 0, "maximum": 3, "default": 2},
                    "continuation": {"type": "string", "description": "Token from the previous step."},
                    "selectedIds": {
                        "type": "array",
                        "items": {"type": ["string", "number"]},
                        "description": "Ids picked from the previous step."
                    }
                },
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "outline",
            "description": "Folded outline of one source file in this repo: its classes and functions \
                with their `Lfirst-last` line ranges, no bodies. Read the region you need with \
                offset/limit, or `unfold` one symbol.",
            "inputSchema": {
                "type": "object",
                "properties": {"path": {"type": "string", "description": "Repo-relative or absolute path."}},
                "required": ["path"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        },
        {
            "name": "unfold",
            "description": "The full body of one symbol (e.g. `Class.method`) from a file in this repo.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Repo-relative or absolute path."},
                    "symbol": {"type": "string", "description": "Symbol name as the outline shows it."}
                },
                "required": ["path", "symbol"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true}
        }
    ])
}

/// One memory tool as the harness shows it (`<server>__<tool>`, the harness MCP name).
#[derive(Clone, Debug)]
pub struct HarnessTool {
    pub name: String,
    /// The MCP tool name [`harness_call`] takes.
    pub tool: &'static str,
    pub description: String,
    pub parameters: Value,
}

/// The memory tools for the in-process harness, named like MCP tools.
pub fn harness_tools() -> Vec<HarnessTool> {
    let defs = tools();
    TOOLS
        .iter()
        .zip(defs.as_array().into_iter().flatten())
        .map(|(tool, def)| HarnessTool {
            name: format!("{SERVER_NAME}__{tool}"),
            tool,
            description: def["description"].as_str().unwrap_or_default().to_string(), // silent-ok: tool definition without a description means empty text
            parameters: def["inputSchema"].clone(),
        })
        .collect()
}

/// One harness call of `tool`, as an MCP result renders: the text item as a JSON
/// string (`isError` ignored), a JSON-RPC error as `{"errorMessage": ...}`. Blocking; safe inside
/// a runtime (the API call runs on its own thread).
pub fn harness_call(tool: &str, args: Value, cfg: &Config, folds: &(dyn Folds + Sync)) -> Value {
    let request = harness_request(tool, args);
    // `memory_api::http` builds its own runtime: never on a runtime thread.
    let reply = std::thread::scope(|s| s.spawn(|| handle(&request, cfg, folds)).join())
        .ok()
        .flatten();
    harness_result(reply)
}

/// The `tools/call` request one harness call sends to an MCP `handle`.
pub(crate) fn harness_request(tool: &str, args: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": tool, "arguments": args}})
}

/// An MCP reply as the harness shows it: the first text item as a JSON string (`isError`
/// ignored), a JSON-RPC error as `{"errorMessage": ...}`, no reply as `null`.
pub(crate) fn harness_result(reply: Option<Value>) -> Value {
    let reply = reply.unwrap_or(Value::Null);
    if let Some(message) = reply["error"]["message"].as_str() {
        return json!({ "errorMessage": message });
    }
    reply["result"]["content"][0]["text"].clone()
}

/// The harness turn env of the memory tools; empty when the memory API is not running (the
/// harness then offers no memory tools). `repo_root`/`project` = `""` when no repo is bound.
pub fn harness_env(
    endpoint: Option<&crate::memory_api::Endpoint>,
    repo_root: &str,
    project: &str,
) -> Vec<(String, String)> {
    let Some(e) = endpoint else {
        return Vec::new();
    };
    [
        (URL_ENV, e.url.as_str()),
        (TOKEN_ENV, e.token.as_str()),
        (PROJECT_ENV, project),
        (REPO_ROOT_ENV, repo_root),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

/// The reply to one request, or `None` for a notification.
pub fn handle(request: &Value, cfg: &Config, folds: &dyn Folds) -> Option<Value> {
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
            let name = params.and_then(|p| p.get("name")).and_then(Value::as_str);
            let Some(name) = name.filter(|n| TOOLS.contains(n)) else {
                let shown = params
                    .and_then(|p| p.get("name"))
                    .map_or("None".into(), Value::to_string);
                tracing::warn!(tool = %shown, "mcp: unknown tool");
                return err(-32602, format!("Unknown tool {shown}"));
            };
            let empty = Map::new();
            let args = params
                .and_then(|p| p.get("arguments"))
                .and_then(Value::as_object)
                .unwrap_or(&empty);
            let result = catch_unwind(AssertUnwindSafe(|| match name {
                "mem_search" => mem_search(args, cfg),
                "outline" => outline(args, cfg, folds).map(|t| (t, false)),
                _ => unfold(args, cfg, folds).map(|t| (t, false)),
            }))
            .unwrap_or_else(|_| Err("internal error".into()));
            let (text, is_error) = match result {
                Ok(reply) => reply,
                Err(message) => {
                    tracing::warn!(tool = name, error = %message, "mcp: tool failed");
                    (format!("{name} failed: {message}"), true)
                }
            };
            ok(json!({"content": [{"type": "text", "text": text}], "isError": is_error}))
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

/// Newline-delimited JSON-RPC over `input`/`output` until EOF.
pub fn serve(
    input: impl BufRead,
    mut output: impl Write,
    cfg: &Config,
    folds: &dyn Folds,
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
        if let Some(reply) = handle(&request, cfg, folds) {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
    Ok(())
}

/// Forwards the arguments (nulls dropped, query cut, project defaulted) to the API.
/// `Ok((text, isError))` = the API's answer; its contract errors keep their own text.
fn mem_search(args: &Map<String, Value>, cfg: &Config) -> Result<(String, bool), String> {
    let mut body: Map<String, Value> = args
        .iter()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let has = |body: &Map<String, Value>, key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    };
    if !has(&body, "query") && !has(&body, "continuation") {
        return Err("query is required for a new mem_search".into());
    }
    if let Some(Value::String(q)) = body.get_mut("query")
        && let Some((cut, _)) = q.char_indices().nth(MAX_QUERY_CHARS)
    {
        q.truncate(cut);
    }
    if !has(&body, "project") && !cfg.project.is_empty() {
        body.insert("project".into(), cfg.project.clone().into());
    }
    if cfg.url.is_empty() {
        return Err(format!(
            "the memory API is not running this turn ({URL_ENV} unset)"
        ));
    }
    let url = format!("{}/api/memory/mem-search", cfg.url.trim_end_matches('/'));
    let auth = format!("Bearer {}", cfg.token);
    let (status, text) =
        crate::memory_api::http(&url, &auth, Some(&Value::Object(body)), cfg.timeout())
            .map_err(|e| format!("the memory API is unreachable at {}: {e}", cfg.url))?;
    if status != 200 {
        let detail: String = text.trim().chars().take(MAX_DETAIL_CHARS).collect();
        let detail = if detail.is_empty() {
            "no detail".into()
        } else {
            detail
        };
        return Err(format!("the memory API answered {status}: {detail}"));
    }
    let reply: Value = serde_json::from_str(&text).map_err(|error| {
        tracing::warn!(%error, bytes = text.len(), head = %text.chars().take(200).collect::<String>(), "mcp: memory API answer not JSON");
        "the memory API answer is not JSON".to_string()
    })?;
    let texts: Vec<&str> = reply
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect();
    if texts.is_empty() {
        return Err("the memory API returned no text for this search".into());
    }
    let is_error = reply.get("isError").and_then(Value::as_bool) == Some(true);
    Ok((texts.join("\n\n"), is_error))
}

fn outline(args: &Map<String, Value>, cfg: &Config, folds: &dyn Folds) -> Result<String, String> {
    let (rel, source) = repo_source(args, cfg)?;
    let max = MAX_OUTLINE_CHARS;
    folds
        .outline(&rel, &source, max)
        .filter(|o| !o.trim().is_empty())
        .ok_or_else(|| {
            format!(
                "no outline for {rel} (file type not parsed, a parse error, or no definitions); read it instead"
            )
        })
}

fn unfold(args: &Map<String, Value>, cfg: &Config, folds: &dyn Folds) -> Result<String, String> {
    let symbol = arg(args, "symbol");
    if symbol.is_empty() {
        return Err("symbol is required".into());
    }
    let (rel, source) = repo_source(args, cfg)?;
    if let Some(body) = folds.unfold(&rel, &source, &symbol) {
        return Ok(body);
    }
    Err(match folds.closest(&rel, &source, &symbol) {
        Some(available) => format!("no symbol {symbol:?} in {rel}. Closest:\n{available}"),
        None => {
            format!("no symbol {symbol:?} in {rel}, and the file does not parse; read it instead")
        }
    })
}

fn arg(args: &Map<String, Value>, key: &str) -> String {
    args.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// `(rel, source)` of `args.path` when it is a file inside the repo (symlinks resolved).
fn repo_source(args: &Map<String, Value>, cfg: &Config) -> Result<(String, String), String> {
    if cfg.repo_root.is_empty() {
        return Err(format!(
            "no repo is bound to this turn ({REPO_ROOT_ENV} unset)"
        ));
    }
    let raw = arg(args, "path");
    if raw.is_empty() {
        return Err("path is required".into());
    }
    let root = normalize(Path::new(&cfg.repo_root));
    let path = normalize(&root.join(&raw));
    let outside = || format!("{raw} is outside the repo");
    if !inside(&path, &root) {
        return Err(outside());
    }
    if !path.is_file() {
        return Err(format!("{raw} is not a file"));
    }
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p));
    if !inside(&real(&path), &real(&root)) {
        return Err(outside());
    }
    let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if size > MAX_SOURCE_BYTES {
        return Err(format!(
            "{raw} is over {MAX_SOURCE_BYTES} bytes; no outline"
        ));
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("{raw}: {e}"))?;
    let rel = relative(&path, &root).unwrap_or(raw);
    Ok((rel, String::from_utf8_lossy(&bytes).into_owned()))
}
