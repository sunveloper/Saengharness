//! Layer order env > `config.toml` > call-site default, and old names.

use std::collections::HashMap;
use std::path::Path;

use common::config::keys::{self, StrKey};
use common::config::{self, Settings, Source};

fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + Send + Sync + 'static {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    move |key: &str| map.get(key).cloned()
}

fn load(dir: &Path, base: &str, vars: &[(&str, &str)]) -> Settings {
    std::fs::write(dir.join("config.toml"), base).unwrap();
    config::load(&dir.join("config.toml"), env(vars)).unwrap()
}

#[test]
fn env_beats_config() {
    let dir = tempfile::tempdir().unwrap();
    let s = load(
        dir.path(),
        "DISCORD_CHANNEL_ID = \"1\"\n",
        &[("DISCORD_CHANNEL_ID", "3")],
    );
    assert_eq!(s.get(keys::DISCORD_CHANNEL_ID).as_deref(), Some("3"));
    assert_eq!(s.source(keys::DISCORD_CHANNEL_ID), Source::Env);
}

#[test]
fn unset_key_is_default() {
    let dir = tempfile::tempdir().unwrap();
    let s = load(dir.path(), "", &[]);
    assert_eq!(s.get(StrKey::new("NOPE", "")), None);
    assert_eq!(s.source(StrKey::new("NOPE", "")), Source::Default);
    assert_eq!(s.str(StrKey::new("NOPE", "fallback")), "fallback");
}

#[test]
fn missing_config_file_reads_env_only() {
    let dir = tempfile::tempdir().unwrap();
    let s = config::load(&dir.path().join("config.toml"), env(&[("A", "1")])).unwrap();
    assert_eq!(s.get(StrKey::new("A", "")).as_deref(), Some("1"));
}

#[test]
fn whole_old_names_read_under_new_names() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = common::config::legacy::NAMES[0];
    let (section, key) = old.split_once('_').unwrap();
    assert_eq!(new, keys::ANVIL_VISION.name);
    // The Anvil spelling and the old `[harness]` one both read as `[anvil] vision`.
    for section in [section.to_lowercase(), "harness".to_owned()] {
        let text = format!("[{section}]\n{} = false\n", key.to_lowercase());
        let s = load(dir.path(), &text, &[]);
        assert!(!s.bool(keys::ANVIL_VISION), "{text}");
        assert_eq!(s.get(StrKey::new(old, "")), None);
    }
}

/// Anvil rename (owner 2026-11-05): `[harness]` = `[anvil]`, a flat `HARNESS_X` = `ANVIL_X`, read
/// from the file only; env keeps no old name.
#[test]
fn the_old_harness_names_read_as_anvil_from_the_file_only() {
    let dir = tempfile::tempdir().unwrap();
    let s = load(
        dir.path(),
        "HARNESS_PEAK_CONFIRM = false\n[harness]\nmodel = \"m\"\n",
        &[],
    );
    assert_eq!(s.get(keys::ANVIL_MODEL).as_deref(), Some("m"));
    assert!(!s.bool(keys::ANVIL_PEAK_CONFIRM));
    assert_eq!(s.get(StrKey::new("HARNESS_MODEL", "")), None);
    let s = load(dir.path(), "", &[("HARNESS_MODEL", "env")]);
    assert_eq!(
        s.get(keys::ANVIL_MODEL),
        None,
        "an old name in env is ignored"
    );
    let s = load(
        dir.path(),
        "[harness]\nmodel = \"old\"\n[anvil]\nmodel = \"new\"\n",
        &[],
    );
    assert_eq!(s.get(keys::ANVIL_MODEL).as_deref(), Some("new"));
}

#[test]
fn source_display_names_each_origin() {
    assert_eq!(Source::Env.to_string(), "env");
    assert_eq!(Source::Default.to_string(), "default");
    let path = Path::new("some").join("config.toml");
    assert_eq!(
        Source::Config(path.clone()).to_string(),
        path.display().to_string()
    );
}

#[test]
fn settings_debug_names_the_layers_but_never_the_values() {
    let dir = tempfile::tempdir().unwrap();
    let s = load(dir.path(), "TOP_SECRET_PROBE = \"hunter2\"\n", &[]);
    let shown = format!("{s:?}");
    assert!(shown.starts_with("Settings"), "{shown}");
    assert!(shown.contains("layers"), "{shown}");
    assert!(shown.contains("config.toml"), "{shown}");
    assert!(!shown.contains("hunter2"), "{shown}");
    assert!(!shown.contains("TOP_SECRET_PROBE"), "{shown}");

    let missing = config::load(&dir.path().join("none.toml"), env(&[])).unwrap();
    assert!(!format!("{missing:?}").contains("none.toml"));
}

#[test]
fn config_file_is_the_path_load_got_even_when_missing() {
    let dir = tempfile::tempdir().unwrap();
    let s = load(dir.path(), "", &[]);
    assert_eq!(s.config_file(), dir.path().join("config.toml"));
    let absent = dir.path().join("absent.toml");
    let s = config::load(&absent, env(&[])).unwrap();
    assert_eq!(s.config_file(), absent);
}

#[test]
fn file_values_lists_file_entries_only_shadowed_ones_included() {
    let dir = tempfile::tempdir().unwrap();
    let s = load(
        dir.path(),
        "FV_ONE = \"1\"\nFV_TWO = \"2\"\n",
        &[("FV_ONE", "from-env"), ("FV_ENV_ONLY", "e")],
    );
    let mut values: Vec<(&str, &str)> = s.file_values().collect();
    values.sort();
    assert_eq!(values, [("FV_ONE", "1"), ("FV_TWO", "2")]);

    let none = config::load(&dir.path().join("none.toml"), env(&[("FV_ONE", "x")])).unwrap();
    assert_eq!(none.file_values().count(), 0);
}

#[test]
fn invalid_toml_fails_load_with_the_file_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[memory\nport = 2\n").unwrap();
    let err = config::load(&path, env(&[])).unwrap_err();
    assert!(matches!(err, config::ConfigError::Invalid(_)), "{err:?}");
    assert!(err.to_string().contains("config.toml"), "{err}");
}

#[test]
fn unreadable_config_path_is_an_io_error_not_a_missing_file() {
    let dir = tempfile::tempdir().unwrap();
    // A directory in place of the file: read fails, but not with NotFound.
    let err = config::load(dir.path(), env(&[])).unwrap_err();
    match err {
        config::ConfigError::Io { path, source } => {
            assert_eq!(path, dir.path());
            assert_ne!(source.kind(), std::io::ErrorKind::NotFound);
        }
        other => panic!("expected Io, got {other:?}"),
    }
}

#[test]
fn process_env_reads_the_real_environment() {
    let lookup = config::process_env();
    // Cargo sets CARGO_PKG_NAME for every test binary it runs.
    assert_eq!(lookup("CARGO_PKG_NAME").as_deref(), Some("common"));
    assert_eq!(lookup("SAENGHARNESS_COV_PROBE_NEVER_SET"), None);
}
