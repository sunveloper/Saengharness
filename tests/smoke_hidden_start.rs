//! Live smoke S9.44 (docs/smoke-checks.md, docs/lifecycle.md#hidden-start, M9.8 / Open 24): the
//! built exe started in a visible console of its own (`CREATE_NEW_CONSOLE`, as the logon task or
//! an Explorer double-click does; on a Windows Terminal default machine that console is a WT
//! tab, which may flash for a moment) relaunches itself windowless and exits; the relaunched
//! child (`--hidden-relaunch`) boots without relaunching again and stops at the empty token (no
//! Discord login). Proven from the shared log file of a temp data dir.
//! Run: `cargo test --test all smoke_hidden_start:: -- --ignored --nocapture`.

use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};

/// The only inherited env: the agent shell leaks bot settings.
const KEEP: [&str; 4] = ["SYSTEMROOT", "WINDIR", "TEMP", "TMP"];

#[cfg(windows)]
#[test]
#[ignore = "live: real boot of the built exe in a new visible console; run with --ignored"]
fn a_visible_console_start_relaunches_windowless_once() {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let data = dir.path().join("data");
    fs::write(
        &cfg,
        format!(
            "[saengharness]\ndata_dir = '{}'\n[memory]\nport = 1\n",
            data.display()
        ),
    )
    .unwrap();
    let started = Instant::now();
    let status = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(&cfg)
        .env_clear()
        .envs(std::env::vars_os().filter(|(name, _)| {
            KEEP.contains(&name.to_string_lossy().to_ascii_uppercase().as_str())
        }))
        .env("DISCORD_BOT_TOKEN", "")
        .env("SAENGHARNESS_AUTOSTART", "false")
        .env("SAENGHARNESS_ERROR_WEBHOOK_URL", "")
        .creation_flags(CREATE_NEW_CONSOLE)
        .status()
        .unwrap();
    println!(
        "--- parent exit {:?} after {} ms",
        status.code(),
        started.elapsed().as_millis()
    );
    let log_path = data.join("logs").join("saengharness.log");
    let deadline = Instant::now() + Duration::from_secs(60);
    let log = loop {
        let log = fs::read_to_string(&log_path).unwrap_or_default();
        if log.contains("relaunched=true") && log.contains("DISCORD_BOT_TOKEN")
            || Instant::now() > deadline
        {
            break log;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    for line in log.lines().filter(|l| {
        l.contains("hidden relaunch")
            || l.contains("DISCORD_BOT_TOKEN")
            || l.contains("boot: start")
    }) {
        println!("{}", &line[..line.len().min(220)]);
    }
    println!("--- {} ms total", started.elapsed().as_millis());
    assert_eq!(status.code(), Some(0), "the visible-console parent exits 0");
    assert!(
        log.contains("boot: hidden relaunch started; this console exits"),
        "{log}"
    );
    assert!(
        log.contains("boot: hidden relaunch skipped") && log.contains("relaunched=true"),
        "the child never relaunches again: {log}"
    );
    assert!(
        log.contains("DISCORD_BOT_TOKEN"),
        "the child booted on to the token check: {log}"
    );
}
