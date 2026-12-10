//! agy backend: argv, stream and transcript parsing, conversation id, stall watch (M3).
//!
//! Pure pieces here; `run::run_turn_cli` spawns `Program::Agy` through `runner::run_cli` with
//! `build_args` + `stdin_line`, ticks `watch::StallWatch::observe` from a run hook, parses with
//! `stream::parse_stream_result` and loops on `after_run` (at most `MAX_ATTEMPTS`).
//! Doc: `docs/agy.md`.

pub mod acp;
pub mod fast;
pub mod fast_update;
pub mod login;
pub mod profile;
pub mod run;
pub mod stream;
pub mod usage;
pub mod watch;

use common::config::Settings;
use common::config::keys;
use serde_json::Value;
use std::io;
use std::path::{Path, PathBuf};

use crate::t;

#[cfg(windows)]
pub const BINARY_NAME: &str = "agy.exe";
#[cfg(not(windows))]
pub const BINARY_NAME: &str = "agy";

/// The backend key before the agy rename (Anvil spec step 2, owner 2026-11-05): read as
/// [`crate::model_resolve::AGY`], never written; the boot backfill rewrites stored rows
/// (`crate::MIGRATIONS`, last step). Keep the alias for at least one release.
pub const OLD_KEY: &str = "gemini";

/// Per-thread file holding the agy conversation id (session dir).
pub const CONVERSATION_FILE: &str = "agy_conversation_id.txt";
/// Runs per turn: the first, plus one retry one effort lower.
pub const MAX_ATTEMPTS: u32 = 2;
/// Env var the child gets with the lounge URL.
pub const LOUNGE_URL_ENV: &str = "SAENGHARNESS_LOUNGE_URL";
/// Lounge entries put in front of the prompt.
pub const LOUNGE_CONTEXT_LIMIT: usize = 10;
/// A rules target starting with this was written by the sync; anything else is backed up once.
pub const GLOBAL_RULES_MARKER: &str = "<!-- PAYLOAD";

/// agy settings read once at boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgySettings {
    /// `AGY_COMMAND`, trimmed; None when unset or blank.
    pub command: Option<String>,
    /// `AGY_TIMEOUT_MS`, default 3 600 000, floor 1000.
    pub timeout_ms: i64,
    /// `SAENGHARNESS_GLOBAL_RULES_SYNC`, default on.
    pub global_rules_sync: bool,
    /// `AGY_ROLLOVER_TURNS`; <= 0 = that trigger off.
    pub rollover_turns: i64,
    /// `AGY_ROLLOVER_TOKENS`; <= 0 = that trigger off.
    pub rollover_tokens: i64,
    /// `AGY_COMPACT_TIMEOUT_MS`, floor 1000.
    pub compact_timeout_ms: i64,
    /// `AGY_AUTO_COMPACT`: compact before an owner turn at the threshold (unattended turns always).
    pub auto_compact: bool,
}

impl AgySettings {
    pub fn from_settings(s: &Settings) -> Self {
        let command = s.str(keys::AGY_COMMAND).trim().to_string();
        Self {
            command: (!command.is_empty()).then_some(command),
            timeout_ms: s.int(keys::AGY_TIMEOUT_MS, 1_000, i64::MAX),
            global_rules_sync: s.bool(keys::SAENGHARNESS_GLOBAL_RULES_SYNC),
            rollover_turns: s.int(keys::AGY_ROLLOVER_TURNS, i64::MIN, i64::MAX),
            rollover_tokens: s.int(keys::AGY_ROLLOVER_TOKENS, i64::MIN, i64::MAX),
            compact_timeout_ms: s.int(keys::AGY_COMPACT_TIMEOUT_MS, 1_000, i64::MAX),
            auto_compact: s.bool(keys::AGY_AUTO_COMPACT),
        }
    }
}

/// Value for `ProgramInputs.agy_command`: `AGY_COMMAND`, else the first existing of
/// `<exe dir>\agy.exe`, `~\AppData\Local\agy\bin\agy.exe`, `~\.local\bin\agy.exe`; None =
/// the spawn layer searches PATH.
pub fn resolve_agy_command(
    configured: Option<&str>,
    exe_dir: Option<&Path>,
    home: Option<&Path>,
) -> Option<String> {
    if let Some(c) = configured.map(str::trim).filter(|c| !c.is_empty()) {
        tracing::info!(reason = "config", path = %c, "agy: command resolved");
        return Some(c.to_string());
    }
    let mut candidates = Vec::new();
    if let Some(dir) = exe_dir {
        candidates.push(dir.join(BINARY_NAME));
    }
    if let Some(h) = home {
        candidates.push(
            h.join("AppData")
                .join("Local")
                .join("agy")
                .join("bin")
                .join(BINARY_NAME),
        );
        candidates.push(h.join(".local").join("bin").join(BINARY_NAME));
    }
    let found = candidates
        .into_iter()
        .find(|p| p.is_file())
        .map(|p| p.display().to_string());
    match &found {
        Some(path) => tracing::info!(reason = "candidate", path = %path, "agy: command resolved"),
        None => tracing::warn!(
            reason = "no candidate file",
            "agy: command falls back to path"
        ),
    }
    found
}

