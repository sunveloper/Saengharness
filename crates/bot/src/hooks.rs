//! Claude CLI wiring for the hooks and the sub-agent MCP server (M3): `--settings <file>` installs
//! `"<exe>" hook ctx|rule|read-gate|compact` commands, `--mcp-config <file>` runs
//! `"<exe>" mcp subagent`. Both files live in the thread's session dir and are rewritten every
//! run. Best-effort: a write error logs a warning and returns no args. See docs/ctx.md.

use common::config::keys::{self, IntKey};
use std::path::Path;

use common::config::Settings;
use serde_json::{Map, Value, json};

use crate::ctx::slashed;

/// The `--settings` file in the session dir.
pub const SETTINGS_NAME: &str = "ctx_settings.json";
/// The text `hook compact` prints after the CLI's own mid-turn compact.
pub const COMPACT_CONTEXT_NAME: &str = "compact_context.txt";
/// The `--mcp-config` file in the session dir.
pub const MCP_CONFIG_NAME: &str = "mcp_subagent.json";
/// MCP server key; claude sees `mcp__<server>__<tool>`, tool = [`crate::mcp_subagent::TOOL_NAME`].
pub const SUBAGENT_SERVER: &str = "gemini-subagent";
/// Setting: seconds agy gets per sub-agent call (`AGY_SUBAGENT_TIMEOUT_S`), default 180.
pub const SUBAGENT_TIMEOUT_KEY: IntKey = keys::AGY_SUBAGENT_TIMEOUT_S;
pub const SUBAGENT_TIMEOUT_DEFAULT: i64 = SUBAGENT_TIMEOUT_KEY.default;

/// Which hooks one claude run gets. Each is independent of the others.
#[derive(Clone, Copy, Debug, Default)]
pub struct Hooks<'a> {
    /// The sandbox is on: PreToolUse Bash `hook ctx`.
    pub ctx: bool,
    /// Non-empty: written to [`COMPACT_CONTEXT_NAME`], printed by SessionStart(compact).
    pub compact_context: &'a str,
    /// Non-empty: the rule-check context file for PreToolUse Bash `hook rule` (M5 stub).
    pub rule_context: &'a str,
    /// Non-empty: the read-gate context file for PreToolUse Read `hook read-gate` (M5 stub).
    pub read_gate_context: &'a str,
}

fn entry(matcher: &str, command: String) -> Value {
    json!({"matcher": matcher, "hooks": [{"type": "command", "command": command}]})
}

/// `["--settings", path]` installing this run's hooks, or `[]` when there is none or the file
/// could not be written.
pub fn claude_settings_args(session_dir: &Path, exe: &Path, hooks: &Hooks) -> Vec<String> {
    let exe = format!("\"{}\"", slashed(&exe.to_string_lossy()));
    let mut pre = Vec::new();
    if hooks.ctx {
        pre.push(entry("Bash", format!("{exe} hook ctx")));
    }
    if !hooks.rule_context.is_empty() {
        // A separate entry: the CLI runs both, and a deny from either wins.
        let ctx = slashed(hooks.rule_context);
        pre.push(entry("Bash", format!("{exe} hook rule \"{ctx}\"")));
    }
    if !hooks.read_gate_context.is_empty() {
        let ctx = slashed(hooks.read_gate_context);
        pre.push(entry("Read", format!("{exe} hook read-gate \"{ctx}\"")));
    }
    let mut all = Map::new();
    if !pre.is_empty() {
        all.insert("PreToolUse".into(), Value::Array(pre));
    }
    let written = (|| -> std::io::Result<Option<String>> {
        if !hooks.compact_context.is_empty() {
            // A file read by argv, not the text inline: no shell quoting of arbitrary text.
            let path = session_dir.join(COMPACT_CONTEXT_NAME);
            std::fs::write(&path, hooks.compact_context)?;
            let path = slashed(&path.to_string_lossy());
            let start = entry("compact", format!("{exe} hook compact \"{path}\""));
            all.insert("SessionStart".into(), json!([start]));
        }
        if all.is_empty() {
            return Ok(None);
        }
        let path = session_dir.join(SETTINGS_NAME);
        std::fs::write(&path, json!({ "hooks": all }).to_string())?;
        Ok(Some(path.to_string_lossy().into_owned()))
    })();
    match written {
        Ok(Some(path)) => {
            tracing::info!(
                path = %path,
                ctx = hooks.ctx,
                rule = !hooks.rule_context.is_empty(),
                read_gate = !hooks.read_gate_context.is_empty(),
                compact = !hooks.compact_context.is_empty(),
                "hook: settings written"
            );
            vec!["--settings".into(), path]
        }
        Ok(None) => {
            tracing::info!(reason = "no hook enabled", "hook: settings skipped");
            Vec::new()
        }
        Err(err) => {
            tracing::warn!(
                path = %session_dir.display(),
                error = %err,
                outcome = "skipped",
                "hook: settings write failed"
            );
            Vec::new()
        }
    }
}

/// What the sub-agent server needs from the bot's settings.
#[derive(Clone, Copy, Debug)]
pub struct Subagent<'a> {
    /// agy CLI path or name (`AGY_COMMAND`).
    pub agy_command: &'a str,
    /// The thread's agy model, else the default; `""` = agy's own default.
    pub model: &'a str,
    pub timeout_s: i64,
    pub lounge_url: &'a str,
}

