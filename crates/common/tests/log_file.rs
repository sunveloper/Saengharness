//! Log file tests: location, override, line format and library targets. Each test logs through its own subscriber, the
//! thread default, into a temp dir: no test writes the repo root.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use chrono::{Days, Local, NaiveDate};
use common::log::{self, KEEP_DAYS, LOG_FILE, MAX_BYTES};
use common::redact::SharedRedactor;
use regex::Regex;
use tracing::Level;

/// Runs `body` with a fresh log in `dir` as the thread default; returns the log file's text.
fn logged(dir: &Path, redactor: SharedRedactor, body: impl FnOnce()) -> String {
    let (subscriber, _guard) = log::subscriber(dir, Level::INFO, redactor, None).unwrap();
    tracing::subscriber::with_default(subscriber, body);
    fs::read_to_string(dir.join(LOG_FILE)).unwrap()
}

#[test]
fn pytest_run_does_not_log_to_repo_root() {
    // The caller names the directory, so a test run leaves the package dir (the test's cwd) and the workspace root alone.
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let roots = [package.join(LOG_FILE), package.join("../..").join(LOG_FILE)];
    let size = |path: &Path| fs::metadata(path).ok().map(|meta| meta.len());
    let before = roots.each_ref().map(|path| size(path));
    let dir = tempfile::tempdir().unwrap();
    let text = logged(dir.path(), SharedRedactor::default(), || {
        tracing::warn!("probe-line");
    });
    assert!(text.contains("probe-line"), "{text}");
    assert_eq!(roots.each_ref().map(|path| size(path)), before);
}

#[test]
fn override_redirects_the_log() {
    // The logs dir is a parameter (the log-file setting); a missing one is created.
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("tmp").join("x");
    let text = logged(&logs, SharedRedactor::default(), || {
        tracing::warn!("probe-line");
    });
    assert!(text.contains("probe-line"), "{text}");
}

#[test]
fn line_format_follows_logging_setup() {
    // `[%(asctime)s] [%(levelname)s] %(message)s`, standard level names; fields follow, then the
    // origin stamp (`pid`, `src`, `at`, `thread`) from `log::origin`.
    let dir = tempfile::tempdir().unwrap();
    let text = logged(dir.path(), SharedRedactor::default(), || {
        tracing::warn!(target: "saengharness", job = 7, "slow stage");
    });
    let line =
        Regex::new(r"^\[\d{4}-\d\d-\d\d \d\d:\d\d:\d\d,\d{3}\] \[WARNING\] slow stage job=7 pid=\d+ src=bot at=\S+@\S*log_file\.rs:\d+ thread=\S+\n$")
            .unwrap();
    assert!(line.is_match(&text), "{text:?}");
}

#[test]
fn discord_library_warnings_reach_the_log_file() {
    // Every library target (such as `discord`)
    // reaches the file at WARNING; the app's own crates log at the chosen level.
    let dir = tempfile::tempdir().unwrap();
    let text = logged(dir.path(), SharedRedactor::default(), || {
        tracing::warn!(target: "serenity::gateway", "heartbeat ack late");
        tracing::info!(target: "serenity::gateway", "shard resumed");
        tracing::info!(target: "saengharness::bot", "bot ready");
        tracing::debug!(target: "saengharness::bot", "below the level");
    });
    assert!(text.contains("[WARNING] heartbeat ack late"), "{text}");
    assert!(!text.contains("shard resumed"), "{text}");
    assert!(text.contains("[INFO] bot ready"), "{text}");
    assert!(!text.contains("below the level"), "{text}");
}

#[test]
fn the_log_level_setting_picks_what_reaches_the_file() {
    // `[saengharness] log_level` (owner 2026-11-06): "debug" writes the app's DEBUG lines, "warn"
    // drops INFO; blank or unknown text is no level (boot keeps the default and warns).
    assert_eq!(log::parse_level(" Debug "), Some(Level::DEBUG));
    assert_eq!(log::parse_level("info"), Some(Level::INFO));
    assert_eq!(log::parse_level("warning"), Some(Level::WARN));
    assert_eq!(log::parse_level("error"), Some(Level::ERROR));
    assert_eq!(log::parse_level(""), None);
    assert_eq!(log::parse_level("loud"), None);
    let dir = tempfile::tempdir().unwrap();
    let (subscriber, _guard) =
        log::subscriber(dir.path(), Level::DEBUG, SharedRedactor::default(), None).unwrap();
    tracing::subscriber::with_default(subscriber, || {
        tracing::debug!(target: "bot::x", "app detail");
        tracing::debug!(target: "reqwest::x", "library detail");
    });
    let text = fs::read_to_string(dir.path().join(LOG_FILE)).unwrap();
    assert!(text.contains("[DEBUG] app detail"), "{text}");
    assert!(!text.contains("library detail"), "{text}");
}

