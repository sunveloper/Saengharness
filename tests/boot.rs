//! Bare `saengharness` boot: settings, redaction, error webhook, then the log file
//! (docs/logging.md "Boot wiring"). Events logged while the settings load, before the log file
//! exists, reach it redacted.

use std::fs;
use std::process::Command;

/// The only inherited env: the host process may name the main channel.
const KEEP: [&str; 4] = ["SYSTEMROOT", "WINDIR", "TEMP", "TMP"];

#[test]
fn settings_load_events_reach_the_log_file_redacted() {
    // The dir name doubles as a secret value: it shows up in the old-name warning's path.
    let dir = tempfile::Builder::new()
        .prefix("boot-secret-")
        .tempdir()
        .unwrap();
    let secret = dir.path().file_name().unwrap().to_str().unwrap().to_owned();
    let cfg = dir.path().join("config.toml");
    let data = dir.path().join("data");
    fs::write(
        &cfg,
        format!(
            "harness.port = 1\n[saengharness]\ndata_dir = '{}'\n",
            data.display()
        ),
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(&cfg)
        .env_clear()
        .envs(std::env::vars_os().filter(|(name, _)| {
            KEEP.contains(&name.to_string_lossy().to_ascii_uppercase().as_str())
        }))
        // Env "" beats every file layer: repair copies an embedded token into the temp config.
        .env("DISCORD_BOT_TOKEN", "")
        // Default on: never register this test exe as the logon task.
        .env("SAENGHARNESS_AUTOSTART", "false")
        .env("DISCORD_CHANNEL_ID", "")
        .env("SAENGHARNESS_ERROR_WEBHOOK_URL", "")
        .env("SAENGHARNESS_BOOT_TEST_TOKEN", &secret)
        .output()
        .unwrap();
    // Boot goes on to the bot, which stops at the empty token: never a Discord login.
    assert!(!out.status.success(), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("error: DISCORD_BOT_TOKEN is not set in the environment or config.toml."),
        "{stderr}"
    );

    let log = fs::read_to_string(data.join("logs").join("saengharness.log")).unwrap();
    assert!(
        log.lines()
            .any(|line| line.contains("] [INFO] config: repaired ") && line.contains(" added=")),
        "{log}"
    );
    // The warning's path names the dir, so the env secret is redacted out of it.
    assert!(
        log.lines().any(|line| line.contains("] [WARNING] ")
            && line.contains("[redacted:env]")
            && line.contains("config: old name read as new")
            && line.contains("new=ANVIL_PORT")),
        "{log}"
    );
    assert!(!log.contains(&secret), "{log}");
    // The replayed event keeps the call site it was logged at (the config repair), not the
    // replay in `common::log`.
    let repaired = log
        .lines()
        .find(|line| line.contains("] [INFO] config: repaired "))
        .unwrap();
    assert!(
        repaired.contains(" src=bot at=common::config"),
        "{repaired}"
    );
    assert!(!repaired.contains("at=common::log"), "{repaired}");
}