/// `--print-timeout` value: `runner::tool_timeout_ms` (capped at 600 000) / 1000 seconds.
pub fn print_timeout_arg(timeout_ms: i64) -> String {
    let ms = crate::runner::tool_timeout_ms(u64::try_from(timeout_ms).unwrap_or(0));
    format!("{}s", ms / 1000)
}

/// Args after the agy exe. Resume is always `--conversation <id>`, never `--continue` (which
/// takes the newest conversation machine-wide).
pub fn build_args(timeout_ms: i64, flags: &[String], conversation_id: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = [
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--print-timeout",
    ]
    .map(String::from)
    .to_vec();
    args.push(print_timeout_arg(timeout_ms));
    args.push("--dangerously-skip-permissions".into());
    args.extend_from_slice(flags);
    if let Some(id) = conversation_id {
        args.extend(["--conversation".to_string(), id.to_string()]);
    }
    args
}

/// The one stdin line: `{"event":"user","message":{"content":..}}` + `\n`, UTF-8 raw.
pub fn stdin_line(prompt: &str) -> String {
    let mut line = serde_json::json!({"event": "user", "message": {"content": prompt}}).to_string();
    line.push('\n');
    line
}

/// In-prompt block of the last `LOUNGE_CONTEXT_LIMIT` lounge entries; "" when none.
pub fn format_lounge_context(entries: &[Value]) -> String {
    if entries.is_empty() {
        return String::new();
    }
    let field = |e: &Value, keys: &[&str]| {
        keys.iter()
            .filter_map(|k| e.get(*k).and_then(Value::as_str))
            .find(|s| !s.is_empty())
            .map(str::to_string)
    };
    let lines: Vec<String> = entries[entries.len().saturating_sub(LOUNGE_CONTEXT_LIMIT)..]
        .iter()
        .map(|e| {
            let label = field(e, &["label", "agent"]).unwrap_or_else(|| "agy".into());
            // silent-ok: Option lounge field: missing message renders empty
            let msg = field(e, &["message", "msg"]).unwrap_or_default();
            format!("[{label}] {msg}")
        })
        .collect();
    format!(
        "## AI Lounge (recent activity from other agents on this machine — for awareness only, no need to reply to this):\n{}\n\n",
        lines.join("\n")
    )
}

/// Prompt sent to agy: lounge block + prompt (session memory for a new conversation is M4).
pub fn full_prompt(lounge: &[Value], prompt: &str) -> String {
    format_lounge_context(lounge) + prompt
}

pub fn extra_env(lounge_url: &str) -> Vec<(String, String)> {
    vec![(LOUNGE_URL_ENV.to_string(), lounge_url.to_string())]
}

/// Saved conversation id of the thread, or None (missing, blank, unreadable). Tolerates a BOM.
pub fn read_conversation_id(session_dir: &Path) -> Option<String> {
    let path = session_dir.join(CONVERSATION_FILE);
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "agy: conversation read failed");
            return None;
        }
    };
    let id = raw.trim_start_matches('\u{feff}').trim();
    (!id.is_empty()).then(|| id.to_string())
}

/// Write the id, no BOM, no newline.
pub fn save_conversation_id(session_dir: &Path, id: &str) -> io::Result<()> {
    std::fs::write(session_dir.join(CONVERSATION_FILE), id)
}

