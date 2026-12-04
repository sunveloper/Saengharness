//! Craft tools (docs/craft.md): a 3-tool gateway (`craft_find` / `craft_schema` / `craft_call`)
//! over one third-party stdio MCP server. Provider [`Provider::Craft`] = Craft Anything
//! (`[craft] command`, the default), [`Provider::Rea`] = REA (`[rea] command`); the dashboard 🧰
//! button flips it (SQLite `craft_provider`), else `[craft] provider`. A provider with no command
//! falls back to the other; neither set = off. On = claude turns get MCP server [`SERVER`]
//! (`saengharness mcp craft`, this gateway) and harness turns the same tools in-process. The gateway
//! shows 3 small tools instead of a 200-300 tool catalog, starts the server lazily on the first
//! call that needs it, and hands it an env allowlist only (third-party code: no tokens, no keys).

use common::config::keys::{self, BoolKey, StrKey};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::config::Settings;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value, json};

use crate::mcp_client::McpClient;

/// `[craft] command`: the command line that starts Craft Anything's stdio MCP server.
pub const CRAFT_KEY: StrKey = keys::CRAFT_COMMAND;
/// `[rea] command`: the command line that starts REA's stdio MCP server.
pub const REA_KEY: StrKey = keys::REA_COMMAND;
/// `[craft] provider`: `craft` or `rea`; the dashboard pick wins over it.
pub const PROVIDER_KEY: StrKey = keys::CRAFT_PROVIDER;
/// `[craft] decrypt` (owner 2026-11-17, default off): append `--decrypt`, so an `aes_key` a game
/// archive tool is given decrypts with it; off, those tools only say where the game keeps the key.
pub const DECRYPT_KEY: BoolKey = keys::CRAFT_DECRYPT;
/// MCP server name; claude sees `mcp__craft__<tool>`, the harness `craft__<tool>`.
pub const SERVER: &str = "craft";
/// The gateway's env: the server's argv as a JSON array.
pub const ARGV_ENV: &str = "SAENGHARNESS_CRAFT_ARGV";
/// The gateway's env: where the catalog cache lives (the thread's session dir).
pub const CATALOG_ENV: &str = "SAENGHARNESS_CRAFT_CATALOG";
/// Catalog cache file name under the session dir: `{"argv": [...], "tools": [...]}`.
pub const CATALOG_NAME: &str = "craft_catalog.json";
/// Per request; past it the server's tree is killed and the next call restarts it.
pub const TIMEOUT: Duration = Duration::from_secs(600);
/// `craft_call` output kept: this many bytes from the head and from the tail.
// ponytail: plain head/tail cut, no ctx indexing by intent; upgrade = route through `saengharness ctx`.
pub const CAP_BYTES: usize = 10_000;
const DESCRIPTION_CHARS: usize = 100;
/// The facade's tool names.
pub const TOOLS: [&str; 3] = ["craft_find", "craft_schema", "craft_call"];
/// Craft Anything's builder, hidden from the facade (owner 2026-11-16, gate A1): `rebuild_*`
/// (`rebuild_start` spawns craft's own coding agent on craft's own account, model and
/// approvals), `project_*` (its projects, approvals, pins), `build_*` (the builder's file and
/// command tools) and the two consent tools. The thread's own model rebuilds from craft's
/// evidence with the bot's tools, so every provider works and no other account is billed.
pub const HIDDEN_PREFIXES: [&str; 3] = ["rebuild_", "project_", "build_"];
pub const HIDDEN_TOOLS: [&str; 2] = ["core_person_ask", "core_action_approve"];
/// Appended to the rules payload when a provider is on, so the model knows when to reach for it.
pub const RULE: &str = "Task to study how shipped software works or to rebuild it (binary, app \
bundle, APK, firmware, minified JS, website, pcap, running process): use the craft tools first: \
`craft_find` to pick a tool, `craft_schema` for its arguments, `craft_call` to run it. Craft's \
own builder is not offered: rebuild from its evidence with your own file and terminal tools.";

/// A server tool the craft facade never lists, describes or calls ([`HIDDEN_PREFIXES`],
/// [`HIDDEN_TOOLS`]).
pub fn hidden(name: &str) -> bool {
    HIDDEN_PREFIXES.iter().any(|p| name.starts_with(p)) || HIDDEN_TOOLS.contains(&name)
}
/// The dashboard pick; no row = follow `[craft] provider`.
pub const SCHEMA: &str =
    "CREATE TABLE craft_provider (id INTEGER PRIMARY KEY CHECK (id = 1), provider TEXT NOT NULL);";

