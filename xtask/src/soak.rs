//! `cargo xtask soak`: per-day ERROR, panic and restart counts from the installed bot's logs, in
//! the TODO.md soak day-log shape (owner 2026-11-06).
//! Usage: cargo xtask soak [--dir <logs dir>]   (default `%LOCALAPPDATA%\Saengharness\logs`)
//! Output: `soak: <dir> (<n> files, <first> .. <last>)`, then per day
//! `- <date>[ (from HH:MM)]: errors N, panics N, restarts N (<HH:MM reason>, ...)` and
//! `  <count>x <ERROR message>` lines; exit 0. No log file: exit 2. docs/dev-scripts.md#soak.

use crate::{install, util};
use common::log::{LOG_FILE, read};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

pub fn run(_root: &Path, args: &[String]) -> Result<i32, String> {
    let mut dir = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--dir" => dir = Some(PathBuf::from(util::value(&mut it, a)?)),
            _ => return Err(format!("unknown option {a:?}")),
        }
    }
    let dir = match dir {
        Some(dir) => dir,
        None => std::env::var_os("LOCALAPPDATA")
            .map(|base| PathBuf::from(base).join(install::DIR_NAME).join("logs"))
            .ok_or("LOCALAPPDATA unset; pass --dir <path>")?,
    };
    let files: Vec<PathBuf> = read::rotated(&dir.join(LOG_FILE))
        .into_iter()
        .filter(|f| f.is_file())
        .collect();
    if files.is_empty() {
        return Err(format!("no {LOG_FILE}* in {}", dir.display()));
    }
    let mut lines = Vec::new();
    for file in &files {
        // Logs are UTF-8 but a torn last write must not stop the count.
        let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
        lines.extend(String::from_utf8_lossy(&bytes).lines().map(str::to_owned));
    }
    let days = tally(lines.iter().map(String::as_str));
    let span = match (days.first_key_value(), days.last_key_value()) {
        (Some((d1, a)), Some((d2, b))) => format!("{d1} {} .. {d2} {}", a.first, b.last),
        _ => "no entries".into(),
    };
    println!("soak: {} ({} files, {span})", dir.display(), files.len());
    for (date, day) in &days {
        print!("{}", render(date, day, days.keys().next() == Some(date)));
    }
    Ok(0)
}

#[derive(Debug, Default, PartialEq)]
pub struct Day {
    pub first: String,
    pub last: String,
    pub errors: usize,
    pub panics: usize,
    /// `HH:MM <reason>` per boot.
    pub restarts: Vec<String>,
    /// ERROR message (text before the first `key=` field) -> count.
    pub messages: BTreeMap<String, usize>,
}

/// `[YYYY-MM-DD HH:MM:SS,mmm] [LEVEL] message` -> (date, HH:MM, level, message); trace lines and
/// anything else -> None.
fn head(line: &str) -> Option<(&str, &str, &str, &str)> {
    let rest = line.strip_prefix('[')?;
    let (stamp, rest) = rest.split_once("] [")?;
    let (level, message) = rest.split_once("] ")?;
    let (date, time) = stamp.split_once(' ')?;
    let ok = date.len() == 10 && date.as_bytes()[4] == b'-' && time.len() >= 5;
    ok.then(|| (date, &time[..5], level, message))
}

/// Message words up to the first `key=value` field.
fn message_text(message: &str) -> String {
    message
        .split(' ')
        .take_while(|w| !w.contains('='))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Counts per day, lines deduplicated (an archive may repeat lines). A boot is
/// `boot: start wait_pid=`; `wait_pid=Some` = a hand-over whose reason is the last
/// `lifecycle: restart reason=` line, `None` = a cold boot (reinstall, manual start, host restart).
pub fn tally<'a>(lines: impl Iterator<Item = &'a str>) -> BTreeMap<String, Day> {
    let mut seen = HashSet::new();
    let mut days: BTreeMap<String, Day> = BTreeMap::new();
    let mut reason: Option<String> = None;
    for line in lines {
        let Some((date, hm, level, message)) = head(line) else {
            continue;
        };
        if !seen.insert(line) {
            continue;
        }
        let day = days.entry(date.to_owned()).or_default();
        if day.first.is_empty() {
            day.first = hm.to_owned();
        }
        day.last = hm.to_owned();
        if level == "ERROR" {
            day.errors += 1;
            *day.messages.entry(message_text(message)).or_default() += 1;
        }
        if message.starts_with("Unhandled exception in thread") || message.contains("panicked at") {
            day.panics += 1;
        }
        if let Some(r) = message.strip_prefix("lifecycle: restart reason=") {
            reason = Some(r.split(" keep_").next().unwrap_or(r).trim().to_owned());
        }
        if let Some(rest) = message.strip_prefix("boot: start wait_pid=") {
            let why = if rest.starts_with("None") {
                "cold boot".to_owned()
            } else {
                let r = reason.take();
                format!("hand-over: {}", r.as_deref().unwrap_or("reason not logged"))
            };
            day.restarts.push(format!("{hm} {why}"));
        }
    }
    days
}

