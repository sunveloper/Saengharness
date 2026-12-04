//! The claude-cli wire identity a Claude Code OAuth request has to present.
//!
//! Mirrors OmniRoute's `open-sse/executors/claudeIdentity.ts`, `open-sse/services/
//! claudeCodeToolRemapper.ts` and the request-shaping half of `open-sse/executors/base.ts`
//! (billing line + sentinel in `system[0..2]`, `metadata.user_id`, shape-derived
//! `anthropic-beta`, PascalCase tool-name cloak). Versions are pins captured from the shipped CLI:
//! bump them together, they are compared against real captures.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

/// Pinned `claude --version`.
pub const CLIENT_VERSION: &str = "2.1.280";
/// The 3-character build suffix behind `cc_version`.
pub const BUILD_REVISION: &str = "1e2";
/// `@anthropic-ai/sdk` version bundled with that CLI release.
pub const SDK_VERSION: &str = "0.112.1";
/// Node runtime version that CLI release reports.
pub const RUNTIME_VERSION: &str = "v26.3.0";
/// `anthropic-version` the CLI sends.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";
/// `system[1]`: the identity block every real Claude Code request carries.
pub const SENTINEL: &str = "You are Claude Code, Anthropic's official CLI for Claude.";
const PLACEHOLDER: &str = "cch=00000;";

/// `system[0]`: the billing line, with the CCH placeholder the signer replaces.
pub fn billing_line() -> String {
    format!(
        "x-anthropic-billing-header: cc_version={CLIENT_VERSION}.{BUILD_REVISION}; \
         cc_entrypoint=cli; {PLACEHOLDER}"
    )
}

/// `claude-cli/<version> (external, <entrypoint>)`.
pub fn user_agent(entrypoint: &str) -> String {
    format!("claude-cli/{CLIENT_VERSION} (external, {entrypoint})")
}

fn stainless_os() -> &'static str {
    if cfg!(windows) {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "MacOS"
    } else if cfg!(target_os = "linux") {
        "Linux"
    } else {
        "Unknown"
    }
}

fn stainless_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "x32",
        other => other,
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

use crate::api_proxy::{random_bytes, uuid_v4};

/// Per-process cloaked identity: one session id, one device id, one account uuid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub device_id: String,
    pub account_uuid: String,
}

impl Session {
    pub fn new() -> Self {
        Self {
            id: uuid_v4(),
            // The real CLI persists 32 random bytes to `~/.claude.json`; never derived from the
            // token (that is what lets Anthropic correlate accounts).
            device_id: hex(&random_bytes::<32>()),
            account_uuid: uuid_v4(),
        }
    }