/// [`RULE`] when either provider has a command (the payload is built once at boot; a flip only
/// changes which server answers).
pub fn rule_line(settings: &Settings) -> Option<&'static str> {
    Config::from_settings(settings).any().then_some(RULE)
}

/// Both commands and the configured pick, read once from the settings (boot for the dashboard,
/// every turn for the backends).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    pub craft: Option<Craft>,
    pub rea: Option<Craft>,
    /// `[craft] provider` as written.
    pub provider: String,
}

impl Config {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            craft: Craft::command(settings, Provider::Craft),
            rea: Craft::command(settings, Provider::Rea),
            provider: settings.str(PROVIDER_KEY),
        }
    }

    /// At least one provider has a command: the craft tools are on.
    pub fn any(&self) -> bool {
        self.craft.is_some() || self.rea.is_some()
    }

    pub fn command(&self, provider: Provider) -> Option<&Craft> {
        match provider {
            Provider::Craft => self.craft.as_ref(),
            Provider::Rea => self.rea.as_ref(),
        }
    }
}

/// Which server the craft tools front.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Craft,
    Rea,
}

impl Provider {
    pub fn parse(code: &str) -> Option<Self> {
        match code.trim().to_ascii_lowercase().as_str() {
            "craft" => Some(Self::Craft),
            "rea" => Some(Self::Rea),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Craft => "craft",
            Self::Rea => "rea",
        }
    }

    /// Shown on the dashboard.
    pub fn label(self) -> &'static str {
        match self {
            Self::Craft => "Craft Anything",
            Self::Rea => "REA",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Craft => Self::Rea,
            Self::Rea => Self::Craft,
        }
    }

    fn key(self) -> StrKey {
        match self {
            Self::Craft => CRAFT_KEY,
            Self::Rea => REA_KEY,
        }
    }
}

fn stored(conn: &Connection) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        "SELECT provider FROM craft_provider WHERE id = 1",
        [],
        |r| r.get(0),
    )
    .optional()
}

/// The picked provider: the stored dashboard pick, else `[craft] provider`, else craft.
pub fn picked(conn: &Connection, config: &Config) -> Provider {
    let stored = stored(conn)
        .inspect_err(|e| tracing::warn!(error = %e, "craft: stored pick unreadable; config"))
        .ok()
        .flatten();
    pick(stored.as_deref(), &config.provider)
}

/// Stored pick wins; else config; an unknown config value = craft (WARN).
pub fn pick(stored: Option<&str>, config: &str) -> Provider {
    if let Some(p) = stored.and_then(Provider::parse) {
        return p;
    }
    Provider::parse(config).unwrap_or_else(|| {
        tracing::warn!(value = config, "craft: unknown provider; craft");
        Provider::Craft
    })
}

/// The one resolver every renderer and every turn reads: the picked provider when its command is
/// set, else the other one when set, else `None` (craft tools off).
pub fn resolve(conn: &Connection, config: &Config) -> Option<(Provider, Craft)> {
    let want = picked(conn, config);
    [want, want.other()]
        .into_iter()
        .find_map(|p| config.command(p).map(|c| (p, c.clone())))
}

/// Dashboard 🧰: stores the other provider than the resolved one, returns the new resolved one.
pub fn toggle(conn: &mut Connection, config: &Config) -> rusqlite::Result<Option<Provider>> {
    let now = resolve(conn, config).map_or_else(|| picked(conn, config), |(p, _)| p);
    common::store::write(conn, |tx| {
        tx.execute(
            "INSERT INTO craft_provider (id, provider) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET provider = excluded.provider",
            [now.other().code()],
        )
    })?;
    Ok(resolve(conn, config).map(|(p, _)| p))
}

/// What the server's child gets from the parent env: what node/npx and the craft CLI need.
pub const ENV_ALLOW: [&str; 13] = [
    "PATH",
    "PATHEXT",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "COMSPEC",
    "WINDIR",
    "USERPROFILE",
    "HOME",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
    "TMPDIR",
];

/// The MCP server to launch: program plus arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Craft {
    pub command: String,
    pub args: Vec<String>,
}