/// One day-log entry; `first` marks the oldest kept day, which may start mid-day.
pub fn render(date: &str, day: &Day, first: bool) -> String {
    let from = if first {
        format!(" (from {})", day.first)
    } else {
        String::new()
    };
    let reasons = if day.restarts.is_empty() {
        String::new()
    } else {
        format!(" ({})", day.restarts.join(", "))
    };
    let mut out = format!(
        "- {date}{from}: errors {}, panics {}, restarts {}{reasons}\n",
        day.errors,
        day.panics,
        day.restarts.len()
    );
    for (message, n) in &day.messages {
        out.push_str(&format!("  {n}x {message}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "\
[2026-11-04 13:19:00,001] [INFO] app: up pid=1
[2026-11-04 20:14:00,001] [ERROR] llm: guard tripped, request aborted metric=x guard=timeout
  trace line [2026-11-04 20:15:00,000] [ERROR] not a head
[2026-11-04 20:16:00,001] [ERROR] llm: guard tripped, request aborted metric=x guard=timeout
[2026-11-04 20:16:00,001] [ERROR] llm: guard tripped, request aborted metric=x guard=timeout
[2026-11-04 22:17:25,313] [INFO] boot: start wait_pid=None wired=true
[2026-11-04 22:17:31,096] [INFO] boot: start purge outcome=ok
[2026-11-05 01:00:00,000] [ERROR] Unhandled exception in thread bot
[2026-11-06 02:21:27,989] [INFO] lifecycle: restart reason=idle 30 min keep_main_channel=true
[2026-11-06 02:21:28,036] [INFO] lifecycle: restart handed over outcome=ok reason=idle 30 min
[2026-11-06 02:21:28,263] [INFO] boot: start wait_pid=Some(11328) wired=true
[2026-11-06 09:57:00,000] [INFO] app: idle
";

    #[test]
    fn counts_errors_panics_and_boots_per_day_with_dedup() {
        let days = tally(LOG.lines());
        assert_eq!(
            days.keys().collect::<Vec<_>>(),
            ["2026-11-04", "2026-11-05", "2026-11-06"]
        );
        let d4 = &days["2026-11-04"];
        assert_eq!((d4.errors, d4.panics), (2, 0), "dup line counted once");
        assert_eq!(d4.restarts, ["22:17 cold boot"], "purge line is no boot");
        assert_eq!(d4.first, "13:19");
        let d5 = &days["2026-11-05"];
        assert_eq!((d5.errors, d5.panics, d5.restarts.len()), (1, 1, 0));
        let d6 = &days["2026-11-06"];
        assert_eq!(d6.restarts, ["02:21 hand-over: idle 30 min"]);
        assert_eq!(d6.last, "09:57");
    }

    #[test]
    fn renders_the_day_log_line_and_grouped_errors() {
        let days = tally(LOG.lines());
        assert_eq!(
            render("2026-11-04", &days["2026-11-04"], true),
            "- 2026-11-04 (from 13:19): errors 2, panics 0, restarts 1 (22:17 cold boot)\n  \
             2x llm: guard tripped, request aborted\n"
        );
        assert_eq!(
            render("2026-11-06", &days["2026-11-06"], false),
            "- 2026-11-06: errors 0, panics 0, restarts 1 (02:21 hand-over: idle 30 min)\n"
        );
    }

    #[test]
    fn a_boot_without_a_restart_line_says_so_and_options_are_checked() {
        let days =
            tally(["[2026-11-06 08:00:00,000] [INFO] boot: start wait_pid=Some(1)"].into_iter());
        assert_eq!(
            days["2026-11-06"].restarts,
            ["08:00 hand-over: reason not logged"]
        );
        assert!(run(Path::new("."), &["--bogus".into()]).is_err());
        let tmp = std::env::temp_dir().join("xtask-soak-empty-dir-test");
        std::fs::create_dir_all(&tmp).unwrap();
        let err = run(Path::new("."), &["--dir".into(), tmp.display().to_string()]).unwrap_err();
        assert!(err.starts_with("no saengharness.log*"), "{err}");
    }

    #[test]
    fn reads_archives_oldest_first_from_a_dir() {
        let tmp = std::env::temp_dir().join(format!("xtask-soak-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            tmp.join("saengharness.log.2026-11-04"),
            "[2026-11-04 10:00:00,000] [ERROR] a x=1\n",
        )
        .unwrap();
        std::fs::write(tmp.join(LOG_FILE), "[2026-11-05 10:00:00,000] [INFO] b\r\n").unwrap();
        let code = run(Path::new("."), &["--dir".into(), tmp.display().to_string()]);
        std::fs::remove_dir_all(&tmp).unwrap();
        assert_eq!(code, Ok(0));
    }
}