    /// `metadata.user_id`: a JSON *string* in the CLI's exact key order.
    pub fn user_id_json(&self) -> String {
        format!(
            r#"{{"device_id":"{}","account_uuid":"{}","session_id":"{}"}}"#,
            self.device_id, self.account_uuid, self.id
        )
    }
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

fn has_prefix(model: &str, prefixes: &[&str]) -> bool {
    let model = model.to_ascii_lowercase();
    prefixes.iter().any(|prefix| model.contains(prefix))
}

/// `anthropic-beta` for an opaque client (no client-negotiated set), as OmniRoute's
/// `selectBetaFlags` picks it with `allowThinking`/`allowHeavy` true. The set is derived from the request
/// shape on purpose: the full set on every shape is itself a fingerprint.
pub fn beta_flags(model: &str, full_agent: bool) -> String {
    let heavy = has_prefix(model, &["claude-opus", "claude-sonnet"]);
    let context_1m =
        full_agent && has_prefix(model, &["claude-opus"]) && !has_prefix(model, &["claude-opus-5"]);
    let mid_conversation = full_agent
        && has_prefix(
            model,
            &[
                "claude-opus",
                "claude-fable",
                "claude-sonnet-5-5",
                "claude-haiku-5-5",
            ],
        );
    let mut flags: Vec<&str> = Vec::new();
    if full_agent {
        flags.push("claude-code-20250219");
    }
    flags.push("oauth-2025-04-20");
    if context_1m {
        flags.push("context-1m-2025-08-07");
    }
    if mid_conversation {
        flags.push("mid-conversation-system-2026-04-07");
    }
    flags.push("interleaved-thinking-2025-05-14");
    flags.push("redact-thinking-2026-02-12");
    flags.push("thinking-token-count-2026-05-13");
    flags.push("context-management-2025-06-27");
    flags.push("prompt-caching-scope-2026-01-05");
    if full_agent {
        flags.push("advisor-tool-2026-03-01");
        flags.push("extended-cache-ttl-2025-04-11");
        flags.push("cache-diagnosis-2026-04-07");
    }
    if full_agent && heavy {
        flags.push("advanced-tool-use-2025-11-20");
        flags.push("effort-2025-11-24");
    }
    flags.join(",")
}

/// Claude Code's own tool names: never cloaked.
const BUILTIN_TOOLS: &[&str] = &[
    "Bash",
    "BashOutput",
    "Edit",
    "ExitPlanMode",
    "Glob",
    "Grep",
    "KillBash",
    "KillShell",
    "MultiEdit",
    "NotebookEdit",
    "Read",
    "SlashCommand",
    "Task",
    "TodoRead",
    "TodoWrite",
    "WebFetch",
    "WebSearch",
    "Write",
];

/// Harness tool names that map onto a real Claude Code tool.
const CANONICAL: &[(&str, &str)] = &[
    ("read_file", "Read"),
    ("read_files", "Read"),
    ("write_file", "Write"),
    ("search_files", "Grep"),
    ("grep_search", "Grep"),
    ("code_search", "Grep"),
    ("list_directory", "Glob"),
    ("glob", "Glob"),
    ("tree", "Glob"),
    ("run_command", "Bash"),
    ("run_terminal_command", "Bash"),
    ("terminal", "Bash"),
    ("todo", "TodoWrite"),
    ("todo_write", "TodoWrite"),
    ("write_todos", "TodoWrite"),
    ("todo_read", "TodoRead"),
    ("patch", "Edit"),
    ("str_replace", "Edit"),
    ("multi_edit", "MultiEdit"),
    ("edit_files", "MultiEdit"),
    ("read_url", "WebFetch"),
    ("web_search", "WebSearch"),
];

fn pascal(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for part in name.split(['_', ' ', '-']).filter(|p| !p.is_empty()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.extend(chars);
        }
    }
    if out.is_empty() { name.to_owned() } else { out }
}

/// Anthropic fingerprints third-party harnesses by their tool names on the OAuth surface: an
/// agent-shaped set of snake_case names is refused with a misleading `400 out of extra usage`.
/// A name is left alone when it already reads as a genuine Claude Code tool (PascalCase, no
/// separators) or is in the `mcp__` namespace.
pub fn needs_cloak(name: &str) -> bool {
    if name.is_empty() || BUILTIN_TOOLS.contains(&name) || name.starts_with("mcp__") {
        return false;
    }
    let first = name.chars().next().unwrap_or('A');
    first.is_ascii_lowercase() || name.contains('_') || name.contains('-')
}

/// Alias → original map, filled by [`cloak`]; responses hand the caller its own names back.
pub type NameMap = BTreeMap<String, String>;

fn alias_for(name: &str, used: &mut BTreeSet<String>, names: &mut NameMap) -> String {
    let base = CANONICAL
        .iter()
        .find(|(from, _)| *from == name)
        .map(|(_, to)| (*to).to_owned())
        .unwrap_or_else(|| pascal(name));
    let mut alias = base.clone();
    let mut suffix = 2;
    while alias != name && used.contains(&alias) {
        alias = format!("{base}{suffix}");
        suffix += 1;
    }
    used.insert(alias.clone());
    names.insert(alias.clone(), name.to_owned());
    alias
}