impl Craft {
    /// `provider`'s command key split like a POSIX shell; `None` when unset, blank or badly
    /// quoted (WARN). A vendored program the command names but nothing resolves runs from the
    /// copy the exe extracted ([`crate::vendored::heal`], INFO `craft: vendored copy used`).
    pub fn command(settings: &Settings, provider: Provider) -> Option<Self> {
        let key = provider.key();
        let raw = settings.str(key);
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        let Some(mut words) = shlex::split(raw).filter(|w| !w.is_empty()) else {
            tracing::warn!(
                key = key.name,
                outcome = "skipped",
                "craft: command not parsed"
            );
            return None;
        };
        let data_dir = common::paths::Paths::new(
            settings.config_file(),
            settings.get(common::paths::DATA_DIR_KEY).as_deref(),
        )
        .data_dir;
        if let Some(missing) = crate::vendored::heal(provider.code(), &data_dir, &mut words) {
            tracing::info!(
                key = key.name,
                missing = %missing,
                program = %crate::vendored::installed_program(&data_dir, provider.code()).display(),
                "craft: vendored copy used"
            );
        }
        let command = words.remove(0);
        if provider == Provider::Craft
            && settings.bool(DECRYPT_KEY)
            && !words.iter().any(|w| w == "--decrypt")
        {
            words.push("--decrypt".into());
            tracing::info!(key = DECRYPT_KEY.name, "craft: game archive decryption on");
        }
        Some(Self {
            command,
            args: words,
        })
    }

    pub fn argv(&self) -> Vec<String> {
        std::iter::once(self.command.clone())
            .chain(self.args.iter().cloned())
            .collect()
    }

    /// The env the gateway reads ([`Craft::from_env`]); catalog cached under `session_dir`.
    pub fn env(&self, session_dir: &Path) -> Vec<(String, String)> {
        vec![
            (ARGV_ENV.into(), json!(self.argv()).to_string()),
            (
                CATALOG_ENV.into(),
                session_dir
                    .join(CATALOG_NAME)
                    .to_string_lossy()
                    .into_owned(),
            ),
        ]
    }

    /// [`ARGV_ENV`] back; `None` when unset or not a non-empty JSON string array.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let raw = get(ARGV_ENV)?;
        let argv: Vec<String> = serde_json::from_str(&raw)
            .inspect_err(|e| {
                tracing::warn!(error = %e, reason = "craft off this turn", "craft: argv env unparsable");
            })
            .ok()?;
        let (command, args) = argv.split_first()?;
        Some(Self {
            command: command.clone(),
            args: args.to_vec(),
        })
    }
}

/// The server's env: [`ENV_ALLOW`] and `REA_*` / `CRAFT_ANYTHING_*` knobs (minus the command
/// keys) from `parent`, plus REA's compact input schemas.
pub fn child_env(parent: impl IntoIterator<Item = (String, String)>) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = parent
        .into_iter()
        .filter(|(k, _)| {
            let up = k.to_ascii_uppercase();
            ENV_ALLOW.contains(&up.as_str())
                || ((up.starts_with("REA_") || up.starts_with("CRAFT_ANYTHING_"))
                    && up != REA_KEY.name
                    && up != CRAFT_KEY.name)
        })
        .collect();
    env.push(("REA_MCP_INPUT_SCHEMA_PROFILE".into(), "compact".into()));
    env
}

/// What the gateway needs from the server. [`McpClient`] in production; tests use a stub.
pub trait Server: Send {
    fn list(&mut self) -> Result<Vec<Value>, String>;
    fn call(&mut self, name: &str, args: Value) -> Result<(String, bool), String>;
    /// The raw `tools/call` result (image items kept); default = [`Server::call`]'s text.
    fn call_raw(&mut self, name: &str, args: Value) -> Result<Value, String> {
        let (text, is_error) = self.call(name, args)?;
        Ok(json!({"content": [{"type": "text", "text": text}], "isError": is_error}))
    }
}

impl Server for McpClient {
    fn list(&mut self) -> Result<Vec<Value>, String> {
        self.rpc.list_tools()
    }
    fn call(&mut self, name: &str, args: Value) -> Result<(String, bool), String> {
        self.rpc.call_tool(name, args)
    }
    fn call_raw(&mut self, name: &str, args: Value) -> Result<Value, String> {
        self.rpc.call_raw(name, args)
    }
}

type Connect = Box<dyn Fn() -> Result<Box<dyn Server>, String> + Send + Sync>;

