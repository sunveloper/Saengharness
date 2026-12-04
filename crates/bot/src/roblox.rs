//! Roblox Studio MCP (owner 2026-11-07, docs/roblox.md): the `!tool on` bundle 🎮 Roblox Studio of
//! an Anvil thread. `[roblox] command` starts Studio's stdio MCP server (`mcp.bat`, 34 tools,
//! ~80 KB of schemas); the main agent sees the `[roblox] direct` tools as `roblox__<name>` and the
//! rest through a [`Gateway`] (`roblox__find` / `roblox__schema` / `roblox__call`). The bot sets
//! [`turn_env`] when the bundle is unlocked; the bin's harness adapter reads it back
//! ([`from_env`]). Image results (`screen_capture`) come back as pictures ([`Reply::images`]).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::config::Settings;
use common::config::keys;
use serde_json::{Map, Value, json};

use crate::craft::{ENV_ALLOW, Gateway, Server, TIMEOUT, cap};
use crate::mcp_client::McpClient;

/// The `!tool` bundle key (`session::UNLOCKABLE_TOOLS`, `harness::tools::UNLOCKABLE`).
pub const BUNDLE: &str = "roblox";
/// Tool name prefix and the label in messages and logs.
pub const SERVER: &str = "roblox";
/// Turn env: the server's argv as a JSON array; unset = no Roblox tool this turn.
pub const ARGV_ENV: &str = "SAENGHARNESS_ROBLOX_ARGV";
/// Turn env: csv of the server tools shown as tools of their own.
pub const DIRECT_ENV: &str = "SAENGHARNESS_ROBLOX_DIRECT";
/// Turn env: the catalog cache path (the thread's session dir).
pub const CATALOG_ENV: &str = "SAENGHARNESS_ROBLOX_CATALOG";
pub const CATALOG_NAME: &str = "roblox_catalog.json";
pub const FIND: &str = "roblox__find";
pub const SCHEMA: &str = "roblox__schema";
pub const CALL: &str = "roblox__call";
/// The server tool that lists the open Studios.
pub const LIST_STUDIOS: &str = "list_roblox_studios";
/// A fresh proxy answers `{"studios":[]}` for 2.5-4 s with Studio open (measured 2026-11-07, 6/6
/// starts): [`LIST_STUDIOS`] retries an empty list for up to this long, every [`WARM_UP_STEP`].
pub const WARM_UP: Duration = Duration::from_secs(8);
pub const WARM_UP_STEP: Duration = Duration::from_millis(500);

/// `[roblox] command` split like a POSIX shell; `None` when blank or badly quoted (ERROR).
pub fn argv(settings: &Settings) -> Option<Vec<String>> {
    let raw = settings.str(keys::ROBLOX_COMMAND);
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let words = shlex::split(raw).filter(|w| !w.is_empty());
    if words.is_none() {
        tracing::error!(
            key = keys::ROBLOX_COMMAND.name,
            reason = "unbalanced quote",
            next = "bundle gives no tool",
            "roblox: command not parsed"
        );
    }
    words
}

/// The env a harness turn with the bundle unlocked gets; empty when no command is set.
pub fn turn_env(settings: &Settings, session_dir: &Path) -> Vec<(String, String)> {
    let Some(argv) = argv(settings) else {
        return Vec::new();
    };
    vec![
        (ARGV_ENV.into(), json!(argv).to_string()),
        (
            DIRECT_ENV.into(),
            settings.list(keys::ROBLOX_DIRECT).join(","),
        ),
        (
            CATALOG_ENV.into(),
            session_dir
                .join(CATALOG_NAME)
                .to_string_lossy()
                .into_owned(),
        ),
    ]
}

/// The server's env: [`ENV_ALLOW`] only (third-party code: no bot tokens or API keys).
pub fn child_env(parent: impl IntoIterator<Item = (String, String)>) -> Vec<(String, String)> {
    parent
        .into_iter()
        .filter(|(k, _)| ENV_ALLOW.contains(&k.to_ascii_uppercase().as_str()))
        .collect()
}

