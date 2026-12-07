//! In-place workspace editor lock (docs/designs/thread-settings.md P1/P4). In place every agent
//! edits the thread's own checkout, so one editing child runs at a time: the `agent` and
//! `send_message` tools take this lock before they start a non-read-only child and its
//! [`EditorGuard`] releases it on every completion path (foreground return, background finish,
//! kill, panic). While it is held the parent's own file-tool writes are refused (`edit.rs`). On
//! release the paths the child changed are excused from the parent's turn-end check
//! (`shell_guard::excuse`). Across threads of the same repo nothing blocks: an advisory file
//! `<git-common-dir>/saengharness/editors.json` names the live editors and never refuses.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::log;
use crate::log::Level;

#[derive(Debug, Clone)]
struct Editor {
    agent: String,
    seq: u64,
    /// The child's task is registered: from then on a holder whose task ended reads free.
    started: bool,
}

/// Holders keyed by the parent's session dir. ponytail: one harness process runs one thread's
/// turn, so a key per session only keeps parallel tests apart.
static EDITORS: Mutex<Option<HashMap<PathBuf, Editor>>> = Mutex::new(None);
static SEQ: AtomicU64 = AtomicU64::new(0);

fn editors() -> MutexGuard<'static, Option<HashMap<PathBuf, Editor>>> {
    EDITORS.lock().unwrap_or_else(|e| e.into_inner())
}

fn live(e: &Editor) -> bool {
    !e.started
        || super::background::global()
            .running_agent(&e.agent)
            .is_some()
}

/// The editing child holding the lock of `session_dir`'s turn; `None` = free. A holder whose
/// task already ended (finished or killed) reads free before its guard drops.
pub fn holder(session_dir: &Path) -> Option<String> {
    let map = editors();
    let e = map.as_ref()?.get(session_dir)?;
    live(e).then(|| e.agent.clone())
}

/// The `[guard: workspace]` refusal of `what` while `holder` edits.
pub fn refusal(what: &str, holder: &str) -> String {
    format!(
        "[BLOCKED] workspace: {what} refused: editor `{holder}` is running in this in-place workspace (one editing sub-agent at a time, and no own file writes while it runs); wait with task_output for it to finish, then call again. {}",
        common::policy::guard_tag(common::policy::GUARD_WORKSPACE)
    )
}

/// Held while an editing child runs; dropping it releases the lock.
pub struct EditorGuard {
    session: PathBuf,
    agent: String,
    seq: u64,
    root: Option<PathBuf>,
    base: Option<String>,
    advisory: Option<PathBuf>,
    notice: Option<String>,
}

impl EditorGuard {
    /// P8: the one-line notice naming live editors of other sessions; `None` = none.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// The tree snapshot taken before the child started (its review and attestation base).
    pub fn base_tree(&self) -> Option<&str> {
        self.base.as_deref()
    }

    /// The child's task is registered: a holder whose task ends reads free from now on.
    pub fn started(&self) {
        if let Some(e) = editors()
            .as_mut()
            .and_then(|m| m.get_mut(&self.session))
            .filter(|e| e.seq == self.seq)
        {
            e.started = true;
        }
    }
}

/// Take the lock for editing child `agent` of the turn in `session_dir` working in `tree`.
/// `Err` = the refusal text (another editor runs).
pub fn take(session_dir: &Path, tree: &Path, agent: &str) -> Result<EditorGuard, String> {
    let seq = SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let since = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    {
        let mut map = editors();
        let map = map.get_or_insert_with(HashMap::new);
        if let Some(held) = map.get(session_dir).filter(|e| live(e)) {
            log(
                Level::Info,
                "workspace: second editor refused",
                json!({"op": "workspace.editor_lock", "action": "refused", "agent": agent, "holder": held.agent}),
            );
            return Err(refusal(&format!("starting editor `{agent}`"), &held.agent));
        }
        map.insert(
            session_dir.to_path_buf(),
            Editor {
                agent: agent.to_owned(),
                seq,
                started: false,
            },
        );
    }
    let root = crate::shell_guard::git_out(tree, &["rev-parse", "--show-toplevel"])
        .ok() // silent-ok: not a git tree = nothing to excuse, no advisory file
        .filter(|t| !t.is_empty())
        .map(PathBuf::from);
    // `snapshot_tree` logs its own ERROR; no base = the release excuses nothing.
    let base = root
        .as_deref()
        .and_then(|r| common::process::snapshot_tree(r).ok());
    let advisory = root.as_deref().and_then(advisory_path);
    let mut notice = None;
    if let Some(path) = &advisory {
        let row = Row {
            thread: session_dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(), // silent-ok: a root session dir has no name
            session: session_dir.display().to_string(),
            agent: agent.to_owned(),
            pid: std::process::id(),
            since,
        };
        advisory_update(path, |rows| {
            notice = others_notice(rows, &row.session);
            rows.push(row);
        });
    }
    log(
        Level::Info,
        "workspace: editor lock taken",
        json!({"op": "workspace.editor_lock", "action": "take", "agent": agent, "base": base}),
    );
    Ok(EditorGuard {
        session: session_dir.to_path_buf(),
        agent: agent.to_owned(),
        seq,
        root,
        base,
        advisory,
        notice,
    })
}

