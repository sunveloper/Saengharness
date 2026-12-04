//! Safe removal of merged worktrees (docs/designs/worktree-lifecycle.md#safety-rule-one-function-every-caller).
//! One remove function, [`try_remove`], for every caller (harness children, bot integration tree),
//! plus the shared helpers: the main worktree, the `<repo>-wt` root, the Notebook agent rows, the
//! live references of every session and the orphan sweep. Never `--force`, never `branch -D`: a
//! worktree that is dirty, unmerged or still referenced is kept and the reason returned.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::orchestrator_turn;
use crate::process::{GitOpts, git_text};

/// Env switch: `0` = automatic cleanup off (every candidate is kept as `cleanup off`).
pub const CLEANUP_ENV: &str = "SAENGHARNESS_WORKTREE_CLEANUP";

/// Cleanup is on unless [`CLEANUP_ENV`] is `0`.
pub fn cleanup_on() -> bool {
    std::env::var(CLEANUP_ENV).map_or(true, |v| v.trim() != "0") // silent-ok: unset = on
}

fn git_in(dir: &Path, args: &[&str]) -> Result<String, String> {
    let opts = GitOpts {
        scrub_env: true,
        timeout: Some(Duration::from_secs(60)),
        ..Default::default()
    };
    git_text(dir, args, &opts)
}

/// The `error:`/`fatal:` line of a git error, else its last non-hint line, for a short
/// `git: <tail>` reason.
fn tail(error: &str) -> String {
    let lines: Vec<&str> = error.lines().map(str::trim).collect();
    lines
        .iter()
        .find(|l| l.starts_with("error:") || l.starts_with("fatal:"))
        .or_else(|| {
            lines
                .iter()
                .rev()
                .find(|l| !l.is_empty() && !l.starts_with("hint:"))
        })
        .copied()
        .unwrap_or("failed") // silent-ok: an empty error still reads as a failure
        .to_owned()
}

/// A path as a comparable string: canonical when it exists, `/` separators, no `\\?\` prefix,
/// no trailing `/`, lowercase on Windows (`worktree list` prints `C:/...`).
fn norm(path: &Path) -> String {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()); // silent-ok: a missing path compares as written
    let mut s = path.to_string_lossy().replace('\\', "/");
    if let Some(rest) = s.strip_prefix("//?/") {
        s = rest.to_owned();
    }
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    if cfg!(windows) {
        s = s.to_lowercase();
    }
    s
}

fn same(a: &Path, b: &Path) -> bool {
    norm(a) == norm(b)
}

struct Entry {
    path: PathBuf,
    /// `None` = detached HEAD.
    branch: Option<String>,
}

fn list(dir: &Path) -> Result<Vec<Entry>, String> {
    let text = git_in(dir, &["worktree", "list", "--porcelain"])?;
    let mut out: Vec<Entry> = Vec::new();
    for line in text.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            out.push(Entry {
                path: PathBuf::from(p),
                branch: None,
            });
        } else if let Some(b) = line.strip_prefix("branch ")
            && let Some(last) = out.last_mut()
        {
            last.branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_owned());
        }
    }
    Ok(out)
}

/// The main worktree of the repo `dir` belongs to (first `worktree list` entry); `None` = not a
/// git tree.
pub fn main_worktree(dir: &Path) -> Option<PathBuf> {
    let entries = list(dir).ok()?; // silent-ok: not a git tree = no main worktree
    entries.into_iter().next().map(|e| e.path)
}

