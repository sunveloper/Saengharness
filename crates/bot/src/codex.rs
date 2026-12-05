//! codex backend: drives the unmodified OpenAI Codex CLI through `codex app-server` (design
//! `docs/designs/codex-cli-backend.md`, doc `docs/codex-cli.md`). `app_server` = the JSON-RPC
//! client, `config` = the thread `config` object and `-c` overrides, `profile` = the model store,
//! `login` = `!codex login` / `!codex logout`. Not the Anvil provider `chatgpt` (`chatgpt_api`).

pub mod app_server;
pub mod config;
pub mod login;
pub mod profile;

use common::config::Settings;
use common::config::keys;

/// The backend key and its display name (the dashboard label is `ChatGPT`).
pub const KEY: &str = "codex";
pub const DISPLAY_NAME: &str = "ChatGPT";
/// Env the bot never passes to the CLI (case-insensitive): a nested CLI must not attach to the
/// parent's Windows core.
pub const DROPPED_ENV: &str = "CODEX_WINDOWS_REGISTERED_CORE";

/// codex settings read per turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexSettings {
    /// `CODEX_COMMAND`, trimmed; `None` = `codex` on PATH.
    pub command: Option<String>,
    /// `CODEX_TIMEOUT_MS`, floor 1000.
    pub timeout_ms: i64,
    /// `CODEX_SANDBOX` (blank = `workspace-write`).
    pub sandbox: String,
    /// `CODEX_APPROVAL_POLICY` (blank = `never`).
    pub approval_policy: String,
    /// `CODEX_WEB_SEARCH`.
    pub web_search: String,
    /// `CODEX_DISABLED_FEATURES`.
    pub disabled_features: Vec<String>,
    /// `CODEX_CONFIG_OVERRIDES`: one `-c` each.
    pub overrides: Vec<String>,
    /// `CODEX_LOGIN_TIMEOUT_S`, floor 10.
    pub login_timeout_s: i64,
}

impl CodexSettings {
    pub fn from_settings(s: &Settings) -> Self {
        let or = |v: String, d: &str| {
            let v = v.trim().to_owned();
            if v.is_empty() { d.to_owned() } else { v }
        };
        let command = s.str(keys::CODEX_COMMAND).trim().to_owned();
        Self {
            command: (!command.is_empty()).then_some(command),
            timeout_ms: s.int(keys::CODEX_TIMEOUT_MS, 1_000, i64::MAX),
            sandbox: or(s.str(keys::CODEX_SANDBOX), "workspace-write"),
            approval_policy: or(s.str(keys::CODEX_APPROVAL_POLICY), "never"),
            web_search: s.str(keys::CODEX_WEB_SEARCH),
            disabled_features: s.list(keys::CODEX_DISABLED_FEATURES),
            overrides: s.list(keys::CODEX_CONFIG_OVERRIDES),
            login_timeout_s: s.int(keys::CODEX_LOGIN_TIMEOUT_S, 10, 86_400),
        }
    }
}

/// The child env: `env` minus [`DROPPED_ENV`] (any case). `CODEX_HOME` passes through.
pub fn child_env(env: Vec<(String, String)>) -> Vec<(String, String)> {
    env.into_iter()
        .filter(|(k, _)| !k.eq_ignore_ascii_case(DROPPED_ENV))
        .collect()
}

/// `RunError::NotFound` hint.
pub fn install_hint() -> &'static str {
    crate::t!(
        th: "ติดตั้ง Codex CLI (`codex`) แล้ว sign in ใน terminal (`codex login`) หรือ `!codex login` — ถ้าไม่อยู่ใน PATH ตั้ง `CODEX_COMMAND` ใน `config.toml`",
        en: "Install the Codex CLI (`codex`) and sign in from a terminal (`codex login`) or with `!codex login` — when it is not on PATH, set `CODEX_COMMAND` in `config.toml`"
    )
}
