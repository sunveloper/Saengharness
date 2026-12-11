// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Session store: one `<session-dir>/<id>.json` [`RunState`] per session id, written atomically.
//! The file format is ours.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use common::llm::Message;
use serde::{Deserialize, Serialize};

/// What one turn ended with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Output {
    /// The last assistant text (may be empty).
    Text { text: String },
    /// The run ended in an error; history up to it is kept.
    Error {
        message: String,
        /// `"auth"` when the provider rejected the API key (docs/designs/llm-auth-expired.md D2).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<String>,
    },
    /// The pre-call file guard stopped the orchestrator's turn (exit 5,
    /// docs/orchestrator.md#guard-engine); `message` = the one-line summary.
    PolicyViolation { message: String },
}

/// Persisted session: full chat history (system prompt excluded) plus the last turn's output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunState {
    pub messages: Vec<Message>,
    pub output: Output,
    /// System prompt template built at the session's first turn, date placeholder kept
    /// (docs/harness.md#system-prompt), headed by [`tag_system`]'s agent line; empty = build a new
    /// one, a tag naming another agent = rebuild for the turn's agent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub system: String,
    /// Unix ms the turn ended (or was snapshotted); the next turn's prompt-cache gap starts here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
}

/// Head line of [`RunState::system`] naming the agent the template was built for.
/// ponytail: kept inside `system`, not a new field, so every `RunState { .. }` literal stays valid;
/// upgrade to a `system_agent` field when those literals move to a constructor.
const AGENT_TAG: (&str, &str) = ("<!-- harness agent: ", " -->\n");

/// `template` tagged with the agent it was built for (stored as [`RunState::system`]).
pub fn tag_system(agent: &str, template: &str) -> String {
    format!("{}{agent}{}{template}", AGENT_TAG.0, AGENT_TAG.1)
}

/// `(agent, template)` of a stored [`RunState::system`]; `None` agent = untagged (a file from
/// before the tag), the whole text is the template.
pub fn split_system(system: &str) -> (Option<&str>, &str) {
    system
        .strip_prefix(AGENT_TAG.0)
        .and_then(|rest| rest.split_once(AGENT_TAG.1))
        .map_or((None, system), |(agent, template)| (Some(agent), template))
}

/// `<dir>/<id>.json`; `id` must have passed [`check_id`].
pub fn file_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

/// Session id rule `^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$`: safe as a file name everywhere.
pub fn check_id(id: &str) -> Result<(), String> {
    let mut chars = id.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphanumeric());
    let rest_ok = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if first_ok && rest_ok && id.len() <= 100 {
        return Ok(());
    }
    Err(format!(
        "Invalid --session-id \"{id}\": use only letters, digits, '.', '_' and '-' (start with a letter or digit, max 100 chars)."
    ))
}

/// Load the session; `Ok(None)` when the file does not exist. `Err` is the corruption message
/// (exit 3); the file is left untouched.
pub fn load(path: &Path) -> Result<Option<RunState>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "Session file {} could not be read: {e}.",
                path.display()
            ));
        }
    };
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
        format!(
            "Session file {} is corrupted (invalid JSON): {e}. Use --force-new to discard it and start over.",
            path.display()
        )
    })?;
    serde_json::from_value(value).map(Some).map_err(|_| {
        format!(
            "Session file {} is corrupted (not a valid RunState). Use --force-new to discard it and start over.",
            path.display()
        )
    })
}

/// Atomic save: write `<file>.tmp-<pid>-<n>` then rename over the file; the temp file is removed
/// on failure, so a crash never leaves a half-written session.
pub fn save(path: &Path, state: &RunState) -> io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(
        ".tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let tmp = PathBuf::from(tmp);
    let json = serde_json::to_vec_pretty(state).map_err(io::Error::other)?;
    let written = std::fs::write(&tmp, json).and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp); // silent-ok: best-effort temp cleanup; the write error is returned to the caller
    }
    written
}