/// Delete the saved id (next turn starts a fresh conversation); missing file is fine.
pub fn forget_conversation(session_dir: &Path) -> io::Result<()> {
    match std::fs::remove_file(session_dir.join(CONVERSATION_FILE)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// A failed resume bricks every later turn: forget the id when the final text is a Gemini
/// error that mentions "conversation" and the run had an id.
pub fn should_forget_conversation(text: &str, conversation_id: Option<&str>) -> bool {
    text.starts_with(stream::ERROR_PREFIX)
        && conversation_id.is_some_and(|c| !c.is_empty())
        && text.to_lowercase().contains("conversation")
}

/// agy's global rules file: `~/.gemini/GEMINI.md`.
pub fn global_rules_target(home: &Path) -> PathBuf {
    home.join(".gemini").join("GEMINI.md")
}

/// Make `target` hold `payload` + `\n` verbatim (call on a new conversation only). Gate off or
/// empty payload: nothing written, false. Identical file: not rewritten, true. A file not
/// starting with `GLOBAL_RULES_MARKER` is copied to `<name>.bak` once before the overwrite.
/// Write is `<name>.tmp` then rename, UTF-8 without BOM. I/O failure: false (best effort).
pub fn sync_global_rules(enabled: bool, payload: &str, target: &Path) -> bool {
    if !enabled || payload.is_empty() {
        let reason = if enabled { "empty payload" } else { "gate off" };
        tracing::info!(reason, path = %target.display(), "agy: rules sync skipped");
        return false;
    }
    let content = format!("{payload}\n");
    let current = std::fs::read_to_string(target).ok();
    if current.as_deref() == Some(content.as_str()) {
        tracing::info!(path = %target.display(), outcome = "unchanged", "agy: rules sync done");
        return true;
    }
    let with_suffix = |suffix: &str| {
        // silent-ok: Option file_name: target without a file name gets an empty base for the suffix name
        let mut name = target.file_name().unwrap_or_default().to_os_string();
        name.push(suffix);
        target.with_file_name(name)
    };
    let write = || -> io::Result<()> {
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)?;
        }
        if let Some(cur) = &current
            && !cur.trim_start().starts_with(GLOBAL_RULES_MARKER)
        {
            let backup = with_suffix(".bak");
            if !backup.exists() {
                std::fs::copy(target, &backup)?;
                tracing::warn!(
                    path = %target.display(),
                    backup = %backup.display(),
                    reason = "not written by the sync",
                    "agy: rules file backed up"
                );
            }
        }
        let tmp = with_suffix(".tmp");
        std::fs::write(&tmp, &content)?;
        std::fs::rename(&tmp, target)
    };
    match write() {
        Ok(()) => {
            tracing::info!(path = %target.display(), len = content.len(), outcome = "written", "agy: rules sync done");
            true
        }
        Err(e) => {
            tracing::warn!(path = %target.display(), error = %e, "agy: rules sync failed");
            false
        }
    }
}

/// What the runner does after one agy run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AfterRun {
    /// No stall verdict: use the parsed reply.
    Done,
    /// Stall watch delivered the transcript reply.
    Deliver(String),
    /// Run again (same conversation) with these flags; the badge names the lowered effort.
    Retry { flags: Vec<String>, badge: String },
    /// Give up with this reply.
    Fail(String),
}

fn flag_value<'a>(flags: &'a [String], name: &str) -> Option<&'a str> {
    let i = flags.iter().position(|f| f == name)?;
    flags.get(i + 1).map(String::as_str)
}

/// Decision after run `attempt` (0-based) given the stall verdict and the flags it ran with.
/// A `Retry` verdict lowers the effort one rung on the first attempt only; no lower rung, or
/// the retry stalled again, is `⚠️ Gemini error: {detail}`.
pub fn after_run(verdict: Option<&watch::Verdict>, attempt: u32, flags: &[String]) -> AfterRun {
    let detail = match verdict {
        None => return AfterRun::Done,
        Some(watch::Verdict::Deliver(text)) => return AfterRun::Deliver(text.clone()),
        Some(watch::Verdict::Retry(detail)) => detail,
    };
    let fail = || AfterRun::Fail(format!("{} {detail}", stream::ERROR_PREFIX));
    if attempt + 1 >= MAX_ATTEMPTS {
        return fail();
    }
    let model = flag_value(flags, "--model");
    let effort = flag_value(flags, "--effort").unwrap_or("");
    let Some(lower) = profile::lower_effort(model, effort) else {
        return fail();
    };
    let mut new_flags = flags.to_vec();
    if let Some(i) = new_flags.iter().position(|f| f == "--effort") {
        new_flags[i + 1] = lower.to_string();
    }
    AfterRun::Retry {
        flags: new_flags,
        badge: t!(
            th: format!(
                "{}·{lower} (ลด effort จาก {effort} หลัง error)",
                profile::model_label(model)
            ),
            en: format!(
                "{}·{lower} (effort lowered from {effort} after an error)",
                profile::model_label(model)
            )
        ),
    }
}
