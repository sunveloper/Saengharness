//! Session write ledger (design feedback-1210b-fixes D2): the paths each agent wrote with its own
//! file tools (`write_file`, `str_replace`) in a shared in-place tree. The shell guard drops
//! paths another agent wrote since a call/turn started, so a concurrent file-tool write is not
//! judged as the caller's shell change. docs/orchestrator.md#shell-guard-and-restore.
//!
//! Store: JSON lines `<thread session dir>/write_ledger.jsonl` (parent and children share it),
//! guarded by a process mutex. Every error fails open: no excuse, ERROR logged.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::log::Level;
use crate::tools::log;

const FILE: &str = "write_ledger.jsonl";

/// The last stamp handed out; also the mutex over the file.
static LAST: Mutex<u64> = Mutex::new(0);

/// This process's agent id: the child's name, `main` for the top-level agent (the same id the
/// run header uses, `run.rs`).
pub fn agent_id() -> String {
    std::env::var(crate::tools::agents::NAME_ENV)
        .ok() // silent-ok: unset = the top-level agent
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "main".to_owned())
}

fn ledger_file(session_dir: &Path) -> PathBuf {
    let thread = crate::policy_guard::state_dirs(session_dir)
        .pop()
        .unwrap_or_else(|| session_dir.to_path_buf());
    thread.join(FILE)
}

fn now_nanos() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64) // silent-ok: a clock before 1970 = 0, the counter still rises
}

/// A stamp no earlier than every entry written so far: `others_since` takes `> since`.
pub fn stamp() -> u64 {
    let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    *last = (*last).max(now_nanos());
    *last
}

fn key(root: &Path) -> String {
    root.to_string_lossy().replace('\\', "/")
}

/// The repo top level of `full` and its repo-relative path (forward slashes).
fn split(full: &Path) -> Option<(PathBuf, String)> {
    let root = crate::shell_guard::toplevel(full.parent()?)?;
    let rel = full
        .strip_prefix(&root)
        .map(Path::to_path_buf)
        .or_else(|_| {
            let (f, r) = (full.canonicalize()?, root.canonicalize()?);
            f.strip_prefix(r)
                .map(Path::to_path_buf)
                .map_err(std::io::Error::other)
        });
    Some((root, key(&rel.ok()?))) // silent-ok: `record` logs ERROR "path not in a repo" when this is None
}

/// Records that `agent` wrote `path` (absolute) now. A failure is logged and dropped.
pub fn record(session_dir: &Path, agent: &str, path: &Path) {
    let Some((root, rel)) = split(path) else {
        log(
            Level::Error,
            "write ledger: path not in a repo",
            json!({"op": "write_ledger.record", "agent": agent, "path": path.display().to_string(), "next": "not recorded; no excuse for this write"}),
        );
        return;
    };
    let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    *last = (*last + 1).max(now_nanos());
    let line = json!({"root": key(&root), "path": rel, "agent": agent, "stamp": *last});
    let file = ledger_file(session_dir);
    let written = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
        .and_then(|mut f| writeln!(f, "{line}"));
    if let Err(e) = written {
        log(
            Level::Error,
            "write ledger: append failed",
            json!({"op": "write_ledger.record", "agent": agent, "path": rel, "file": file.display().to_string(), "error": e.to_string(), "next": "not recorded; no excuse for this write"}),
        );
    }
}

/// Paths of `root` written by an agent other than `agent` after `since`. Unreadable ledger =
/// empty set (fail open: nothing excused).
pub fn others_since(session_dir: &Path, agent: &str, root: &Path, since: u64) -> BTreeSet<String> {
    let file = ledger_file(session_dir);
    let _lock = LAST.lock().unwrap_or_else(|p| p.into_inner());
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return BTreeSet::new(),
        Err(e) => {
            log(
                Level::Error,
                "write ledger: read failed",
                json!({"op": "write_ledger.others_since", "file": file.display().to_string(), "error": e.to_string(), "next": "nothing excused"}),
            );
            return BTreeSet::new();
        }
    };
    let root = key(root);
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok()) // silent-ok: a torn line is skipped, the rest still count
        .filter(|v| {
            v["root"].as_str() == Some(root.as_str())
                && v["agent"].as_str().is_some_and(|a| a != agent)
                && v["stamp"].as_u64().is_some_and(|s| s > since)
        })
        .filter_map(|v| v["path"].as_str().map(str::to_owned))
        .collect()
}

/// Empties the ledger (the top-level agent's turn start bounds its size).
pub fn clear(session_dir: &Path) {
    let file = ledger_file(session_dir);
    let _lock = LAST.lock().unwrap_or_else(|p| p.into_inner());
    if let Err(e) = std::fs::remove_file(&file)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log(
            Level::Error,
            "write ledger: clear failed",
            json!({"op": "write_ledger.clear", "file": file.display().to_string(), "error": e.to_string(), "next": "old entries stay; only stamps after a call start count"}),
        );
    }
}
