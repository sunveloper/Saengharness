//! On-disk storage pruning, run by the daily idle-thread cleanup (docs/storage-cleanup.md):
//! session dirs of threads that are gone and idle, old job traces, old eval-run folders plus
//! their `eval_runs` rows. There is no chat archive.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::config::Settings;
use memory::experience::trace;
use rusqlite::Connection;

/// What to prune and how old it must be.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub data_dir: PathBuf,
    /// A session dir untouched this long (and whose thread is gone) goes.
    pub thread_days: i64,
    /// `STORAGE_TRACES_KEEP_DAYS`.
    pub trace_days: i64,
    /// `STORAGE_EVAL_RUNS_KEEP_DAYS`.
    pub eval_days: i64,
}

impl Plan {
    pub fn from_settings(settings: &Settings, data_dir: &Path, thread_days: i64) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            thread_days,
            trace_days: trace::keep_days(settings),
            eval_days: crate::prompt_eval::keep_days(settings),
        }
    }
}

/// What one pass deleted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub sessions: usize,
    pub traces: usize,
    pub eval_runs: usize,
    pub lane_worktrees: usize,
}

/// One pass. `keep` = channel/thread ids whose session dir stays whatever its age (threads
/// that still exist, the main channel, running jobs). Missing roots count 0. Blocking.
pub fn prune_storage(conn: &Connection, keep: &HashSet<u64>, plan: &Plan, now: f64) -> Stats {
    let data = &plan.data_dir;
    let stats = Stats {
        sessions: prune_sessions(
            &crate::session::sessions_dir(data),
            keep,
            now - plan.thread_days as f64 * 86_400.0,
        ),
        traces: trace::prune_traces(
            &data.join("traces"),
            plan.trace_days,
            UNIX_EPOCH + Duration::from_secs_f64(now.max(0.0)),
        ),
        eval_runs: crate::prompt_eval::prune_runs_in(
            conn,
            &data.join("eval-runs"),
            plan.eval_days,
            now,
        ),
        lane_worktrees: prune_lane_worktrees(
            &data.join(LEFTOVER_LEAD_WT),
            now - plan.thread_days as f64 * 86_400.0,
        ),
    };
    tracing::info!(
        sessions = stats.sessions,
        traces = stats.traces,
        eval_runs = stats.eval_runs,
        lane_worktrees = stats.lane_worktrees,
        "storage-cleanup: pruned"
    );
    stats
}

/// Delete `<sessions>/<digits>` dirs not in `keep` whose newest mtime (the dir or a direct
/// child) is before `cutoff`.
fn prune_sessions(root: &Path, keep: &HashSet<u64>, cutoff: f64) -> usize {
    let Ok(read) = fs::read_dir(root) else {
        return 0;
    };
    let mut removed = 0;
    for entry in read.flatten() {
        let path = entry.path();
        let Some(id) = entry
            .file_name()
            .to_str()
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse::<u64>().ok())
        else {
            continue;
        };
        if keep.contains(&id) || !path.is_dir() {
            continue;
        }
        if newest_mtime(&path).is_none_or(|m| m >= cutoff) {
            continue;
        }
        match fs::remove_dir_all(&path) {
            Ok(()) => removed += 1,
            Err(error) => {
                tracing::warn!(dir = %path.display(), %error, "storage-cleanup: session dir delete failed")
            }
        }
    }
    removed
}

/// Directory name under `<data>` of the lane worktrees the deleted `!lead` feature made: crash
/// leftovers of old runs are still swept, nothing creates it any more.
const LEFTOVER_LEAD_WT: &str = "lead-wt";

/// Delete `<data>/lead-wt/*` dirs (lane worktrees a crash left) idle since before `cutoff`; the
/// registry entry in their repo goes at its next `git worktree prune`.
fn prune_lane_worktrees(root: &Path, cutoff: f64) -> usize {
    let Ok(read) = fs::read_dir(root) else {
        return 0;
    };
    let mut removed = 0;
    for entry in read.flatten() {
        let path = entry.path();
        if !path.is_dir() || newest_mtime(&path).is_none_or(|m| m >= cutoff) {
            continue;
        }
        match fs::remove_dir_all(&path) {
            Ok(()) => removed += 1,
            Err(error) => {
                tracing::warn!(dir = %path.display(), %error, "storage-cleanup: lane worktree delete failed")
            }
        }
    }
    removed
}

fn mtime(path: &Path) -> Option<f64> {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
}

fn newest_mtime(dir: &Path) -> Option<f64> {
    let children = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| mtime(&e.path()));
    children.chain(mtime(dir)).reduce(f64::max)
}
