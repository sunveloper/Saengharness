//! The bot's per-turn facts for an orchestrator thread (ROADMAP M7 7c, docs/orchestrator.md#phase):
//! `<session dir>/orchestrator/turn.json`. The bot is the only writer (`bot::orchestrator::phase`:
//! the phase moves on the owner's turn and on the design gate, which are bot-side); the harness
//! reads it into the Notebook `task` (`harness::tools::notebook::load`). One schema for both
//! sides: the harness's `TaskInfo` is this type. The `agent_state` class covers the file, so a
//! file tool never writes it and a child never reads it.
//!
//! O.M7d: the other direction, `<session dir>/orchestrator/handover.json` ([`Handover`]), is
//! written by the harness (`notebook {action: "handover"}`) and read by the bot after the turn,
//! which then closes the task (`handover` -> `idle`) and [`archive`]s both files under
//! `orchestrator/history/`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

const DIR: &str = "orchestrator";
const FILE: &str = "turn.json";
const HANDOVER_FILE: &str = "handover.json";
const NOTEBOOK_FILE: &str = "notebook.json";
const REPOS_FILE: &str = "repos.json";
const HISTORY_DIR: &str = "history";

/// `<session_dir>/orchestrator/notebook.json` (the harness's Notebook, `tools::notebook::file`).
pub fn notebook_path(session_dir: &Path) -> PathBuf {
    session_dir.join(DIR).join(NOTEBOOK_FILE)
}

/// `<session_dir>/orchestrator/repos.json` (the harness's `add_repo` registration).
pub fn repos_path(session_dir: &Path) -> PathBuf {
    session_dir.join(DIR).join(REPOS_FILE)
}

/// The files one task leaves, archived by the bot when the task closes: (path, history label).
pub fn task_files(session_dir: &Path) -> [(PathBuf, &'static str); 3] {
    [
        (handover_path(session_dir), "handover"),
        (notebook_path(session_dir), "notebook"),
        (repos_path(session_dir), "repos"),
    ]
}

/// The thread's task as the bot holds it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Task {
    pub title: String,
    /// `idle` | `intake` | `design` | `implementing` | `handover` (`bot::orchestrator::phase::Phase`).
    pub phase: String,
    /// Repo-relative path of the design doc the gate named; "" = none.
    pub design_doc: String,
    /// `HEAD` when the owner approved the design; "" = not approved yet.
    pub base_sha: String,
    /// The task's integration worktree (docs/orchestrator.md#phase); "" = the thread's repo.
    pub work_dir: String,
    /// The integration branch checked out in `work_dir`; "" = none.
    pub work_branch: String,
}

/// The task's integration branch as it stands now (docs/designs/repo-branch-rules.md D2): the
/// current branch of `work_dir` when it is a named branch other than main/master and the recorded
/// branch no longer exists (the orchestrator renamed it for a repo hook), else the recorded
/// `work_branch` (no dir, gone dir, detached, on main, switched to another branch while the
/// recorded one still exists, git failure). Never written back to `turn.json`: the live tree is
/// the truth.
pub fn live_work_branch(task: &Task) -> String {
    if task.work_dir.is_empty() || task.work_branch.is_empty() {
        return task.work_branch.clone();
    }
    let opts = crate::process::GitOpts {
        scrub_env: true,
        timeout: Some(std::time::Duration::from_secs(30)),
        ..Default::default()
    };
    let live = match crate::process::git_text(
        Path::new(&task.work_dir),
        &["rev-parse", "--abbrev-ref", "HEAD"],
        &opts,
    ) {
        Ok(live) => live,
        Err(error) => {
            tracing::warn!(op = "orchestrator.branch_renamed", dir = %task.work_dir, recorded = %task.work_branch, error = %error.trim(), next = "recorded name used", "orchestrator: integration branch not read");
            return task.work_branch.clone();
        }
    };
    if live.is_empty() || live == "HEAD" || ["main", "master"].contains(&live.as_str()) {
        return task.work_branch.clone();
    }
    if live == task.work_branch {
        return live;
    }
    // A switch, not a rename: the recorded branch still exists, so it stays the integration branch.
    let recorded = format!("refs/heads/{}", task.work_branch);
    if crate::process::git_text(
        Path::new(&task.work_dir),
        &["rev-parse", "--verify", "--quiet", &recorded],
        &opts,
    )
    .is_ok()
    {
        return task.work_branch.clone();
    }
    tracing::info!(op = "orchestrator.branch_renamed", old = %task.work_branch, new = %live, dir = %task.work_dir, "orchestrator: integration branch renamed; live name used");
    live
}

