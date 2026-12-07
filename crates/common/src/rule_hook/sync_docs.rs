//! Sync docs (owner 2026-12-03, docs/sync-docs.md): `!sync-docs` or the post-turn `Sync docs`
//! button records the sync point in [`STATE_NAME`] (thread session dir) and starts a turn with
//! [`PROMPT`]. The automatic commit/merge/push guard was removed 2026-12-07; older state files
//! with its extra fields still parse (serde ignores unknown fields).

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::git;

/// The owner's text, sent verbatim (English: it goes to a backend LLM).
pub const PROMPT: &str = "Review our entire session from start to finish and update all relevant project documentation with everything useful we learned and built. Follow these steps:\nInspect existing documentation files first so you update the right places instead of creating duplicate docs.\nCapture key takeaways from this session: new features/architecture changes, key technical decisions (and why), bugs encountered with their root causes and fixes (troubleshooting/gotchas), and any new setup, commands, or configuration steps.\nKeep updates concise and actionable, and remove or update any existing documentation that is now outdated due to our changes.\nProvide a brief summary of which files were updated and what knowledge was added.";

/// Per-thread state file in the session dir (next to `rule_hook.json`).
pub const STATE_NAME: &str = "sync_docs.json";

/// `sync_docs.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// A sync happened in this thread (`!sync-docs` or the button).
    #[serde(default)]
    pub synced: bool,
    /// Repo HEAD at the last sync; "" = no repo or no commit.
    #[serde(default)]
    pub sync_head: String,
}

pub fn load(path: &Path) -> Result<State, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

pub fn save(path: &Path, state: &State) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string(state).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| e.to_string())
}

/// `!sync-docs` / the button: the sync point moves to now (HEAD of `repo`). Best effort: a
/// failed write logs WARN and the sync turn still starts.
pub fn mark_synced(path: &Path, repo: Option<&str>) {
    let sync_head = repo
        .map(Path::new)
        .filter(|r| r.is_dir())
        .map(|r| git(&["rev-parse", "HEAD"], r).trim().to_string())
        .unwrap_or_default(); // silent-ok: no repo bound = empty sync_head by design
    let state = State {
        synced: true,
        sync_head,
    };
    match save(path, &state) {
        Ok(()) => tracing::info!(
            op = "sync_docs.manual",
            path = %path.display(),
            sync_head = %state.sync_head,
            "sync-docs: synced"
        ),
        Err(error) => tracing::warn!(
            op = "sync_docs.state",
            path = %path.display(),
            %error,
            next = "sync turn still starts",
            "sync-docs: state not written"
        ),
    }
}
