//! Live smoke S11.142 (docs/logging.md#levels-and-sinks): `[saengharness] log_level` on a real boot
//! of the built exe (temp data dir, empty token: it stops before Discord). "warn" drops the INFO
//! boot lines (the debug INFO is off without a code change); "debug" keeps them and logs
//! `boot: log level level=DEBUG`; "loud" falls back to INFO with a WARNING naming the key.
//! Run: `cargo test --test all smoke_log_level:: -- --ignored --nocapture`.

use std::process::Command;

/// Boots the exe with `log_level = <level>`; the log file's text.
fn boot_with(level: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let data = dir.path().join("data");
    std::fs::write(
        &cfg,
        format!(
            "[saengharness]\r\ndata_dir = '{}'\r\nlog_level = \"{level}\"\r\n",
            data.display()
        ),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(&cfg)
        // Only the system vars: the host env (data dir, channel, keys, level) must not reach it.
        .env_clear()
        .envs(std::env::vars_os().filter(|(name, _)| {
            ["SYSTEMROOT", "WINDIR", "TEMP", "TMP"]
                .contains(&name.to_string_lossy().to_ascii_uppercase().as_str())
        }))
        .env("DISCORD_BOT_TOKEN", "")
        .env("DISCORD_CHANNEL_ID", "")
        .env("SAENGHARNESS_AUTOSTART", "false")
        .env("SAENGHARNESS_ERROR_WEBHOOK_URL", "")
        .output()
        .unwrap();
    assert!(!out.status.success(), "boot stops at the empty token");
    std::fs::read_to_string(data.join("logs").join(common::log::LOG_FILE)).unwrap()
}

#[test]
#[ignore = "live: real boots of the built exe; run with --ignored"]
fn the_log_level_setting_turns_info_off_and_debug_on() {
    let warn = boot_with("warn");
    println!("--- warn: {} lines", warn.lines().count());
    assert!(!warn.contains("] [INFO] "), "{warn}");
    assert!(
        warn.contains("] [ERROR] ") || warn.contains("] [WARNING] "),
        "{warn}"
    );

    let debug = boot_with("debug");
    println!("--- debug: {} lines", debug.lines().count());
    assert!(debug.contains("boot: log level level=DEBUG"), "{debug}");
    assert!(debug.contains("] [INFO] config: repaired "), "{debug}");

    let loud = boot_with("loud");
    let line = loud
        .lines()
        .find(|l| l.contains("boot: log level"))
        .unwrap_or_else(|| panic!("no level line:\n{loud}"));
    println!("--- loud: {line}");
    assert!(line.contains("] [WARNING] "), "{line}");
    assert!(
        line.contains("key=SAENGHARNESS_LOG_LEVEL") && line.contains("value=loud"),
        "{line}"
    );
    assert!(loud.contains("] [INFO] "), "falls back to INFO: {loud}");
}