/// The sub-agent's env (`mcp_subagent::AgyCall::from_env` reads it): the claude MCP server
/// entry and the harness turn alike.
pub fn subagent_env(session_dir: &Path, sub: &Subagent) -> Vec<(String, String)> {
    [
        ("AGY_COMMAND", sub.agy_command.to_string()),
        ("AGY_MODEL", sub.model.to_string()),
        (SUBAGENT_TIMEOUT_KEY.name, sub.timeout_s.to_string()),
        (
            crate::mcp_subagent::SESSION_DIR_ENV,
            session_dir.to_string_lossy().into_owned(),
        ),
        (
            crate::mcp_subagent::LOUNGE_URL_ENV,
            sub.lounge_url.to_string(),
        ),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect()
}

/// [`SUBAGENT_TIMEOUT_KEY`], clamped 1..=86400.
pub fn subagent_timeout_s(settings: &Settings) -> i64 {
    settings.int(SUBAGENT_TIMEOUT_KEY, 1, 86_400)
}

/// What the memory MCP server (`saengharness mcp memory`) needs: the memory API and the turn's repo.
#[derive(Clone, Copy, Debug)]
pub struct MemoryMcp<'a> {
    /// `http://127.0.0.1:<port>` of the memory API.
    pub url: &'a str,
    /// The granted repo's project key; `""` = none.
    pub project: &'a str,
    /// The granted repo root; `""` = none (outline/unfold refuse).
    pub repo_root: &'a str,
}

/// [`mcp_config_args_with`] without the memory server.
pub fn mcp_config_args(session_dir: &Path, exe: &Path, sub: &Subagent) -> Vec<String> {
    mcp_config_args_with(session_dir, exe, sub, None, None)
}

/// `["--mcp-config", path, "--allowedTools", "<tool>,<tool>,..."]`, or `[]` when there is
/// nothing to configure (no memory server, no craft gateway) or the file could not be written.
/// The memory server is included when `memory` is set (the memory API is up), the craft gateway
/// when `craft` is set ([`crate::craft::resolve`]). The caller adds `--strict-mcp-config`.
///
/// Retired 2026-12-02: the `gemini-subagent` server (`saengharness mcp subagent`, whose
/// [`crate::mcp_subagent::AgyCall`] spawns `Program::Agy`) is no longer written, so no claude
/// turn can reach Gemini; `sub` is kept for the retained [`subagent_env`] seam.
pub fn mcp_config_args_with(
    session_dir: &Path,
    exe: &Path,
    sub: &Subagent,
    memory: Option<&MemoryMcp>,
    craft: Option<&crate::craft::Craft>,
) -> Vec<String> {
    let path = session_dir.join(MCP_CONFIG_NAME);
    let mut servers = Map::new();
    let mut allowed: Vec<String> = Vec::new();
    if let Some(m) = memory {
        use crate::mcp_memory as mm;
        servers.insert(
            mm::SERVER_NAME.into(),
            json!({
                "command": exe.to_string_lossy(),
                "args": ["mcp", "memory"],
                "env": {
                    mm::URL_ENV: m.url,
                    // The CLI expands it from its env (`read_gate::hook_env`): no token on disk.
                    mm::TOKEN_ENV: format!("${{{}}}", mm::TOKEN_ENV),
                    mm::PROJECT_ENV: m.project,
                    mm::REPO_ROOT_ENV: m.repo_root,
                },
            }),
        );
        allowed.extend(
            mm::TOOLS
                .iter()
                .map(|t| format!("mcp__{}__{t}", mm::SERVER_NAME)),
        );
    }
    if let Some(r) = craft {
        // The gateway (`saengharness mcp craft`), not the server itself: 3 facade tools, allowlisted env.
        servers.insert(
            crate::craft::SERVER.into(),
            json!({
                "command": exe.to_string_lossy(),
                "args": ["mcp", "craft"],
                "env": r.env(session_dir)
                    .into_iter()
                    .map(|(k, v)| (k, Value::String(v)))
                    .collect::<Map<String, Value>>(),
            }),
        );
        allowed.push(format!("mcp__{}", crate::craft::SERVER));
    }
    if servers.is_empty() {
        tracing::info!(
            path = %session_dir.display(),
            subagent_model = sub.model,
            subagent_timeout_s = sub.timeout_s,
            reason = "no memory server, no craft gateway (the gemini-subagent server is retired)",
            "mcp: config skipped"
        );
        return Vec::new();
    }
    let body = json!({ "mcpServers": servers }).to_string();
    match std::fs::write(&path, body) {
        Ok(()) => {
            tracing::info!(
                path = %path.display(),
                model = sub.model,
                timeout_s = sub.timeout_s,
                memory = memory.is_some(),
                craft = craft.is_some(),
                "mcp: config written"
            );
            vec![
                "--mcp-config".into(),
                path.to_string_lossy().into_owned(),
                "--allowedTools".into(),
                allowed.join(","),
            ]
        }
        Err(err) => {
            tracing::warn!(
                path = %session_dir.display(),
                error = %err,
                outcome = "skipped",
                "mcp: config write failed"
            );
            Vec::new()
        }
    }
}