/// `<main_dir parent>/<main_dir name>-wt`: the root every task worktree lives under. Always
/// computed from the MAIN worktree, never from an integration tree.
pub fn wt_root(main_dir: &Path) -> PathBuf {
    let name = main_dir
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default(); // silent-ok: a root path has no name
    main_dir
        .parent()
        .unwrap_or(main_dir)
        .join(format!("{name}-wt"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Removed,
    /// Left in place; the short reason (`dirty`, `unmerged into main`, `in use`, `git: ...`).
    Kept(String),
}

fn kept(wt: &Path, branch: &str, reason: String) -> Outcome {
    tracing::warn!(op = "worktree.remove", dir = %wt.display(), branch, reason = %reason, next = "left for the owner", "worktree: kept");
    Outcome::Kept(reason)
}

/// Remove worktree `wt` (branch `branch`) of `main_dir` and delete the branch, only when it is a
/// registered non-main worktree, not `own`, not on main/master, clean (untracked included),
/// merged into `into` and not in `live`. Never `--force`, never `-D`. The `.worktreeinclude` dir
/// links are removed (and verified gone) once the tree is not in use; a failure keeps the tree.
pub fn try_remove(
    main_dir: &Path,
    wt: &Path,
    branch: &str,
    into: &str,
    live: &BTreeSet<PathBuf>,
    own: Option<&Path>,
) -> Outcome {
    if !cleanup_on() {
        return kept(wt, branch, "cleanup off".into());
    }
    let entries = match list(main_dir) {
        Ok(e) => e,
        Err(e) => return kept(wt, branch, format!("git: {}", tail(&e))),
    };
    let Some(i) = entries.iter().position(|e| same(&e.path, wt)) else {
        return kept(wt, branch, "not a registered worktree".into());
    };
    if i == 0 || same(wt, main_dir) {
        return kept(wt, branch, "main worktree".into());
    }
    if own.is_some_and(|o| same(o, wt)) {
        return kept(wt, branch, "own tree".into());
    }
    if branch == "main" || branch == "master" {
        return kept(wt, branch, "main branch".into());
    }
    if entries[i].branch.as_deref() != Some(branch) {
        return kept(wt, branch, "branch mismatch".into());
    }
    if live.iter().any(|p| same(p, wt)) {
        return kept(wt, branch, "in use".into());
    }
    // Dependency links go first: a `dir/` ignore pattern may not match a link (then `status`
    // reads it as untracked), and `worktree remove` must never meet one (docs/worktrees.md).
    if let Err(e) = crate::worktree_include::unlink_links(main_dir, wt) {
        return kept(wt, branch, format!("link not removed: {e}"));
    }
    match git_in(wt, &["status", "--porcelain", "--untracked-files=all"]) {
        Ok(s) if s.is_empty() => {}
        Ok(_) => return kept(wt, branch, "dirty".into()),
        Err(e) => return kept(wt, branch, format!("git: {}", tail(&e))),
    }
    if let Err(e) = git_in(main_dir, &["merge-base", "--is-ancestor", branch, into]) {
        tracing::info!(op = "worktree.remove", dir = %wt.display(), branch, into, error = %tail(&e), "worktree: ancestor check failed");
        return kept(wt, branch, format!("unmerged into {into}"));
    }
    let wt_s = wt.to_string_lossy();
    if let Err(e) = git_in(main_dir, &["worktree", "remove", &wt_s]) {
        return kept(wt, branch, format!("git: {}", tail(&e)));
    }
    // `branch -d` judges merged-ness against the HEAD of the tree it runs in: run it where `into`
    // is checked out (an integration worktree), else from main_dir.
    let judge = entries
        .iter()
        .find(|e| e.branch.as_deref() == Some(into))
        .map_or(main_dir, |e| e.path.as_path());
    if let Err(e) = git_in(judge, &["branch", "-d", branch]) {
        return kept(
            wt,
            branch,
            format!("git: worktree removed, branch {branch} kept: {}", tail(&e)),
        );
    }
    tracing::info!(op = "worktree.remove", dir = %wt.display(), branch, into, "worktree: removed");
    Outcome::Removed
}

/// One Notebook agent row, read loosely.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub cwd: String,
    pub branch: String,
    pub status: String,
}

/// The agent rows of `<session_dir>/orchestrator/notebook.json`; missing or unreadable = empty.
pub fn notebook_rows(session_dir: &Path) -> Vec<Row> {
    let path = orchestrator_turn::notebook_path(session_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            tracing::warn!(op = "worktree_gc.notebook_rows", path = %path.display(), %error, next = "no rows", "worktree: notebook unreadable");
            return Vec::new();
        }
    };
    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(error) => {
            tracing::warn!(op = "worktree_gc.notebook_rows", path = %path.display(), %error, next = "no rows", "worktree: notebook corrupt");
            return Vec::new();
        }
    };
    let field = |row: &serde_json::Value, key: &str| {
        row[key].as_str().unwrap_or("").to_owned() // silent-ok: a missing field reads empty
    };
    value["agents"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|r| Row {
                    name: field(r, "name"),
                    cwd: field(r, "cwd"),
                    branch: field(r, "branch"),
                    status: field(r, "status"),
                })
                .collect()
        })
        .unwrap_or_default() // silent-ok: no agents key = no rows
}

