//! rust-anything (owner 2026-11-18, gate A; docs/rust-anything.md): a base tool set of every
//! Anvil turn for porting code to Rust and proving the port behaves like the original.
//! `[rust_anything] command` starts its stdio MCP server (`rust-anything mcp`, 28 tools: analyze,
//! bridge, refresh, record, build, diff, profile, go, enable, disable, report, bench, fuzz, shadow,
//! map, log, rules, package, gate, selftest, app_record, app_replay, app_front_door, app_wire,
//! app_lift, app_drift, new, spec_check);
//! the main agent sees only the gateway three [`FIND`] / [`SCHEMA`] / [`CALL`] over a craft
//! [`Gateway`], like the craft tools.
//! The exe embeds the CLI (the pinned release zip `vendored_build::PINNED_RUST_ANYTHING`, `vendored.rs`); the bot sets
//! [`turn_env`] per turn and the bin's harness adapter reads it back ([`from_env`]). No rules
//! line: the rules payload reaches claude turns too, which have no `rust__*` tools; the workflow
//! sits in [`FIND`]'s description instead.

use std::path::{Path, PathBuf};

use common::config::Settings;
use common::config::keys;
use serde_json::{Map, Value, json};

use crate::craft::{ENV_ALLOW, Gateway, Server, TIMEOUT};
use crate::mcp_client::McpClient;
use crate::roblox::{Reply, Target, ToolSpec, render};

/// The label in messages and logs, and the gateway's name.
pub const SERVER: &str = "rust";
/// The bundle kind of `vendored.rs` (extract dir, heal).
pub const BUNDLE: &str = "rust-anything";
/// Turn env: the server's argv as a JSON array; unset = no rust tool this turn.
pub const ARGV_ENV: &str = "SAENGHARNESS_RUST_ANYTHING_ARGV";
/// Turn env: the catalog cache path (the thread's session dir).
pub const CATALOG_ENV: &str = "SAENGHARNESS_RUST_ANYTHING_CATALOG";
pub const CATALOG_NAME: &str = "rust_anything_catalog.json";
pub const FIND: &str = "rust__find";
pub const SCHEMA: &str = "rust__schema";
pub const CALL: &str = "rust__call";
/// Env the server's child keeps besides [`ENV_ALLOW`]: what the cargo, Go and Java toolchains it
/// drives need to find their homes. `RUST_ANYTHING_*` knobs pass too, minus the command key.
pub const TOOLCHAIN_ENV: [&str; 7] = [
    "CARGO_HOME",
    "RUSTUP_HOME",
    "JAVA_HOME",
    "GOPATH",
    "GOROOT",
    "GOCACHE",
    "GOMODCACHE",
];

/// `[rust_anything] command` split like a POSIX shell, the vendored copy healing a missing
/// program (`vendored::heal`); `None` when blank or badly quoted (ERROR).
pub fn argv(settings: &Settings) -> Option<Vec<String>> {
    let raw = settings.str(keys::RUST_ANYTHING_COMMAND);
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let Some(mut words) = shlex::split(raw).filter(|w| !w.is_empty()) else {
        tracing::error!(
            key = keys::RUST_ANYTHING_COMMAND.name,
            reason = "unbalanced quote",
            next = "no rust tool this turn",
            "rust-anything: command not parsed"
        );
        return None;
    };
    let data_dir = common::paths::Paths::new(
        settings.config_file(),
        settings.get(common::paths::DATA_DIR_KEY).as_deref(),
    )
    .data_dir;
    if let Some(missing) = crate::vendored::heal(BUNDLE, &data_dir, &mut words) {
        tracing::info!(
            key = keys::RUST_ANYTHING_COMMAND.name,
            missing = %missing,
            program = %crate::vendored::installed_program(&data_dir, BUNDLE).display(),
            "rust-anything: vendored copy used"
        );
    }
    Some(words)
}

/// The env every Anvil harness turn gets; empty when no command is set (then no tool).
pub fn turn_env(settings: &Settings, session_dir: &Path) -> Vec<(String, String)> {
    let Some(argv) = argv(settings) else {
        return Vec::new();
    };
    vec![
        (ARGV_ENV.into(), json!(argv).to_string()),
        (
            CATALOG_ENV.into(),
            session_dir
                .join(CATALOG_NAME)
                .to_string_lossy()
                .into_owned(),
        ),
    ]
}

