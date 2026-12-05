//! agy quota (5h / weekly) from the CLI's own headless `agy -p /usage --output-format json`.
//! Doc: `docs/agy.md` (quota), design `docs/designs/agy-usage.md` (Part 1).
//!
//! `/usage` is passed as ONE argument of an argument list, never a shell string: Git Bash/MSYS
//! rewrites a bare `/usage` to a path and the CLI then bills it as a prompt. A billed answer
//! (`num_turns > 0` or a non-empty `conversation_id`) is discarded and stops probing.

use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::claude::usage::{Limits, Resets};
use common::process::{ConsoleMode, JobObject, Program, ProgramInputs, SpawnSpec, std_command};
use serde_json::Value;

/// Hard wall for one probe.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// Set once a probe was billed as a prompt; no later probe runs in this process.
pub static BILLED_STOP: AtomicBool = AtomicBool::new(false);

/// What one `/usage` answer is.
#[derive(Debug, Clone, PartialEq)]
pub enum Parsed {
    Quota(Limits),
    /// The CLI took `/usage` as a prompt (billed).
    Billed,
    /// Not the recorded shape.
    Unknown,
}

/// Parse the stdout of `agy -p /usage --output-format json`. `third_party` = the thread's model
/// is Claude/GPT (the `3p-` bucket group), else the `gemini-` group, else the first group with a
/// 5h or weekly bucket.
pub fn parse(body: &str, third_party: bool) -> Parsed {
    let Ok(root) = serde_json::from_str::<Value>(body) else {
        return Parsed::Unknown;
    };
    let turns = root.get("num_turns").and_then(Value::as_i64).unwrap_or(0);
    let conversation = root
        .get("conversation_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    if turns > 0 || !conversation.is_empty() {
        return Parsed::Billed;
    }
    let command = root.get("command");
    let ok = root.get("status").and_then(Value::as_str) == Some("SUCCESS")
        && command.and_then(|c| c.get("name")).and_then(Value::as_str) == Some("usage");
    let Some(groups) = ok
        .then(|| command?.get("data")?.get("groups")?.as_array())
        .flatten()
    else {
        return Parsed::Unknown;
    };
    let has_prefix = |g: &Value, prefix: &str| buckets(g).any(|b| id_of(b).starts_with(prefix));
    let has_window = |g: &Value| buckets(g).any(|b| window_of(b).is_some());
    let group = third_party
        .then(|| groups.iter().find(|g| has_prefix(g, "3p-")))
        .flatten()
        .or_else(|| groups.iter().find(|g| has_prefix(g, "gemini-")))
        .or_else(|| groups.iter().find(|g| has_window(g)));
    let Some(group) = group else {
        return Parsed::Unknown;
    };
    let five = binding(group, "5h");
    let week = binding(group, "weekly");
    if five.is_none() && week.is_none() {
        return Parsed::Unknown;
    }
    Parsed::Quota(Limits {
        five_hour: five.map(|b| b.0),
        seven_day: week.map(|b| b.0),
        resets: Resets {
            five_hour: five.and_then(|b| b.1),
            seven_day: week.and_then(|b| b.1),
            month: None,
        },
        ..Limits::default()
    })
}

fn buckets(group: &Value) -> impl Iterator<Item = &Value> {
    group
        .get("buckets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn id_of(bucket: &Value) -> &str {
    bucket.get("id").and_then(Value::as_str).unwrap_or("")
}

fn window_of(bucket: &Value) -> Option<&str> {
    bucket
        .get("window")
        .and_then(Value::as_str)
        .filter(|w| matches!(*w, "5h" | "weekly"))
}

/// The most-used enabled bucket of `window`: (used percent, reset unix seconds).
fn binding(group: &Value, window: &str) -> Option<(i64, Option<i64>)> {
    buckets(group)
        .filter(|b| window_of(b) == Some(window))
        .filter(|b| b.get("disabled").and_then(Value::as_bool) != Some(true))
        .filter_map(|b| {
            let remaining = b.get("remaining_fraction")?.as_f64()?;
            let used = (100.0 - remaining * 100.0).round().clamp(0.0, 100.0) as i64;
            // An untouched bucket reports the unix epoch: no reset.
            let reset = b
                .get("reset_time")
                .and_then(Value::as_str)
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.timestamp())
                .filter(|t| *t > 0);
            Some((used, reset))
        })
        .max_by_key(|(used, _)| *used)
}

