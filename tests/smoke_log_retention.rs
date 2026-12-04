//! Live smoke (docs/logging.md#log-file): a real boot of the built exe on a temp data dir whose
//! `logs/` holds a 5-day-old archive, a yesterday archive and a base file last written
//! yesterday. After boot: the old archive is gone, yesterday's stays, the base rolled over into
//! `saengharness.log.<yesterday>.1` and today's lines start a fresh base.
//! Run: `cargo test --test all -- --ignored --exact smoke_log_retention::boot_keeps_three_days_of_logs`.

use std::fs;
use std::process::Command;
use std::time::{Duration, SystemTime};

use chrono::{Days, Local};

const KEEP: [&str; 4] = ["SYSTEMROOT", "WINDIR", "TEMP", "TMP"];

#[test]
#[ignore = "live: boots the built exe; run with --ignored"]
fn boot_keeps_three_days_of_logs() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = dir.path().join("config.toml");
    let data = dir.path().join("data");
    let logs = data.join("logs");
    fs::create_dir_all(&logs).unwrap();
    let day = |n: u64| {
        Local::now()
            .date_naive()
            .checked_sub_days(Days::new(n))
            .unwrap()
    };
    let old = logs.join(format!("saengharness.log.{}", day(5)));
    let kept = logs.join(format!("saengharness.log.{}", day(1)));
    let base = logs.join("saengharness.log");
    fs::write(&old, "old\n").unwrap();
    fs::write(&kept, "kept\n").unwrap();
    fs::write(&base, "[2000-01-01 00:00:00,000] [INFO] yesterday base\n").unwrap();
    fs::File::options()
        .write(true)
        .open(&base)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(86_400))
        .unwrap();
    fs::write(
        &cfg,
        format!("[saengharness]\ndata_dir = '{}'\n", data.display()),
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("--config")
        .arg(&cfg)
        .env_clear()
        .envs(std::env::vars_os().filter(|(name, _)| {
            KEEP.contains(&name.to_string_lossy().to_ascii_uppercase().as_str())
        }))
        .env("DISCORD_BOT_TOKEN", "")
        .env("SAENGHARNESS_AUTOSTART", "false")
        .env("DISCORD_CHANNEL_ID", "")
        .env("SAENGHARNESS_ERROR_WEBHOOK_URL", "")
        .output()
        .unwrap();
    // Boot stops at the empty token, after the logger is up: never a Discord login.
    assert!(!out.status.success(), "{out:?}");

    let mut names: Vec<String> = fs::read_dir(&logs)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    eprintln!("logs after boot: {names:?}");
    assert!(!old.exists(), "{names:?}");
    assert_eq!(fs::read_to_string(&kept).unwrap(), "kept\n");
    let rolled = logs.join(format!("saengharness.log.{}.1", day(1)));
    assert!(
        fs::read_to_string(&rolled)
            .unwrap()
            .contains("yesterday base"),
        "{names:?}"
    );
    let today = fs::read_to_string(&base).unwrap();
    assert!(!today.contains("yesterday base"), "{today}");
    assert!(today.contains("] [INFO] config: repaired "), "{today}");
}