#[test]
fn every_line_is_redacted() {
    let redactor = SharedRedactor::default();
    redactor.add_value("hunter2hunter2hunter2");
    let dir = tempfile::tempdir().unwrap();
    let text = logged(dir.path(), redactor, || {
        tracing::warn!(target: "common", "login with hunter2hunter2hunter2");
        tracing::warn!(target: "common", token = "hunter2hunter2hunter2", "a field carries it");
        tracing::error!(
            target: "common",
            trace = "frame one\nframe hunter2hunter2hunter2",
            "a trace carries it"
        );
        tracing::warn!(target: "common", "bad key sk-abcdefghijklmnopqrstuvwxyz012345");
    });
    assert!(!text.contains("hunter2"), "{text}");
    assert!(!text.contains("sk-abcdef"), "{text}");
    assert!(text.contains("[redacted:env]"), "{text}");
    assert!(text.contains("[redacted:openai-key]"), "{text}");
    // The trace goes on the lines after its entry, like a traceback.
    assert!(
        text.contains(" thread=log_file::every_line_is_redacted\nframe one\n"),
        "{text}"
    );
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

fn archive(dir: &Path, suffix: impl std::fmt::Display) -> PathBuf {
    dir.join(format!("{LOG_FILE}.{suffix}"))
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn size_cap_rolls_into_dated_archives_in_order() {
    // Owner 2026-11-05: daily files, each still capped at 10 MiB. Over the cap the base moves to
    // `saengharness.log.<today>`, then `.<today>.1`, ...; nothing is dropped within the keep days.
    assert_eq!(MAX_BYTES, 10 * 1024 * 1024);
    let dir = tempfile::tempdir().unwrap();
    let pad = "x".repeat(500_000);
    logged(dir.path(), SharedRedactor::default(), || {
        for entry in 0..50 {
            tracing::warn!("entry {entry:03} {pad}");
        }
    });
    let day = today();
    assert!(
        archive(dir.path(), day).is_file(),
        "{:?}",
        names(dir.path())
    );
    assert!(archive(dir.path(), format!("{day}.1")).is_file());
    let mut entries = Vec::new();
    for path in log::read::rotated(&dir.path().join(LOG_FILE)) {
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            (text.len() as u64) < MAX_BYTES,
            "{path:?}: {} bytes",
            text.len()
        );
        for line in text.lines() {
            let number = line.split("entry ").nth(1).unwrap();
            entries.push(number[..3].parse::<u32>().unwrap());
        }
    }
    // Oldest file first, every entry once, in order.
    assert_eq!(entries, (0..50).collect::<Vec<_>>());
}

#[test]
fn a_base_file_from_an_earlier_day_rolls_over_on_the_first_write() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join(LOG_FILE);
    fs::write(&base, "[2000-01-01 00:00:00,000] [INFO] yesterday line\n").unwrap();
    let yesterday = SystemTime::now() - Duration::from_secs(86_400);
    fs::File::options()
        .write(true)
        .open(&base)
        .unwrap()
        .set_modified(yesterday)
        .unwrap();
    let text = logged(dir.path(), SharedRedactor::default(), || {
        tracing::warn!("today line");
    });
    assert!(
        text.contains("today line") && !text.contains("yesterday line"),
        "{text}"
    );
    let day = today().checked_sub_days(Days::new(1)).unwrap();
    let old = fs::read_to_string(archive(dir.path(), day)).unwrap();
    assert!(old.contains("yesterday line"), "{old}");
}

#[test]
fn archives_older_than_the_keep_days_are_deleted() {
    // Owner 2026-11-05: keep the last 3 days (today and the 2 before), delete the rest. Old
    // numbered backups (`.1`..`.3`, before the daily files) go by their mtime.
    assert_eq!(KEEP_DAYS, 3);
    let dir = tempfile::tempdir().unwrap();
    let day = |n: u64| today().checked_sub_days(Days::new(n)).unwrap();
    for name in [
        day(0).to_string(),
        day(2).to_string(),
        format!("{}.1", day(2)),
        day(3).to_string(),
        format!("{}.4", day(9)),
        "1".into(),
        "2".into(),
    ] {
        fs::write(archive(dir.path(), name), "x\n").unwrap();
    }
    fs::write(dir.path().join("other.txt"), "x\n").unwrap();
    let old = SystemTime::now() - Duration::from_secs(4 * 86_400);
    fs::File::options()
        .write(true)
        .open(archive(dir.path(), 2))
        .unwrap()
        .set_modified(old)
        .unwrap();
    assert_eq!(log::prune(dir.path(), today()), 3);
    let mut want = vec![
        format!("{LOG_FILE}.1"),
        format!("{LOG_FILE}.{}", day(0)),
        format!("{LOG_FILE}.{}", day(2)),
        format!("{LOG_FILE}.{}.1", day(2)),
        "other.txt".into(),
    ];
    want.sort();
    assert_eq!(names(dir.path()), want);
    // Opening the bot's log prunes too.
    fs::write(archive(dir.path(), day(5)), "x\n").unwrap();
    logged(dir.path(), SharedRedactor::default(), || {});
    assert!(!archive(dir.path(), day(5)).exists());
}

#[test]
fn replayed_boot_events_keep_their_original_call_site() {
    // Boot events are captured before the log file exists and replayed after `init`; the line
    // must name where the event was logged, not `common::log` (the replay site).
    let (_, early) = log::capture(|| {
        tracing::warn!("early boot event");
    });
    let site = format!("log_file.rs:{}", line!() - 2);
    let dir = tempfile::tempdir().unwrap();
    let text = logged(dir.path(), SharedRedactor::default(), || log::replay(early));
    assert!(text.contains("[WARNING] early boot event pid="), "{text}");
    assert!(text.contains(&site), "want {site} in {text}");
    assert!(!text.contains("at=common::log"), "{text}");
    assert!(!text.contains("origin_at"), "{text}");
}