/// `<session_dir>/orchestrator/turn.json`.
pub fn path(session_dir: &Path) -> PathBuf {
    session_dir.join(DIR).join(FILE)
}

/// The stored task; `None` = no file. An unreadable or corrupt file is logged and reads `None`.
pub fn read(session_dir: &Path) -> Option<Task> {
    let path = path(session_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            tracing::error!(op = "orchestrator_turn.read", path = %path.display(), %error, next = "no task", "orchestrator: turn file unreadable");
            return None;
        }
    };
    match serde_json::from_str(&text) {
        Ok(task) => Some(task),
        Err(error) => {
            tracing::error!(op = "orchestrator_turn.read", path = %path.display(), %error, next = "no task; the next write replaces it", "orchestrator: turn file corrupt");
            None
        }
    }
}

/// Atomic write (temp + rename, the Notebook's pattern).
pub fn write(session_dir: &Path, task: &Task) -> std::io::Result<()> {
    write_json(&path(session_dir), task)
}

fn write_json(path: &Path, value: &impl Serialize) -> std::io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!(
        "json.tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let text = serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?;
    let written = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp); // silent-ok: best-effort temp cleanup; the write error is returned
    }
    written
}

/// The orchestrator's handover of a finished task (O.M7d, ROADMAP §State machines `handover`):
/// written by the harness's `notebook {action: "handover"}` once every item is merged or closed
/// and the drift review passed; the bot reads it after the turn and closes the task.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Handover {
    pub ts: String,
    pub title: String,
    pub design_doc: String,
    pub base_sha: String,
    /// The orchestrator branch's `HEAD` at handover (`base_sha..head` is what the drift review read).
    pub head: String,
    /// One `<id> <status>` per Notebook item.
    pub items: Vec<String>,
    /// The drift review's verdict (`pass`), or the override reason when there was none.
    pub drift: String,
    /// `<id>: <override_reason>` of every item accepted without a reviewer pass.
    pub overrides: Vec<String>,
    /// The integration branch the task worked on; "" = none.
    pub branch: String,
    /// Did the work reach main: `merged` | `merged_unpushed` (merged into local main, push failed) | `owner` (the owner merges) | `failed` | `-` (no branch).
    pub main: String,
    /// One `<dir> <branch>: <reason>` per worktree a cleanup kept (`common::worktree_gc`); an
    /// older file without the field reads empty.
    pub leftovers: Vec<String>,
}

/// `<session_dir>/orchestrator/handover.json`.
pub fn handover_path(session_dir: &Path) -> PathBuf {
    session_dir.join(DIR).join(HANDOVER_FILE)
}

/// The stored handover; `None` = none. Unreadable or corrupt: logged, `None`.
pub fn read_handover(session_dir: &Path) -> Option<Handover> {
    let path = handover_path(session_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            tracing::error!(op = "orchestrator_turn.read_handover", path = %path.display(), %error, next = "no handover", "orchestrator: handover file unreadable");
            return None;
        }
    };
    match serde_json::from_str(&text) {
        Ok(h) => Some(h),
        Err(error) => {
            tracing::error!(op = "orchestrator_turn.read_handover", path = %path.display(), %error, next = "no handover; task stays open", "orchestrator: handover file corrupt");
            None
        }
    }
}

/// Atomic write of the handover record (the harness side).
pub fn write_handover(session_dir: &Path, handover: &Handover) -> std::io::Result<()> {
    write_json(&handover_path(session_dir), handover)
}

/// Move `file` to `<session_dir>/orchestrator/history/<utc stamp>-<label>.json`. `Ok(None)` =
/// no such file (nothing to move).
pub fn archive(session_dir: &Path, file: &Path, label: &str) -> std::io::Result<Option<PathBuf>> {
    if !file.exists() {
        return Ok(None);
    }
    let dir = session_dir.join(DIR).join(HISTORY_DIR);
    std::fs::create_dir_all(&dir)?;
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.3fZ");
    let to = dir.join(format!("{stamp}-{label}.json"));
    std::fs::rename(file, &to)?;
    Ok(Some(to))
}
