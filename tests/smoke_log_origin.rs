//! Live smoke (docs/logging.md#origin-stamp): the built `saengharness` exe runs as a tool
//! subprocess (`mcp memory`) with `SAENGHARNESS_LOGS_DIR` set; every line it writes to the real
//! `saengharness.log` carries a timestamp, a level, the child's own pid, `src=tool` and an
//! `at=<module>@<file>:<line>` call site.
//! Also `boot_events_keep_their_original_call_site`: a real boot of the exe replays its early
//! config events with the original `at=`.
//! Run: `cargo test --test all -- --ignored --exact smoke_log_origin::tool_lines_carry_the_origin_stamp`.

use std::io::Write;
use std::process::{Command, Stdio};

#[test]
#[ignore = "live: runs the built exe as a real tool subprocess; run with --ignored"]
fn tool_lines_carry_the_origin_stamp() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    let mut child = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args(["mcp", "memory"])
        .env(common::log::LOGS_DIR_ENV, &logs)
        .env_remove("SAENGHARNESS_CONFIG")
        .env_remove(bot::mcp_memory::URL_ENV)
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn saengharness mcp memory");
    let pid = child.id();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n")
        .unwrap();
    child.wait_with_output().unwrap();
    let log = std::fs::read_to_string(logs.join(common::log::LOG_FILE)).expect("log file");
    let stamp = format!(" pid={pid} src=tool at=");
    let line = log
        .lines()
        .find(|line| line.contains(&stamp))
        .unwrap_or_else(|| {
            panic!(
                "no stamped line for pid {pid}:
{log}"
            )
        });
    // `[YYYY-MM-DD HH:MM:SS,mmm] [LEVEL] ...`, call site `<module>@<file>:<line>`.
    assert!(
        line.starts_with('[') && line.as_bytes()[24] == b']',
        "{line}"
    );
    assert!(line.contains("] ["), "{line}");
    let at = line.split(" at=").nth(1).unwrap();
    assert!(at.contains('@') && at.contains(".rs:"), "{line}");
}

#[test]
#[ignore = "live: real boot of the built exe; run with --ignored"]
fn boot_events_keep_their_original_call_site() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let data = dir.path().join("data");
    std::fs::write(
        &cfg,
        format!(
            "[saengharness]
data_dir = '{}'
",
            data.display()
        ),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(&cfg)
        // Only the system vars: the host env (data dir, channel, keys) must not reach the boot.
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
    let log = std::fs::read_to_string(data.join("logs").join(common::log::LOG_FILE)).unwrap();
    let line = log
        .lines()
        .find(|line| line.contains("config: repaired "))
        .unwrap_or_else(|| {
            panic!(
                "no replayed config line:
{log}"
            )
        });
    assert!(line.contains(" src=bot at=common::config"), "{line}");
    assert!(!line.contains("at=common::log"), "{line}");
}