/// P4/P8: the notice naming `rows` (already live) of sessions other than `session`; never a
/// refusal.
fn others_notice(rows: &[Row], session: &str) -> Option<String> {
    let others: Vec<String> = rows
        .iter()
        .filter(|r| r.session != session)
        .map(|r| format!("{} (thread {}, since {})", r.agent, r.thread, r.since))
        .collect();
    log(
        Level::Info,
        "workspace: other live editors",
        json!({"op": "workspace.editors_notice", "others": others.len()}),
    );
    (!others.is_empty()).then(|| {
        format!(
            "Other live editors on this checkout: {}. They may change files you touch: check git status before and after.",
            others.join(", ")
        )
    })
}

impl Drop for EditorGuard {
    fn drop(&mut self) {
        if let (Some(root), Some(base)) = (&self.root, &self.base) {
            excuse_changes(root, base, &self.agent);
        }
        if let Some(map) = editors().as_mut()
            && map.get(&self.session).is_some_and(|e| e.seq == self.seq)
        {
            map.remove(&self.session);
        }
        if let Some(path) = &self.advisory {
            let session = self.session.display().to_string();
            advisory_update(path, |rows| {
                rows.retain(|r| !(r.session == session && r.agent == self.agent));
            });
        }
        log(
            Level::Info,
            "workspace: editor lock released",
            json!({"op": "workspace.editor_lock", "action": "release", "agent": self.agent}),
        );
    }
}

/// P1: the paths the child changed since `base` are excused from the parent's turn-end check.
fn excuse_changes(root: &Path, base: &str, agent: &str) {
    let now = match common::process::snapshot_tree(root) {
        Ok(t) => t,
        Err(error) => {
            log(
                Level::Error,
                "workspace: child changes not excused",
                json!({"op": "workspace.excuse", "agent": agent, "root": root.display().to_string(), "error": error, "next": "the parent's turn end judges them"}),
            );
            return;
        }
    };
    match crate::shell_guard::git_out(root, &["diff", "--name-only", "--no-renames", base, &now]) {
        Ok(out) => {
            let paths: Vec<String> = out
                .lines()
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect();
            crate::shell_guard::excuse(root, &paths);
            log(
                Level::Info,
                "workspace: child changes excused",
                json!({"op": "workspace.excuse", "agent": agent, "paths": paths.len()}),
            );
        }
        Err(error) => log(
            Level::Error,
            "workspace: child changes not excused",
            json!({"op": "workspace.excuse", "agent": agent, "root": root.display().to_string(), "base": base, "error": error, "next": "the parent's turn end judges them"}),
        ),
    }
}

/// One live editor of the advisory file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub thread: String,
    pub session: String,
    pub agent: String,
    pub pid: u32,
    pub since: String,
}

/// `<git-common-dir>/saengharness/editors.json` of the repo at `tree`; `None` = not a repo.
pub fn advisory_path(tree: &Path) -> Option<PathBuf> {
    let common = crate::shell_guard::git_out(tree, &["rev-parse", "--git-common-dir"])
        .ok() // silent-ok: not a repo = no advisory file
        .filter(|c| !c.is_empty())?;
    Some(tree.join(common).join("saengharness").join("editors.json"))
}

/// The rows of `path` whose pid still runs. A missing file = none; an unreadable one is logged.
/// ponytail: pid liveness from a Windows process census; elsewhere (no census) every row is kept,
/// and a reused pid reads live.
pub fn live_rows(path: &Path) -> Vec<Row> {
    let census = common::process::process_snapshot();
    let alive = |pid: u32| census.is_empty() || census.iter().any(|e| e.pid == pid);
    read_rows(path)
        .into_iter()
        .filter(|r| alive(r.pid))
        .collect()
}

fn read_rows(path: &Path) -> Vec<Row> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            log(
                Level::Error,
                "workspace: advisory file unreadable",
                json!({"op": "workspace.advisory", "path": path.display().to_string(), "error": e.to_string(), "next": "spawn continues, no other editors named"}),
            );
            return Vec::new();
        }
    };
    serde_json::from_str(&text).unwrap_or_else(|e| {
        log(
            Level::Error,
            "workspace: advisory file corrupt",
            json!({"op": "workspace.advisory", "path": path.display().to_string(), "error": e.to_string(), "next": "rewritten from live rows"}),
        );
        Vec::new()
    })
}

/// Live rows of `path`, `change`d, written back. Never refuses: an IO error is logged.
/// ponytail: read-modify-write without a file lock; two threads racing lose a row at worst.
fn advisory_update(path: &Path, change: impl FnOnce(&mut Vec<Row>)) {
    let mut rows = live_rows(path);
    change(&mut rows);
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            let text = serde_json::to_vec_pretty(&rows).map_err(std::io::Error::other)?;
            std::fs::write(path, text)
        });
    if let Err(e) = written {
        log(
            Level::Error,
            "workspace: advisory file not written",
            json!({"op": "workspace.advisory", "path": path.display().to_string(), "error": e.to_string(), "next": "spawn continues, notice omits other editors"}),
        );
    }
}