/// [`turn_env`] back: the gateway over the real server plus the direct names; `None` = off.
pub fn from_env(get: &dyn Fn(&str) -> Option<String>) -> Option<(Gateway, Vec<String>)> {
    let raw = get(ARGV_ENV).filter(|a| !a.trim().is_empty())?;
    let argv: Vec<String> = match serde_json::from_str(&raw) {
        Ok(argv) => argv,
        Err(e) => {
            tracing::error!(env = ARGV_ENV, error = %e, next = "no Roblox tool this turn", "roblox: argv env unparsable");
            return None;
        }
    };
    if argv.is_empty() {
        return None;
    }
    let direct = get(DIRECT_ENV)
        .unwrap_or_default() // silent-ok: unset = every tool through the gateway
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    let catalog = get(CATALOG_ENV)
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from);
    Some((spawning(argv, catalog), direct))
}

/// A gateway that spawns `argv` with [`child_env`] on first need.
pub fn spawning(argv: Vec<String>, catalog: Option<PathBuf>) -> Gateway {
    let spawn_argv = argv.clone();
    Gateway::new(
        argv,
        catalog,
        Box::new(move || {
            let client = McpClient::start(&spawn_argv, child_env(std::env::vars()), None, TIMEOUT)?;
            Ok(Box::new(client) as Box<dyn Server>)
        }),
    )
    .with_label(SERVER, FIND)
}

/// What one model-facing tool does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A server tool by its MCP name.
    Direct(String),
    Find,
    Schema,
    Call,
}

/// One model-facing tool.
#[derive(Clone, Debug)]
pub struct ToolSpec {
    pub name: String,
    pub target: Target,
    pub description: String,
    pub parameters: Value,
}