/// The 3-tool facade over one lazily started server.
pub struct Gateway {
    /// Names the server in messages and logs; [`SERVER`] unless [`Gateway::with_label`].
    label: &'static str,
    /// The find tool an unknown name points to (`craft_find`).
    find_tool: &'static str,
    argv: Vec<String>,
    catalog_path: Option<PathBuf>,
    connect: Connect,
    server: Option<Box<dyn Server>>,
    catalog: Option<Vec<Value>>,
}

impl Gateway {
    pub fn new(argv: Vec<String>, catalog_path: Option<PathBuf>, connect: Connect) -> Self {
        Self {
            label: SERVER,
            find_tool: TOOLS[0],
            argv,
            catalog_path,
            connect,
            server: None,
            catalog: None,
        }
    }

    /// The same gateway over another server (`roblox`: `unknown roblox tool "x"; use
    /// roblox__find`).
    pub fn with_label(mut self, label: &'static str, find_tool: &'static str) -> Self {
        self.label = label;
        self.find_tool = find_tool;
        self
    }

    /// The real server: spawned with [`child_env`] of this process's env.
    pub fn spawning(craft: &Craft, catalog_path: Option<PathBuf>) -> Self {
        let argv = craft.argv();
        let spawn_argv = argv.clone();
        Self::new(
            argv,
            catalog_path,
            Box::new(move || {
                let client =
                    McpClient::start(&spawn_argv, child_env(std::env::vars()), None, TIMEOUT)?;
                tracing::info!(program = %spawn_argv[0], "mcp gateway: server started");
                Ok(Box::new(client) as Box<dyn Server>)
            }),
        )
    }

    /// From [`ARGV_ENV`] / [`CATALOG_ENV`]; `None` when the craft tools are off this turn.
    pub fn from_env() -> Option<Self> {
        let get = |k: &str| std::env::var(k).ok(); // silent-ok: unset or non-unicode env var means craft tools off
        let craft = Craft::from_env(get)?;
        let catalog = get(CATALOG_ENV)
            .filter(|p| !p.trim().is_empty())
            .map(PathBuf::from);
        Some(Self::spawning(&craft, catalog))
    }

    fn server(&mut self) -> Result<&mut Box<dyn Server>, String> {
        if self.server.is_none() {
            let started = (self.connect)().inspect_err(|e| {
                tracing::error!(gateway = self.label, argv = ?self.argv, error = %e, next = "error to the model; next call retries", "mcp gateway: server failed");
            })?;
            self.server = Some(started);
        }
        Ok(self.server.as_mut().expect("just set"))
    }

    /// A failed request may leave the server wedged: drop it, the next call restarts it.
    fn with_server<T>(
        &mut self,
        f: impl FnOnce(&mut dyn Server) -> Result<T, String>,
    ) -> Result<T, String> {
        let out = f(self.server()?.as_mut());
        if out.is_err() {
            self.server = None;
        }
        out
    }

    fn cached(&self) -> Option<Vec<Value>> {
        // silent-ok: a missing or unreadable cache file is a normal cache miss
        let text = std::fs::read_to_string(self.catalog_path.as_ref()?).ok()?;
        let file: Value = serde_json::from_str(&text)
            .inspect_err(|e| {
                tracing::warn!(error = %e, reason = "cache ignored, refetch", "craft: catalog cache unparsable");
            })
            .ok()?;
        (file["argv"] == json!(self.argv)).then(|| file["tools"].as_array().cloned())?
    }

    fn catalog(&mut self) -> Result<Vec<Value>, String> {
        if let Some(c) = &self.catalog {
            return Ok(c.clone());
        }
        let (listed, source) = match self.cached() {
            Some(t) => (t, "cache"),
            None => {
                let listed = self.with_server(|s| s.list())?;
                let tools: Vec<Value> = listed
                    .into_iter()
                    .map(|t| {
                        json!({"name": t["name"], "description": t["description"],
                            "inputSchema": t["inputSchema"]})
                    })
                    .collect();
                if let Some(path) = &self.catalog_path {
                    let body = json!({"argv": self.argv, "tools": tools}).to_string();
                    if let Err(e) = std::fs::write(path, body) {
                        tracing::warn!(path = %path.display(), error = %e, "craft: catalog not cached");
                    }
                }
                (tools, "server")
            }
        };
        // The cache keeps the server's whole list; the builder tools drop out here on every
        // load, so a change to `hidden` needs no cache refetch. Only the craft facade hides.
        let before = listed.len();
        let tools: Vec<Value> = listed
            .into_iter()
            .filter(|t| !(self.label == SERVER && t["name"].as_str().is_some_and(hidden)))
            .collect();
        tracing::info!(
            gateway = self.label,
            source,
            count = tools.len(),
            hidden = before - tools.len(),
            "mcp gateway: catalog loaded"
        );
        self.catalog = Some(tools.clone());
        Ok(tools)
    }

