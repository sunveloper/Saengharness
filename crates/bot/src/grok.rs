//! `grok` backend: the unmodified Grok Build CLI over ACP (`grok agent stdio`), driven by the
//! shared client `agy::acp` with `Flavor::Grok`. Design `docs/designs/grok-cli-backend.md`, doc
//! `docs/grok-cli.md`. Not the Anvil provider `grok` (`grok_api`).

pub mod features;
pub mod login;
pub mod profile;

use common::config::Settings;
use common::config::keys;

/// The backend key and its display name.
pub const KEY: &str = "grok";
pub const DISPLAY_NAME: &str = "Grok";
/// Global flag before the subcommand on every spawn: the owner updates the CLI (`grok update`).
pub const NO_AUTO_UPDATE: &str = "--no-auto-update";

/// grok settings read per turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrokSettings {
    /// `GROK_COMMAND`, trimmed; `None` = `grok` on PATH.
    pub command: Option<String>,
    /// `GROK_TIMEOUT_MS`, floor 1000.
    pub timeout_ms: i64,
    /// `GROK_DENY_TOOLS`: one `--deny <tool>` each.
    pub deny: Vec<String>,
    /// `GROK_LOGIN_TIMEOUT_S`, floor 10.
    pub login_timeout_s: i64,
}

impl GrokSettings {
    pub fn from_settings(s: &Settings) -> Self {
        let command = s.str(keys::GROK_COMMAND).trim().to_owned();
        Self {
            command: (!command.is_empty()).then_some(command),
            timeout_ms: s.int(keys::GROK_TIMEOUT_MS, 1_000, i64::MAX),
            deny: s.list(keys::GROK_DENY_TOOLS),
            login_timeout_s: s.int(keys::GROK_LOGIN_TIMEOUT_S, 10, 86_400),
        }
    }
}

/// argv of a turn: `--no-auto-update --permission-mode default [--deny <tool>]... agent stdio`.
pub fn turn_args(deny: &[String]) -> Vec<String> {
    let mut args: Vec<String> = [NO_AUTO_UPDATE, "--permission-mode", "default"]
        .map(String::from)
        .to_vec();
    for tool in deny.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        args.extend(["--deny".to_owned(), tool.to_owned()]);
    }
    args.extend(["agent".to_owned(), "stdio".to_owned()]);
    args
}

/// The Grok CLI feature switches for the child env (`features::grok_feature_env` over the bot's
/// own env); none when no Grok home can be found.
pub fn feature_env() -> Vec<(String, String)> {
    // silent-ok: unset or non-unicode env var = unset
    let env = |k: &str| std::env::var(k).ok();
    match features::grok_home(&env) {
        Some(home) => features::grok_feature_env(&env, &home),
        None => {
            tracing::warn!(
                reason = "no GROK_HOME / home dir",
                "grok: features env skipped"
            );
            Vec::new()
        }
    }
}

/// `RunError::NotFound` hint.
pub fn install_hint() -> &'static str {
    crate::t!(
        th: "ติดตั้ง Grok Build CLI (`grok`) แล้ว sign in ใน terminal (`grok login`) หรือ `!grok login` — ถ้าไม่อยู่ใน PATH ตั้ง `GROK_COMMAND` ใน `config.toml`",
        en: "Install the Grok Build CLI (`grok`) and sign in from a terminal (`grok login`) or with `!grok login` — when it is not on PATH, set `GROK_COMMAND` in `config.toml`"
    )
}
