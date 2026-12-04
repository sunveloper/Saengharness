//! Live smoke (docs/smoke-checks.md, docs/config.md): `shipped_config_starts_claude_opus_medium_and_picks_survive_a_restart`.
//! The real shipped `config.example.toml` (native TOML defaults) boots to backend claude, model opus,
//! effort medium; a model/effort pick and a main-channel backend pick written through the real
//! stores (real `Accounts` on a temp home, a temp bot.db) read back from fresh stores, as after a
//! restart. No Discord, no CLI.
//! `shipped_values_read_back_as_the_typed_key_defaults`: one key per kind, read from the shipped
//! file, equals its generated `keys::*` default (string with backslashes, list, float, int, bool).
//! Run: `cargo test --test all -- --ignored --exact smoke_defaults::shipped_config_starts_claude_opus_medium_and_picks_survive_a_restart`.

use std::path::Path;
use std::sync::Arc;

use bot::claude::account::{AccountHooks, AccountSettings, Accounts};
use bot::claude::profile::{BootDefaults, ProfileStore};
use bot::lifecycle::BootSettings;
use bot::session::SessionStore;
use common::config;
use common::config::keys;

#[test]
#[ignore = "live: the shipped config and real stores on a temp dir; run with --ignored"]
fn shipped_config_starts_claude_opus_medium_and_picks_survive_a_restart() {
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml");
    let settings = config::load(&shipped, |_| None).expect("config.example.toml");
    let boot = BootSettings::from_settings(&settings);
    let defaults = BootDefaults::from_settings(&settings);
    assert_eq!(boot.backend, "claude");

    let tmp = tempfile::tempdir().unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let profiles = || {
        let accounts = Accounts::new(
            tmp.path().join("home"),
            AccountSettings::default(),
            db(),
            AccountHooks::default(),
        );
        ProfileStore::new(tmp.path(), defaults.clone(), Arc::new(accounts))
    };
    let first = profiles();
    let model = first.get_claude_model(None);
    let effort = first.get_claude_effort(None, None);
    println!(
        "shipped defaults: backend={} model={model} effort={effort}",
        boot.backend
    );
    assert_eq!((model.as_str(), effort.as_str()), ("opus", "medium"));

    first.set_claude_model("sonnet", None).expect("model pick");
    first
        .set_claude_effort("high", None, None)
        .expect("effort pick");
    let sessions = SessionStore::new(tmp.path(), boot.backend, db());
    assert!(sessions.set_backend(7, "agy"));
    drop((first, sessions));

    let again = profiles();
    let restarted = SessionStore::new(tmp.path(), boot.backend, db());
    let picked = (
        again.get_claude_model(None),
        again.get_claude_effort(None, None),
        restarted.get_backend(7),
        restarted.get_backend(8),
    );
    println!("after restart: {picked:?}");
    assert_eq!(
        picked,
        ("sonnet".to_owned(), "high".to_owned(), "agy", "claude")
    );
}

#[test]
#[ignore = "live: the shipped config.example.toml; run with --ignored"]
fn shipped_values_read_back_as_the_typed_key_defaults() {
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml");
    let s = config::load(&shipped, |_| None).expect("config.example.toml");
    let regex = s.str(keys::AZDO_TICKET_REGEX);
    let tools = s.list(keys::MEMORY_SKIP_TOOLS);
    let hours = s.float(keys::SAENGHARNESS_WATCH_MAX_HOURS, 0.0);
    let compact = s.int(keys::CLAUDE_AUTOCOMPACT, i64::MIN, i64::MAX);
    let ctx = s.bool(keys::SAENGHARNESS_CTX);
    println!(
        "shipped: regex={regex} tools={tools:?} hours={hours} autocompact={compact} ctx={ctx}"
    );
    assert_eq!(regex, keys::AZDO_TICKET_REGEX.default);
    assert_eq!(tools, keys::MEMORY_SKIP_TOOLS.default);
    assert_eq!(hours, keys::SAENGHARNESS_WATCH_MAX_HOURS.default);
    assert_eq!(compact, keys::CLAUDE_AUTOCOMPACT.default);
    assert_eq!(ctx, keys::SAENGHARNESS_CTX.default);
}