/// Worktrees some session still uses: the `work_dir` of every open task (phase not
/// idle/handover/empty) and the `cwd` of every Notebook row that is not `closed`, across
/// `<sessions_root>/*/orchestrator/`, plus the `cwd` of every `<session>/agents/*/agent.json`
/// in every session whose Notebook row (if any) is not `closed`. `except` = one session dir to skip.
pub fn live_refs(sessions_root: &Path, except: Option<&Path>) -> BTreeSet<PathBuf> {
    let mut out = BTreeSet::new();
    let dirs = match std::fs::read_dir(sessions_root) {
        Ok(d) => d,
        Err(error) => {
            tracing::warn!(op = "worktree_gc.live_refs", root = %sessions_root.display(), %error, next = "no live refs", "worktree: sessions root unreadable");
            return out;
        }
    };
    for entry in dirs.flatten() {
        let session = entry.path();
        if except.is_some_and(|e| same(e, &session)) {
            continue;
        }
        let rows = notebook_rows(&session);
        for agent in std::fs::read_dir(session.join("agents"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = agent.file_name().to_string_lossy().into_owned();
            if rows.iter().any(|r| r.name == name && r.status == "closed") {
                continue;
            }
            // silent-ok: an unreadable or corrupt agent.json is no live reference
            let Some(meta) = std::fs::read_to_string(agent.path().join("agent.json"))
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            else {
                continue;
            };
            if let Some(cwd) = meta["cwd"]
                .as_str()
                .map(str::trim)
                .filter(|c| !c.is_empty())
            {
                out.insert(PathBuf::from(cwd));
            }
        }
        if !session.join("orchestrator").is_dir() {
            continue;
        }
        if let Some(task) = orchestrator_turn::read(&session)
            && !matches!(task.phase.as_str(), "" | "idle" | "handover")
            && !task.work_dir.is_empty()
        {
            out.insert(PathBuf::from(task.work_dir));
        }
        for row in rows {
            if row.status != "closed" && !row.cwd.is_empty() {
                out.insert(PathBuf::from(row.cwd));
            }
        }
    }
    out
}

/// What [`sweep_orphans`] did: removed `(dir, branch)`, kept `(dir, branch, reason)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Swept {
    pub removed: Vec<(PathBuf, String)>,
    pub kept: Vec<(PathBuf, String, String)>,
}

/// Every registered worktree under [`wt_root`]`(main_dir)` whose dir is older than `min_age`
/// goes through [`try_remove`]. A younger one is skipped (a child another thread just added and
/// has not recorded yet); a detached one is kept as `detached`.
pub fn sweep_orphans(
    main_dir: &Path,
    into: &str,
    live: &BTreeSet<PathBuf>,
    own: Option<&Path>,
    min_age: Duration,
) -> Swept {
    let mut swept = Swept::default();
    let entries = match list(main_dir) {
        Ok(e) => e,
        Err(error) => {
            tracing::warn!(op = "worktree_gc.sweep", main = %main_dir.display(), %error, next = "nothing swept", "worktree: list failed");
            return swept;
        }
    };
    let root = format!("{}/", norm(&wt_root(main_dir)));
    for entry in entries.into_iter().skip(1) {
        if !norm(&entry.path).starts_with(&root) {
            continue;
        }
        let Some(branch) = entry.branch else {
            swept
                .kept
                .push((entry.path, String::new(), "detached".into()));
            continue;
        };
        let age = std::fs::metadata(&entry.path)
            .and_then(|m| m.modified())
            .map(|t| SystemTime::now().duration_since(t).unwrap_or_default()); // silent-ok: a future mtime reads as age 0
        match age {
            Ok(age) if age < min_age => continue,
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(op = "worktree_gc.sweep", dir = %entry.path.display(), branch = %branch, %error, next = "kept", "worktree: dir unreadable");
                swept.kept.push((entry.path, branch, "missing dir".into()));
                continue;
            }
        }
        match try_remove(main_dir, &entry.path, &branch, into, live, own) {
            Outcome::Removed => swept.removed.push((entry.path, branch)),
            Outcome::Kept(reason) => swept.kept.push((entry.path, branch, reason)),
        }
    }
    swept
}
