//! Context sandbox: `saengharness ctx run|file|search`, `ctx.db`, `hook ctx` (M3).
//! See docs/ctx.md.

pub mod cli;
pub mod exec;
pub mod hook;
pub mod store;

use common::config::keys::{self, BoolKey, IntKey};
use std::path::Path;

use common::config::Settings;

/// Setting: the sandbox on/off (`[saengharness] ctx`), default on.
pub const ENABLED_KEY: BoolKey = keys::SAENGHARNESS_CTX;
/// Setting and child env: output bytes printed raw before indexing (`[saengharness] ctx_intent_bytes`).
pub const INTENT_BYTES_KEY: IntKey = keys::SAENGHARNESS_CTX_INTENT_BYTES;
/// Child env: the `ctx.db` path.
pub const DB_ENV: &str = "SAENGHARNESS_CTX_DB";
/// Child env: the session (thread id) every source and search is scoped to.
pub const SESSION_ENV: &str = "SAENGHARNESS_CTX_SESSION";
/// Child env: the saengharness exe the model and the hook call (`"<exe>" ctx ...`), slashed.
pub const EXE_ENV: &str = "SAENGHARNESS_CTX_EXE";
/// Default and clamp of [`INTENT_BYTES_KEY`].
pub const INTENT_BYTES_DEFAULT: i64 = INTENT_BYTES_KEY.default;
pub const INTENT_BYTES_MIN: i64 = 500;
pub const INTENT_BYTES_MAX: i64 = 100_000;

/// The sandbox settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CtxSettings {
    pub enabled: bool,
    pub intent_bytes: i64,
}

impl CtxSettings {
    pub fn from_settings(settings: &Settings) -> CtxSettings {
        CtxSettings {
            enabled: settings.bool(ENABLED_KEY),
            intent_bytes: settings.int(INTENT_BYTES_KEY, INTENT_BYTES_MIN, INTENT_BYTES_MAX),
        }
    }
}

/// Forward slashes: a backslash path pasted into a bash command line is one escape from breaking.
pub fn slashed(path: &str) -> String {
    path.replace('\\', "/")
}

/// Env for one backend subprocess; empty when the sandbox is off. `db` is the shared
/// `Paths::ctx_db`, `session` the thread id.
pub fn ctx_env(cfg: &CtxSettings, db: &Path, session: &str, exe: &Path) -> Vec<(String, String)> {
    if !cfg.enabled {
        tracing::info!(session, reason = "sandbox off", "ctx: env skipped");
        return Vec::new();
    }
    tracing::info!(session, path = %db.display(), "ctx: env built");
    vec![
        (DB_ENV.into(), db.to_string_lossy().into_owned()),
        (SESSION_ENV.into(), session.into()),
        (EXE_ENV.into(), slashed(&exe.to_string_lossy())),
        (INTENT_BYTES_KEY.to_string(), cfg.intent_bytes.to_string()),
    ]
}