    /// Names + short descriptions ranked by keyword hits (name x3, description x1).
    pub fn find(&mut self, query: &str, limit: usize) -> Result<String, String> {
        let tools = self.catalog()?;
        let lower = query.to_lowercase();
        let terms: Vec<&str> = lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|t| !t.is_empty())
            .collect();
        let mut scored: Vec<(usize, String, String)> = tools
            .iter()
            .filter_map(|t| {
                let name = t["name"].as_str()?.to_string();
                let desc = t["description"].as_str().unwrap_or_default(); // silent-ok: tool without description scores on name only
                let (ln, ld) = (name.to_lowercase(), desc.to_lowercase());
                let score: usize = terms
                    .iter()
                    .map(|w| 3 * usize::from(ln.contains(w)) + usize::from(ld.contains(w)))
                    .sum();
                (score > 0 || terms.is_empty()).then(|| {
                    let short: String = desc
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(DESCRIPTION_CHARS)
                        .collect();
                    (score, name, short)
                })
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let rows: Vec<String> = scored
            .iter()
            .take(limit.clamp(1, 50))
            .map(|(_, name, desc)| format!("{name} — {desc}"))
            .collect();
        Ok(if rows.is_empty() {
            format!("no {} tool matches {query:?}; try other words", self.label)
        } else {
            rows.join("\n")
        })
    }

    fn unknown(&mut self, name: &str) -> String {
        let close = self
            .find(&name.replace('_', " "), 5)
            .ok()
            .filter(|rows| !rows.starts_with(&format!("no {} tool", self.label)))
            .map(|rows| {
                rows.lines()
                    .filter_map(|l| l.split(" — ").next())
                    .collect::<Vec<_>>()
                    .join(", ")
            });
        match close {
            Some(c) => format!("unknown {} tool {name:?}; close: {c}", self.label),
            None => format!(
                "unknown {} tool {name:?}; use {}",
                self.label, self.find_tool
            ),
        }
    }

    /// One tool's input schema as compact JSON; `(text, true)` for an unknown name.
    pub fn schema(&mut self, name: &str) -> Result<(String, bool), String> {
        let tools = self.catalog()?;
        match tools.iter().find(|t| t["name"] == name) {
            Some(t) => Ok((t["inputSchema"].to_string(), false)),
            None => Ok((self.unknown(name), true)),
        }
    }

    /// Forwards to the server; output cut to [`CAP_BYTES`] head + tail.
    pub fn call(&mut self, name: &str, args: Value) -> Result<(String, bool), String> {
        let tools = self.catalog()?;
        if !tools.iter().any(|t| t["name"] == name) {
            return Ok((self.unknown(name), true));
        }
        let args = if args.is_object() { args } else { json!({}) };
        let (text, is_error) = self.with_server(|s| s.call(name, args))?;
        tracing::info!(
            gateway = self.label,
            tool = name,
            error = is_error,
            bytes = text.len(),
            "mcp gateway: called"
        );
        Ok((cap(&text), is_error))
    }

    /// [`Gateway::call`] keeping the raw result (images as base64, text uncut); an unknown
    /// name = `Ok` with `isError` and the close-names text.
    pub fn call_raw(&mut self, name: &str, args: Value) -> Result<Value, String> {
        let tools = self.catalog()?;
        if !tools.iter().any(|t| t["name"] == name) {
            let text = self.unknown(name);
            return Ok(json!({"content": [{"type": "text", "text": text}], "isError": true}));
        }
        let args = if args.is_object() { args } else { json!({}) };
        let result = self.with_server(|s| s.call_raw(name, args))?;
        tracing::info!(
            gateway = self.label,
            tool = name,
            error = result["isError"] == true,
            "mcp gateway: called"
        );
        Ok(result)
    }

    /// The server's catalog (`{name, description, inputSchema}` each), cached like find's.
    pub fn tools(&mut self) -> Result<Vec<Value>, String> {
        self.catalog()
    }

    /// One facade tool by name; every failure becomes `(message, true)`.
    pub fn run_tool(&mut self, tool: &str, args: &Map<String, Value>) -> (String, bool) {
        let str_arg = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or_default(); // silent-ok: absent argument is an empty string, the tool reports what is missing
        let out = match tool {
            "craft_find" => {
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(10);
                self.find(str_arg("query"), limit as usize)
                    .map(|t| (t, false))
            }
            "craft_schema" => self.schema(str_arg("name")),
            "craft_call" => self.call(
                str_arg("name"),
                args.get("args").cloned().unwrap_or(Value::Null),
            ),
            other => Ok((format!("unknown tool {other:?}"), true)),
        };
        out.unwrap_or_else(|e| (format!("{}: {e}", self.label), true))
    }
}

/// `text` when it fits 2x[`CAP_BYTES`], else head + `… [<n> bytes, middle cut] …` + tail.
pub fn cap(text: &str) -> String {
    if text.len() <= 2 * CAP_BYTES {
        return text.to_string();
    }
    let mut head = CAP_BYTES;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - CAP_BYTES;
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    format!(
        "{}\n… [{} bytes, middle cut] …\n{}",
        &text[..head],
        text.len(),
        &text[tail..]
    )
}

/// The facade's MCP tool list.
pub fn tools() -> Value {
    json!([
        {
            "name": "craft_find",
            "description": "Search the craft tool catalog (study how shipped software works: open, triage, decompile, capture) by keywords. Returns tool names with short descriptions. No builder here: rebuild from the evidence with your own file and terminal tools.",
            "inputSchema": {"type": "object", "properties": {
                "query": {"type": "string"}, "limit": {"type": "integer", "default": 10}},
                "required": ["query"]},
        },
        {
            "name": "craft_schema",
            "description": "Input schema of one craft tool (name from craft_find).",
            "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}},
                "required": ["name"]},
        },
        {
            "name": "craft_call",
            "description": "Run one craft tool (name from craft_find, args per craft_schema). Long output keeps its head and tail.",
            "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string"}, "args": {"type": "object"}},
                "required": ["name"]},
        },
    ])
}

