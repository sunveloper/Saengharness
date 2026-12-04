//! The live child registry: which pids are backend CLI jobs right now, and the
//! job-id -> pid map `!kill` uses.
//!
//! One `Mutex` guards both maps; they move together under it.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use crate::process::kill::kill_process_tree;

#[derive(Default)]
struct Reg {
    /// Pids of running backend CLI jobs (the idle-restart / minimizer gate).
    active: HashSet<u32>,
    /// job-id -> pid of its running CLI subprocess (what `!kill` reads).
    jobs: HashMap<String, u32>,
}

/// Thread-safe child registry. Clone-free; share by reference (e.g. `Arc`).
#[derive(Default)]
pub struct ChildRegistry {
    inner: Mutex<Reg>,
}

impl ChildRegistry {
    /// A fresh empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a spawned backend pid as active.
    pub fn add(&self, pid: u32) {
        self.lock().active.insert(pid);
    }

    /// Drop a pid from the active set (on its exit).
    pub fn discard(&self, pid: u32) {
        self.lock().active.remove(&pid);
    }

    /// Map `job_id` to its running pid, kept fresh across a job's calls.
    pub fn set_job(&self, job_id: &str, pid: u32) {
        self.lock().jobs.insert(job_id.to_string(), pid);
    }

    /// Remove and return the pid mapped to `job_id`, if any (on its exit).
    pub fn clear_job(&self, job_id: &str) -> Option<u32> {
        self.lock().jobs.remove(job_id)
    }

    /// The pid currently mapped to `job_id` (what `!kill` resolves).
    pub fn job_pid(&self, job_id: &str) -> Option<u32> {
        self.lock().jobs.get(job_id).copied()
    }

    /// A snapshot of the active pids (sorted), e.g. for the heartbeat log.
    pub fn active_pids(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.lock().active.iter().copied().collect();
        v.sort_unstable();
        v
    }

    /// Whether any backend job is active (the minimizer / idle gate).
    pub fn any_active(&self) -> bool {
        !self.lock().active.is_empty()
    }

    /// Kill the tree of every active child, then clear the active set.
    /// Copy-and-clear under the lock, then
    /// kill outside it so a slow kill never blocks the registry.
    pub fn kill_all_active(&self) {
        let pids = {
            let mut reg = self.lock();
            let pids: Vec<u32> = reg.active.iter().copied().collect();
            reg.active.clear();
            pids
        };
        tracing::info!(count = pids.len(), "process: kill all active");
        for pid in pids {
            kill_process_tree(pid);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Reg> {
        // A poisoned lock means a thread panicked mid-update; the maps are
        // still structurally valid, so recover rather than propagate.
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_set_add_discard_and_sorted_snapshot() {
        let r = ChildRegistry::new();
        assert!(!r.any_active());
        r.add(300);
        r.add(100);
        r.add(200);
        assert!(r.any_active());
        assert_eq!(r.active_pids(), vec![100, 200, 300]);
        r.discard(200);
        assert_eq!(r.active_pids(), vec![100, 300]);
    }

    #[test]
    fn job_map_set_get_clear() {
        let r = ChildRegistry::new();
        assert_eq!(r.job_pid("j1"), None);
        r.set_job("j1", 4321);
        assert_eq!(r.job_pid("j1"), Some(4321));
        // Re-set across a job's calls keeps the latest pid.
        r.set_job("j1", 4322);
        assert_eq!(r.job_pid("j1"), Some(4322));
        assert_eq!(r.clear_job("j1"), Some(4322));
        assert_eq!(r.clear_job("j1"), None);
    }

    #[test]
    fn kill_all_active_clears_the_set() {
        let r = ChildRegistry::new();
        // Pids that do not exist: kill_process_tree sees an empty tree census
        // for each and returns true without touching anything real.
        r.add(0xFFFF_FFF0);
        r.add(0xFFFF_FFF1);
        r.kill_all_active();
        assert!(!r.any_active());
        assert_eq!(r.active_pids(), Vec::<u32>::new());
    }
}
