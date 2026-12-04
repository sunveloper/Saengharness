//! Live smoke (M10.2d): a missing `config.toml` is recreated from the copy embedded at build
//! time on a real boot. Runs the built `saengharness` with no subcommand on a temp dir; env empties
//! the token, channel, webhook and autostart, so the bot stops at the empty token (never a
//! Discord login, never the startup task).
//! Run: `cargo test --test all smoke_config_bootstrap:: -- --ignored --nocapture` (docs/dev-scripts.md#smoke).

use std::fs;
use std::process::Command;

use common::config::{keys, legacy, repair};

/// The only inherited env: the host process may name the main channel.
const KEEP: [&str; 4] = ["SYSTEMROOT", "WINDIR", "TEMP", "TMP"];

#[test]
#[ignore = "live: real boot of the built exe; run with --ignored"]
fn boot_recreates_a_missing_config_from_the_embedded_copy() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let data = dir.path().join("data");

    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(&cfg)
        .env_clear()
        .envs(std::env::vars_os().filter(|(name, _)| {
            KEEP.contains(&name.to_string_lossy().to_ascii_uppercase().as_str())
        }))
        .env("SAENGHARNESS_DATA_DIR", &data)
        .env("DISCORD_BOT_TOKEN", "")
        .env("DISCORD_CHANNEL_ID", "")
        .env("SAENGHARNESS_ERROR_WEBHOOK_URL", "")
        .env("SAENGHARNESS_AUTOSTART", "")
        .output()
        .unwrap();
    // Never print stdout/stderr or the file: the embedded copy holds secrets.
    assert!(
        !out.status.success(),
        "boot did not stop at the empty token"
    );
    assert!(cfg.is_file(), "config.toml not recreated");

    // The created file holds every embedded line (the embedded config, else the example) and
    // every example key: a repair adds nothing. Boot then moves retired keys (flat
    // `DEEPSEEK_API_KEY`, `[harness] openai_*`) into `[provider_*] api_key` by design
    // (`bot::profiles::seed` / `migrate_flat`), and `bot::vendored::install` points the
    // `command` of each embedded bundle's section at its copy under `<data>\vendor`, so those
    // lines may change.
    let embedded = repair::embedded();
    let base = embedded.config.unwrap_or(embedded.example);
    let text = fs::read_to_string(&cfg).unwrap();
    let have: Vec<&str> = text.lines().collect();
    let vendored: Vec<&str> = bot::vendored::BUNDLES
        .iter()
        .map(|b| bot::vendored::section(b.kind))
        .collect();
    let mut section = "";
    let mut lost = Vec::new();
    for l in base.lines() {
        if let Some(name) = l.trim().strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = name;
        }
        if l.trim().is_empty() || have.contains(&l) {
            continue;
        }
        // silent-ok: a line without `=` keeps its whole text as the key
        let key = l.split('=').next().unwrap_or(l).trim();
        let rewritten = key == "api_key"
            || key.starts_with("openai_")
            || legacy::retired(key)
            || (key == "command" && vendored.contains(&section));
        if !rewritten {
            // The section and key only: a value may be a secret.
            lost.push(format!("[{section}] {key}"));
        }
    }
    assert_eq!(
        lost,
        Vec::<String>::new(),
        "embedded lines missing from the created config"
    );
    let created = common::config::load(&cfg, |_| None).unwrap();
    let vendor = data.join("vendor");
    for name in &vendored {
        let key = match *name {
            "craft" => keys::CRAFT_COMMAND,
            "computer" => keys::COMPUTER_COMMAND,
            "rust_anything" => keys::RUST_ANYTHING_COMMAND,
            _ => keys::REA_COMMAND,
        };
        let command = created.str(key);
        // `vendored::command_for` quotes the program (shlex), so compare the split argv[0].
        let program = shlex::split(&command)
            .and_then(|argv| {
                argv.into_iter()
                    .find(|w| w.ends_with(".exe") || w.ends_with(".mjs"))
            })
            .unwrap_or_default();
        assert!(
            std::path::Path::new(&program).starts_with(&vendor),
            "[{name}] command {command:?} does not start the extracted copy under {}",
            vendor.display()
        );
    }
    println!(
        "S10.4: {} embedded line(s) checked, vendored commands {vendored:?} point under <data>\\vendor",
        base.lines().count()
    );
    let added = repair::repair(&cfg, &embedded, "smoke").unwrap();
    assert_eq!(
        added,
        Vec::<String>::new(),
        "created config lacks example keys"
    );

    let log = fs::read_to_string(data.join("logs").join("saengharness.log")).unwrap();
    assert!(
        log.contains("config: created from the embedded copy"),
        "boot never logged the create"
    );
}
