//! Tree watch: tells a backend which repo files changed outside
//! its thread since its last turn. Turn end saves a [`Snapshot`] (HEAD + sha1 of every changed or
//! untracked file) in the `tree_snapshot` row of the thread; the next turn start snapshots again
//! and appends [`external_change_block`] for every path that differs. Content hashes: a
//! touched-but-identical file never shows. Any git failure = no block. Doc: `docs/sloppy-guard.md`.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use sha1_smol::Sha1;

use crate::sloppy_guard::run_git;

/// One row per thread.
pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS tree_snapshot (
    channel_id INTEGER PRIMARY KEY,
    head TEXT NOT NULL,
    files TEXT NOT NULL,
    saved_at REAL NOT NULL
);";
pub const MAX_LISTED_FILES: usize = 20;
const DELETED: &str = "deleted";

/// HEAD plus `{path: sha1 hex | "deleted"}` for the changed and untracked files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub head: String,
    pub files: BTreeMap<String, String>,
}

/// `git status --porcelain=v1 --untracked-files=all` hashed; None for an empty path or anything
/// `git rev-parse HEAD` fails on. A rename keeps its new path; a missing file is "deleted";
/// directories are skipped.
pub fn take_snapshot(repo: &Path) -> Option<Snapshot> {
    if repo.as_os_str().is_empty() {
        return None;
    }
    let head = run_git(repo, &["rev-parse", "HEAD"]).trim().to_owned();
    if head.is_empty() {
        return None;
    }
    let mut files = BTreeMap::new();
    let status = run_git(repo, &["status", "--porcelain=v1", "--untracked-files=all"]);
    for line in status.lines() {
        let Some(path) = line.get(3..).filter(|p| !p.is_empty()) else {
            continue;
        };
        let path = path.split_once(" -> ").map_or(path, |(_, new)| new);
        let path = path.trim().trim_matches('"');
        if path.is_empty() {
            continue;
        }
        let full = repo.join(path);
        if full.is_dir() {
            continue;
        }
        let digest = std::fs::read(&full)
            .map(|bytes| Sha1::from(bytes).digest().to_string())
            .unwrap_or_else(|_| DELETED.to_owned());
        files.insert(path.to_owned(), digest);
    }
    Some(Snapshot { head, files })
}

/// Sorted unique paths that differ between two snapshots: `git diff --name-only` across a HEAD
/// move, plus every file whose digest differs.
pub fn changed_paths(
    before: Option<&Snapshot>,
    after: Option<&Snapshot>,
    repo: &Path,
) -> Vec<String> {
    let (Some(before), Some(after)) = (before, after) else {
        return Vec::new();
    };
    let mut found = BTreeSet::new();
    if before.head != after.head {
        let diff = run_git(repo, &["diff", "--name-only", &before.head, &after.head]);
        found.extend(
            diff.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_owned),
        );
    }
    for path in before.files.keys().chain(after.files.keys()) {
        if before.files.get(path) != after.files.get(path) {
            found.insert(path.clone());
        }
    }
    found.into_iter().collect()
}

/// The prompt block listing what changed outside the thread, `max_files` paths then a count.
pub fn external_change_block(paths: &[String], max_files: usize) -> String {
    if paths.is_empty() {
        return String::new();
    }
    let mut lines = vec![
        "[Changed outside this thread since your last turn]".to_owned(),
        "These files were changed by the owner or another agent after your previous reply. \
         Treat the current on-disk content as intended: re-read before editing and do not \
         revert these changes."
            .to_owned(),
    ];
    lines.extend(paths.iter().take(max_files).map(|p| format!("- {p}")));
    if paths.len() > max_files {
        lines.push(format!("- ... and {} more", paths.len() - max_files));
    }
    lines.join("\n")
}

fn live_repo(repo: Option<&str>) -> Option<&Path> {
    repo.filter(|r| !r.is_empty())
        .map(Path::new)
        .filter(|p| p.is_dir())
}

/// `prompt` plus the external-change block against `saved` (this thread's last turn-end
/// snapshot), or `prompt` unchanged: no repo dir, no saved snapshot, no git, no change.
pub fn inject_external_changes(
    prompt: &str,
    repo: Option<&str>,
    saved: Option<&Snapshot>,
) -> String {
    let (Some(repo), Some(saved)) = (live_repo(repo), saved) else {
        return prompt.to_owned();
    };
    let paths = changed_paths(Some(saved), take_snapshot(repo).as_ref(), repo);
    if paths.is_empty() {
        tracing::info!(path = %repo.display(), outcome = "skipped", reason = "no external change", "tree-watch: checked");
        return prompt.to_owned();
    }
    tracing::info!(path = %repo.display(), count = paths.len(), "tree-watch: external changes injected");
    format!(
        "{prompt}\n\n{}",
        external_change_block(&paths, MAX_LISTED_FILES)
    )
}

/// The turn-end snapshot to save; None without a repo dir or outside git.
pub fn turn_end_snapshot(repo: Option<&str>) -> Option<Snapshot> {
    take_snapshot(live_repo(repo)?)
}

/// Upsert the thread's snapshot row.
pub fn save(db: &Connection, channel: u64, snap: &Snapshot, now: f64) -> rusqlite::Result<()> {
    let files = serde_json::to_string(&snap.files).unwrap_or_else(|_| "{}".to_owned());
    db.execute(
        "INSERT INTO tree_snapshot (channel_id, head, files, saved_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(channel_id) DO UPDATE SET head = ?2, files = ?3, saved_at = ?4",
        params![channel as i64, snap.head, files, now],
    )?;
    Ok(())
}

/// The thread's saved snapshot; None when absent or its `files` JSON is not `{str: str}`.
pub fn load(db: &Connection, channel: u64) -> Option<Snapshot> {
    let (head, files): (String, String) = db
        .query_row(
            "SELECT head, files FROM tree_snapshot WHERE channel_id = ?1",
            params![channel as i64],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()
        .flatten()?;
    let files = serde_json::from_str(&files)
        .inspect_err(|e| tracing::warn!(channel, error = %e, reason = "snapshot ignored", "tree-watch: saved snapshot unreadable"))
        .ok()?;
    Some(Snapshot { head, files })
}
