//! Smoke helper: the DeepSeek key lives in `[provider_*]` on `api.deepseek.com` (the top-level
//! `DEEPSEEK_API_KEY` is retired, docs/config.md). Env `DEEPSEEK_API_KEY` still overrides for a
//! smoke run; else `.dev/config.toml`: its DeepSeek provider key, else an unmigrated flat line
//! (read only; the test bot's boot seed moves it). Values are never printed.

use std::path::{Path, PathBuf};

use common::config::keys::StrKey;

/// Smoke-only env override (not a config key).
pub const DEEPSEEK: StrKey = StrKey::new("DEEPSEEK_API_KEY", "");

pub fn dev_file() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml")
}

/// Env override, else the `.dev` DeepSeek provider key; asserts non-blank.
pub fn deepseek_key() -> String {
    let key = std::env::var(DEEPSEEK.name)
        .ok()
        .filter(|k| !k.trim().is_empty())
        .unwrap_or_else(|| {
            let file = dev_file();
            let key = bot::profiles::deepseek_key(&file);
            if !key.is_empty() {
                return key;
            }
            common::config::file::load(&file)
                .expect(".dev/config.toml: the owner copies it")
                .into_iter()
                .find(|e| e.name == DEEPSEEK.name)
                .map(|e| e.value.trim().to_owned())
                // silent-ok: no flat line either; the assert below names both places
                .unwrap_or_default()
        });
    assert!(
        !key.trim().is_empty(),
        "DeepSeek key missing: env {DEEPSEEK} or [provider_deepseek] api_key in .dev/config.toml"
    );
    key
}

/// A smoke's temp `config_file` holding only the retired flat key line; the following
/// `bot::profiles::seed` moves it into `[provider_deepseek]` like boot does.
pub fn write_flat(config_file: &Path, key: &str) {
    std::fs::write(config_file, format!("{} = {key:?}\n", DEEPSEEK.name)).unwrap();
}

/// The live model a smoke's real turn runs: z.ai GLM (`[provider_zai]` of `.dev/config.toml`,
/// [`crate::smoke_harness_providers::ZAI_MODEL`]). The `.dev` DeepSeek account ran out of
/// credit (2026-11-24, `Insufficient Balance`; docs/agent-lessons.md), so every smoke whose
/// subject is not DeepSeek itself runs here.
pub const LIVE_MODEL: &str = crate::smoke_harness_providers::ZAI_MODEL;

/// `saengharness harness run` env for one real z.ai turn (base URL + key); pass `--model`
/// [`LIVE_MODEL`] too, since the harness's agents default to a DeepSeek model id.
pub fn live_env() -> Vec<(String, String)> {
    let (url, key) = crate::smoke_harness_providers::zai();
    bot::harness::profile_env(&url, Some(&key), None)
}

/// After `bot::profiles::seed` on a rig's temp `config_file`: adds profile `openai` (z.ai,
/// [`LIVE_MODEL`]) and pins it as `[anvil] default_profile` in the file, which beats the
/// `ANVIL_DEFAULT_PROFILE` env pin (repair writes `""`), so a bare `anvil` turn runs z.ai, not
/// the seeded DeepSeek profile (first in the file).
pub fn pin_live(config_file: &Path) {
    crate::smoke_harness_providers::add_zai(config_file);
    bot::profiles::Profiles::new(config_file, "")
        .set_default(Some("openai"))
        .unwrap();
}