/// The facade tools for the in-process harness: `craft__craft_find`, ...
pub fn harness_tools() -> Vec<crate::mcp_memory::HarnessTool> {
    tools()
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|def| {
            let tool = TOOLS.into_iter().find(|t| def["name"] == *t)?;
            Some(crate::mcp_memory::HarnessTool {
                name: format!("{SERVER}__{tool}"),
                tool,
                description: def["description"].as_str().unwrap_or_default().into(), // silent-ok: static tool def without description is empty text
                parameters: def["inputSchema"].clone(),
            })
        })
        .collect()
}

/// The reply to one request, or `None` for a notification.
pub fn handle(request: &Value, gw: &mut Gateway) -> Option<Value> {
    let method = request.get("method").and_then(Value::as_str);
    let id = request.get("id").cloned()?;
    let ok = |result: Value| Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    match method {
        Some("initialize") => ok(json!({
            "protocolVersion": crate::mcp_client::PROTOCOL_VERSION,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": SERVER, "version": "1.0.0"},
        })),
        Some("ping") => ok(json!({})),
        Some("tools/list") => ok(json!({"tools": tools()})),
        Some("tools/call") => {
            let params = &request["params"];
            let name = params["name"].as_str().unwrap_or_default(); // silent-ok: missing name fails the unknown-tool check right below, which answers the client
            if !TOOLS.contains(&name) {
                return Some(json!({"jsonrpc": "2.0", "id": id,
                    "error": {"code": -32602, "message": format!("unknown tool {name:?}")}}));
            }
            let args = params["arguments"].as_object().cloned().unwrap_or_default(); // silent-ok: no arguments object means empty args, the tool reports what is missing
            let (text, is_error) = gw.run_tool(name, &args);
            ok(json!({"content": [{"type": "text", "text": text}], "isError": is_error}))
        }
        other => Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601,
            "message": format!("method not found: {}", other.unwrap_or(""))}})),
    }
}

/// `saengharness mcp craft`: newline-delimited JSON-RPC over `input`/`output` until EOF.
pub fn serve(input: impl BufRead, mut output: impl Write, gw: &mut Gateway) -> io::Result<()> {
    for line in input.split(b'\n') {
        let line = line?;
        let Ok(request @ Value::Object(_)) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if let Some(reply) = handle(&request, gw) {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
    Ok(())
}