/// Whether a thread's agy model is a Claude/GPT one (the `3p-` quota group).
pub fn is_third_party(model: Option<&str>) -> bool {
    model.is_some_and(|m| {
        let m = m.to_ascii_lowercase();
        m.contains("claude") || m.contains("gpt")
    })
}

/// [`probe_with`] with the production stop flag and timeout.
pub fn probe(cmd: &Path, third_party: bool) -> Option<Limits> {
    probe_with(cmd, third_party, PROBE_TIMEOUT, &BILLED_STOP)
}

/// Run `<cmd> -p /usage --output-format json ...` and parse it. `None` on any failure (each
/// logged with `op=agy.usage`); a billed answer sets `stop`.
pub fn probe_with(
    cmd: &Path,
    third_party: bool,
    timeout: Duration,
    stop: &AtomicBool,
) -> Option<Limits> {
    if stop.load(Ordering::Relaxed) {
        tracing::info!(
            op = "agy.usage",
            outcome = "stopped",
            "agy: usage probe skipped"
        );
        return None;
    }
    let started = Instant::now();
    let inputs = ProgramInputs {
        agy_command: Some(cmd.to_string_lossy().into_owned()),
        ..ProgramInputs::default()
    };
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let args = [
        "-p",
        "/usage",
        "--output-format",
        "json",
        "--print-timeout",
        "20s",
        "--log-file",
        null,
    ];
    let spec = SpawnSpec {
        program: &Program::Agy,
        inputs: &inputs,
        args: args.iter().map(Into::into).collect(),
        cwd: None,
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let mut command = match std_command(&spec) {
        Ok(c) => c,
        Err(error) => {
            tracing::error!(op = "agy.usage", outcome = "spawn_failed", cmd = %cmd.display(), %error, "agy: usage probe");
            return None;
        }
    };
    command
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(error) => {
            tracing::error!(op = "agy.usage", outcome = "spawn_failed", cmd = %cmd.display(), %error, kind = ?error.kind(), "agy: usage probe");
            return None;
        }
    };
    let job = JobObject::new();
    job.assign(child.id());
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let deadline = started + timeout;
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status.code().unwrap_or(-1)),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            _ => break None,
        }
    };
    let ms = started.elapsed().as_millis() as u64;
    let Some(code) = code else {
        if !common::process::kill_process_tree(child.id())
            && let Err(error) = child.kill()
        {
            tracing::warn!(op = "agy.usage", %error, "agy: usage probe kill fallback failed");
        }
        // silent-ok: reaping a killed child; the timeout is logged below
        let _ = child.wait();
        drop(job);
        tracing::error!(
            op = "agy.usage",
            outcome = "timeout",
            ms,
            timeout_s = timeout.as_secs(),
            "agy: usage probe"
        );
        return None;
    };
    let out = out.join().unwrap_or_default();
    let err = err.join().unwrap_or_default();
    if code != 0 {
        tracing::error!(op = "agy.usage", outcome = "nonzero_exit", exit = code, ms, stderr = %redacted_tail(&err), "agy: usage probe");
        return None;
    }
    match parse(&out, third_party) {
        Parsed::Quota(limits) => {
            tracing::info!(op = "agy.usage", outcome = "ok", five_hour = ?limits.five_hour, seven_day = ?limits.seven_day, ms, "agy: usage probe");
            Some(limits)
        }
        Parsed::Billed => {
            stop.store(true, Ordering::Relaxed);
            tracing::error!(
                op = "agy.usage",
                outcome = "billed_prompt",
                ms,
                "agy: /usage was billed as a prompt; probing stopped"
            );
            None
        }
        Parsed::Unknown => {
            let keys: Vec<String> = serde_json::from_str::<Value>(&out)
                .ok()
                .and_then(|v| v.as_object().map(|o| o.keys().cloned().collect()))
                .unwrap_or_default();
            tracing::warn!(op = "agy.usage", outcome = "unparsed", keys = ?keys, ms, "agy: usage probe");
            None
        }
    }
}

fn drain<R: Read + Send + 'static>(r: Option<R>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut r) = r
            && let Err(error) = r.read_to_end(&mut bytes)
        {
            tracing::warn!(op = "agy.usage", %error, len = bytes.len(), "agy: usage output read failed");
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// Last 200 chars of stderr with every word holding `@` (an e-mail) dropped.
fn redacted_tail(text: &str) -> String {
    let clean = text
        .split_whitespace()
        .map(|w| if w.contains('@') { "<redacted>" } else { w })
        .collect::<Vec<_>>()
        .join(" ");
    let skip = clean.chars().count().saturating_sub(200);
    clean.chars().skip(skip).collect()
}