/// Cloak every third-party tool name in a request body: `tools[]`, history `tool_use` blocks and
/// `tool_choice`. Returns the alias → original map (empty when nothing needed renaming).
pub fn cloak(body: &mut Map<String, Value>) -> NameMap {
    let mut used: BTreeSet<String> = BTreeSet::new();
    if let Some(Value::Array(tools)) = body.get("tools") {
        for tool in tools {
            if let Some(name) = tool.get("name").and_then(Value::as_str) {
                used.insert(name.to_owned());
            }
        }
    }
    let mut names = NameMap::new();
    if let Some(Value::Array(tools)) = body.get_mut("tools") {
        for tool in tools.iter_mut() {
            let Some(name) = tool.get("name").and_then(Value::as_str).map(str::to_owned) else {
                continue;
            };
            if !needs_cloak(&name) {
                continue;
            }
            let alias = alias_for(&name, &mut used, &mut names);
            if let Some(obj) = tool.as_object_mut() {
                obj.insert("name".into(), Value::String(alias));
            }
        }
    }
    if let Some(Value::Array(messages)) = body.get_mut("messages") {
        for message in messages.iter_mut() {
            let Some(Value::Array(content)) = message.get_mut("content") else {
                continue;
            };
            for block in content.iter_mut() {
                if block.get("type").and_then(Value::as_str) != Some("tool_use") {
                    continue;
                }
                let Some(name) = block.get("name").and_then(Value::as_str).map(str::to_owned)
                else {
                    continue;
                };
                if !needs_cloak(&name) {
                    continue;
                }
                // A history block for a name already cloaked this request reuses its alias.
                let alias = names
                    .iter()
                    .find(|(_, original)| **original == name)
                    .map(|(alias, _)| alias.clone())
                    .unwrap_or_else(|| alias_for(&name, &mut used, &mut names));
                if let Some(obj) = block.as_object_mut() {
                    obj.insert("name".into(), Value::String(alias));
                }
            }
        }
    }
    if let Some(Value::Object(choice)) = body.get_mut("tool_choice")
        && choice.get("type").and_then(Value::as_str) == Some("tool")
        && let Some(name) = choice
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_owned)
    {
        let alias = names
            .iter()
            .find(|(_, original)| **original == name)
            .map(|(alias, _)| alias.clone())
            .unwrap_or_else(|| alias_for(&name, &mut used, &mut names));
        choice.insert("name".into(), Value::String(alias));
    }
    names
}