/// The server's env: [`ENV_ALLOW`], [`TOOLCHAIN_ENV`] and `RUST_ANYTHING_*` knobs (not the
/// command key) from `parent`; no bot tokens or API keys reach third-party code.
pub fn child_env(parent: impl IntoIterator<Item = (String, String)>) -> Vec<(String, String)> {
    parent
        .into_iter()
        .filter(|(k, _)| {
            let up = k.to_ascii_uppercase();
            ENV_ALLOW.contains(&up.as_str())
                || TOOLCHAIN_ENV.contains(&up.as_str())
                || (up.starts_with("RUST_ANYTHING_") && up != keys::RUST_ANYTHING_COMMAND.name)
        })
        .collect()
}

/// [`turn_env`] back: the gateway over the real server; `None` = off.
pub fn from_env(get: &dyn Fn(&str) -> Option<String>) -> Option<Gateway> {
    let raw = get(ARGV_ENV).filter(|a| !a.trim().is_empty())?;
    let argv: Vec<String> = match serde_json::from_str(&raw) {
        Ok(argv) => argv,
        Err(e) => {
            tracing::error!(env = ARGV_ENV, error = %e, next = "no rust tool this turn", "rust-anything: argv env unparsable");
            return None;
        }
    };
    if argv.is_empty() {
        return None;
    }
    let catalog = get(CATALOG_ENV)
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from);
    Some(spawning(argv, catalog))
}

/// A gateway that spawns `argv` with [`child_env`] on first need.
pub fn spawning(argv: Vec<String>, catalog: Option<PathBuf>) -> Gateway {
    let spawn_argv = argv.clone();
    Gateway::new(
        argv,
        catalog,
        Box::new(move || {
            let client = McpClient::start(&spawn_argv, child_env(std::env::vars()), None, TIMEOUT)?;
            tracing::info!(program = %spawn_argv[0], gateway = SERVER, "mcp gateway: server started");
            Ok(Box::new(client) as Box<dyn Server>)
        }),
    )
    .with_label(SERVER, FIND)
}

/// The gateway three the model sees.
pub fn specs() -> Vec<ToolSpec> {
    [
        (
            FIND,
            Target::Find,
            "Port code to Rust and prove the port behaves like the original (Node/TS, Python, C, Go, Ruby, Java, Kotlin, PHP, C#, PowerShell, Swift): search the rust-anything tools (analyze, bridge, refresh, record, build, diff, profile, go, enable, disable, report, bench, fuzz, shadow, map, log, rules, package, gate, selftest, app_record, app_replay, app_front_door, app_wire, app_lift, app_drift, new, spec_check) by keywords. Workflow: profile/analyze -> bridge -> write port.rs -> record -> build -> diff -> gate; a port is done only when gate passes.",
            json!({"type": "object", "properties": {
                "query": {"type": "string"}, "limit": {"type": "integer", "default": 10}},
                "required": ["query"]}),
        ),
        (
            SCHEMA,
            Target::Schema,
            "Input schema of one rust-anything tool (name from rust__find).",
            json!({"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]}),
        ),
        (
            CALL,
            Target::Call,
            "Run one rust-anything tool by name (from rust__find, args per rust__schema). Pass absolute paths: the server does not run in your working directory.",
            json!({"type": "object", "properties": {
                "name": {"type": "string"}, "args": {"type": "object"}},
                "required": ["name"]}),
        ),
    ]
    .into_iter()
    .map(|(name, target, description, parameters)| ToolSpec {
        name: name.into(),
        target,
        description: description.into(),
        parameters,
    })
    .collect()
}

/// One model-facing tool call; every failure becomes an error [`Reply`] (ERROR logged).
pub fn run(gw: &mut Gateway, target: &Target, args: Map<String, Value>) -> Reply {
    let str_arg = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or_default(); // silent-ok: absent argument = empty, the gateway says what is missing
    let out = match target {
        Target::Find => {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(10);
            gw.find(str_arg("query"), limit as usize).map(|text| Reply {
                text,
                ..Reply::default()
            })
        }
        Target::Schema => gw.schema(str_arg("name")).map(|(text, is_error)| Reply {
            text,
            is_error,
            ..Reply::default()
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
        tracing::error!(target = ?target, error = %e, next = "error to the model; next call restarts the server", "rust-anything: call failed");
        Reply {
            text: format!("{SERVER}: {e}"),
            is_error: true,
            ..Reply::default()
        }
    })
}