/// The direct tools (catalog order of `direct`; a name the server lacks = WARN, skipped) then
/// the gateway three. A catalog failure (server down) = ERROR and the gateway three only.
pub fn specs(gw: &mut Gateway, direct: &[String]) -> Vec<ToolSpec> {
    let mut out = Vec::new();
    if !direct.is_empty() {
        match gw.tools() {
            Ok(catalog) => {
                for name in direct {
                    let Some(def) = catalog.iter().find(|t| t["name"] == name.as_str()) else {
                        tracing::warn!(tool = %name, key = keys::ROBLOX_DIRECT.name, "roblox: direct tool not on the server; skipped");
                        continue;
                    };
                    let parameters = match &def["inputSchema"] {
                        s @ Value::Object(_) => s.clone(),
                        _ => json!({"type": "object"}),
                    };
                    out.push(ToolSpec {
                        name: format!("{SERVER}__{name}"),
                        target: Target::Direct(name.clone()),
                        description: def["description"].as_str().unwrap_or_default().into(), // silent-ok: a tool without description shows empty text
                        parameters,
                    });
                }
            }
            Err(e) => {
                tracing::error!(error = %e, next = "gateway tools only; each call retries the server", "roblox: catalog failed");
            }
        }
    }
    let gateway = [
        (
            FIND,
            Target::Find,
            "Search every Roblox Studio MCP tool (the ones not offered as roblox__* tools too) by keywords. Returns tool names with short descriptions.",
            json!({"type": "object", "properties": {
                "query": {"type": "string"}, "limit": {"type": "integer", "default": 10}},
                "required": ["query"]}),
        ),
        (
            SCHEMA,
            Target::Schema,
            "Input schema of one Roblox Studio tool (name from roblox__find).",
            json!({"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]}),
        ),
        (
            CALL,
            Target::Call,
            "Run one Roblox Studio tool by name (from roblox__find, args per roblox__schema). Most tools need the studio_id from roblox__list_roblox_studios.",
            json!({"type": "object", "properties": {
                "name": {"type": "string"}, "args": {"type": "object"}},
                "required": ["name"]}),
        ),
    ];
    out.extend(
        gateway
            .into_iter()
            .map(|(name, target, description, parameters)| ToolSpec {
                name: name.into(),
                target,
                description: description.into(),
                parameters,
            }),
    );
    out
}

/// A tool's answer: text (cut to `craft::CAP_BYTES` head + tail), pictures as
/// `(media_type, base64)`, and the server's error flag.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reply {
    pub text: String,
    pub images: Vec<(String, String)>,
    pub is_error: bool,
}

/// One model-facing tool call; every failure becomes an error [`Reply`] (ERROR logged).
pub fn run(gw: &mut Gateway, target: &Target, args: Map<String, Value>) -> Reply {
    run_with(gw, target, args, WARM_UP, WARM_UP_STEP)
}

/// [`run`] with the [`LIST_STUDIOS`] warm-up window given (tests pass zero waits).
pub fn run_with(
    gw: &mut Gateway,
    target: &Target,
    args: Map<String, Value>,
    warm_up: Duration,
    step: Duration,
) -> Reply {
    let lists = match target {
        Target::Direct(name) => name == LIST_STUDIOS,
        Target::Call => args.get("name").and_then(Value::as_str) == Some(LIST_STUDIOS),
        _ => false,
    };
    let started = Instant::now();
    let mut tries = 1;
    loop {
        let reply = run_once(gw, target, &args);
        let empty = lists && !reply.is_error && no_studio(&reply.text);
        if !empty || started.elapsed() >= warm_up {
            if lists && tries > 1 {
                tracing::info!(
                    tries,
                    empty,
                    ms = started.elapsed().as_millis() as u64,
                    "roblox: studio list warm-up"
                );
            }
            return reply;
        }
        tries += 1;
        std::thread::sleep(step);
    }
}

fn no_studio(text: &str) -> bool {
    serde_json::from_str::<Value>(text)
        .ok() // silent-ok: a non-JSON answer is not the empty list
        .and_then(|v| v["studios"].as_array().map(Vec::is_empty))
        .unwrap_or(false)
}

fn run_once(gw: &mut Gateway, target: &Target, args: &Map<String, Value>) -> Reply {
    let str_arg = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or_default(); // silent-ok: absent argument = empty, the server says what is missing
    let out = match target {
        Target::Find => {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(10);
            gw.find(str_arg("query"), limit as usize).map(text_reply)
        }
        Target::Schema => gw.schema(str_arg("name")).map(|(text, is_error)| Reply {
            is_error,
            ..text_reply(text)
        }),
        Target::Call => {
            let call_args = args.get("args").cloned().unwrap_or(Value::Null); // silent-ok: no args = {}
            gw.call_raw(str_arg("name"), call_args).map(|r| render(&r))
        }
        Target::Direct(name) => gw
            .call_raw(name, Value::Object(args.clone()))
            .map(|r| render(&r)),
    };
    out.unwrap_or_else(|e| {
        tracing::error!(target = ?target, error = %e, next = "error to the model; next call restarts the server", "roblox: call failed");
        Reply {
            text: format!("{SERVER}: {e}"),
            is_error: true,
            ..Reply::default()
        }
    })
}

fn text_reply(text: String) -> Reply {
    Reply {
        text,
        ..Reply::default()
    }
}

/// A `tools/call` result as a [`Reply`]: text items joined by newlines, image items as pictures,
/// other items as JSON; no content = `structuredContent` JSON.
pub fn render(result: &Value) -> Reply {
    let mut texts = Vec::new();
    let mut images = Vec::new();
    for item in result["content"].as_array().into_iter().flatten() {
        match (item["type"].as_str(), item["text"].as_str()) {
            (Some("text"), Some(t)) => texts.push(t.to_string()),
            (Some("image"), _) => match (item["mimeType"].as_str(), item["data"].as_str()) {
                (Some(m), Some(d)) => images.push((m.to_string(), d.to_string())),
                _ => texts.push(item.to_string()),
            },
            _ => texts.push(item.to_string()),
        }
    }
    if texts.is_empty()
        && images.is_empty()
        && let Some(s) = result.get("structuredContent")
    {
        texts.push(s.to_string());
    }
    Reply {
        text: cap(&texts.join("\n")),
        images,
        is_error: result["isError"] == true,
    }
}