/// Header pairs in the CLI's wire order (`cliFingerprints.ts` `headerOrder`). `Authorization`
/// carries the OAuth access token; `x-api-key` is never sent on this path.
pub fn headers(token: &str, session: &Session, betas: &str) -> Vec<(&'static str, String)> {
    vec![
        ("Accept", "application/json".into()),
        ("Authorization", format!("Bearer {token}")),
        ("Content-Type", "application/json".into()),
        ("User-Agent", user_agent("cli")),
        ("X-Claude-Code-Session-Id", session.id.clone()),
        ("X-Stainless-Arch", stainless_arch().into()),
        ("X-Stainless-Lang", "js".into()),
        ("X-Stainless-OS", stainless_os().into()),
        ("X-Stainless-Package-Version", SDK_VERSION.into()),
        ("X-Stainless-Retry-Count", "0".into()),
        ("X-Stainless-Runtime", "node".into()),
        ("X-Stainless-Runtime-Version", RUNTIME_VERSION.into()),
        ("X-Stainless-Timeout", "600".into()),
        ("anthropic-beta", betas.into()),
        ("anthropic-dangerous-direct-browser-access", "true".into()),
        ("anthropic-version", ANTHROPIC_VERSION.into()),
        ("x-app", "cli".into()),
        ("x-client-request-id", uuid_v4()),
        ("Connection", "keep-alive".into()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn billing_line_and_user_agent_carry_the_pinned_versions() {
        assert_eq!(
            billing_line(),
            "x-anthropic-billing-header: cc_version=2.1.280.1e2; cc_entrypoint=cli; cch=00000;"
        );
        assert_eq!(user_agent("cli"), "claude-cli/2.1.280 (external, cli)");
        assert_eq!(
            user_agent("sdk-cli"),
            "claude-cli/2.1.280 (external, sdk-cli)"
        );
    }

    #[test]
    fn session_ids_are_shape_correct_and_unique() {
        let a = Session::new();
        let b = Session::new();
        assert_ne!(a.id, b.id);
        assert_ne!(a.device_id, b.device_id);
        assert_eq!(a.id.len(), 36);
        assert_eq!(a.device_id.len(), 64);
        assert!(a.device_id.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(
            a.user_id_json(),
            format!(
                r#"{{"device_id":"{}","account_uuid":"{}","session_id":"{}"}}"#,
                a.device_id, a.account_uuid, a.id
            )
        );
    }

    #[test]
    fn betas_follow_the_request_shape() {
        let plain = beta_flags("claude-sonnet-4-5", false);
        assert!(!plain.contains("claude-code-20250219"));
        assert!(!plain.contains("context-1m"));
        assert!(plain.starts_with("oauth-2025-04-20,"));

        let agent = beta_flags("claude-sonnet-4-5", true);
        assert!(agent.contains("claude-code-20250219"));
        assert!(agent.contains("advisor-tool-2026-03-01"));
        assert!(agent.contains("effort-2025-11-24"));
        assert!(
            !agent.contains("context-1m"),
            "sonnet trips the long-context gate"
        );
        assert!(
            !agent.contains("mid-conversation-system"),
            "sonnet 4.5 is not on the mid-conversation list"
        );
        assert!(
            beta_flags("claude-sonnet-5-5", true).contains("mid-conversation-system-2026-04-07")
        );

        let opus = beta_flags("claude-opus-4-5", true);
        assert!(opus.contains("context-1m-2025-08-07"));
        let opus5 = beta_flags("claude-opus-5", true);
        assert!(!opus5.contains("context-1m"), "opus 5 has native 1M");

        let haiku = beta_flags("claude-haiku-4-5", true);
        assert!(
            !haiku.contains("advanced-tool-use-2025-11-20"),
            "haiku rejects heavy flags"
        );
        assert!(!haiku.contains("mid-conversation-system"));
    }

    #[test]
    fn headers_carry_the_cli_identity_and_never_an_api_key() {
        let session = Session::new();
        let pairs = headers("sk-ant-oat01-abc", &session, "oauth-2025-04-20");
        let get = |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(get("Authorization").unwrap(), "Bearer sk-ant-oat01-abc");
        assert_eq!(get("x-app").unwrap(), "cli");
        assert_eq!(get("anthropic-version").unwrap(), "2023-06-01");
        assert_eq!(get("anthropic-beta").unwrap(), "oauth-2025-04-20");
        assert_eq!(
            get("X-Claude-Code-Session-Id").unwrap(),
            session.id,
            "the header and metadata.user_id carry the same session id"
        );
        assert!(get("x-api-key").is_none());
        assert!(!get("User-Agent").unwrap().contains("omniroute"));
    }

    #[test]
    fn the_cloak_renames_third_party_tools_and_restores_them_by_map() {
        let mut body = json!({
            "tools": [
                {"name": "read_files", "input_schema": {}},
                {"name": "run_terminal_command", "input_schema": {}},
                {"name": "skill", "input_schema": {}},
                {"name": "Bash", "input_schema": {}},
                {"name": "mcp__mem__search", "input_schema": {}}
            ],
            "messages": [
                {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "tu_1", "name": "run_terminal_command", "input": {}}
                ]}
            ],
            "tool_choice": {"type": "tool", "name": "skill"}
        })
        .as_object()
        .cloned()
        .unwrap();
        let names = cloak(&mut body);
        let tool_names: Vec<&str> = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(tool_names[0], "Read");
        assert_eq!(
            tool_names[1], "Bash2",
            "Bash is taken, so the alias takes a suffix"
        );
        assert_eq!(tool_names[2], "Skill");
        assert_eq!(
            tool_names[3], "Bash",
            "a real built-in name is never rewritten"
        );
        assert_eq!(tool_names[4], "mcp__mem__search");
        assert_eq!(
            body["messages"][0]["content"][0]["name"], "Bash2",
            "history reuses the same alias as tools[]"
        );
        assert_eq!(body["tool_choice"]["name"], "Skill");
        assert_eq!(names.get("Read").map(String::as_str), Some("read_files"));
        assert_eq!(
            names.get("Bash2").map(String::as_str),
            Some("run_terminal_command")
        );
    }

    #[test]
    fn a_name_already_shaped_like_a_claude_code_tool_is_left_alone() {
        assert!(!needs_cloak("Bash"));
        assert!(!needs_cloak("mcp__server__tool"));
        assert!(needs_cloak("write_file"));
        assert!(needs_cloak("code-search"));
        assert!(needs_cloak("skill"));
    }
}
