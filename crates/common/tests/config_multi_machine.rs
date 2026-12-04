//! Multi-machine config layers. The per-machine
//! `config.local.toml` is no longer read: only `config.toml` is read; a leftover local file is ignored
//! everywhere (`config_bootstrap`, `config_migrate`).

use std::path::Path;

use common::config::keys;
use common::config::{self, Source};

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

fn no_env(_: &str) -> Option<String> {
    None
}

#[test]
fn a_leftover_local_file_is_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("config.toml");
    write(&base, "DISCORD_CHANNEL_ID = \"1\"\n");
    write(
        &dir.path().join("config.local.toml"),
        "DISCORD_CHANNEL_ID = \n",
    );
    let settings = config::load(&base, no_env).unwrap();
    assert_eq!(settings.get(keys::DISCORD_CHANNEL_ID).as_deref(), Some("1"));
    assert_eq!(
        settings.source(keys::DISCORD_CHANNEL_ID),
        Source::Config(base)
    );
}
