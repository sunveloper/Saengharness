//! `!kill`: per-job tree kill and the finished-turn rule (M3).
//!
//! Shared by the `!kill` command and the 💀 button on the ⏳ card: both resolve the thread's
//! running jobs, kill each job's registered CLI tree ([`kill_jobs`] / [`kill_jobs_async`]) and
//! reply with [`kill_reply_text`]. [`JobProcs`] is the per-bot state the runner and this module
//! share: the job-id -> pid map ([`ChildRegistry`]), the owner-killed marks the job pipeline pops
//! once, and the finished-turn marks that make a kill after the CLI's finish event keep the
//! answer ([`JobProcs::killed_result`]).

use std::collections::HashSet;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use common::process::{ChildRegistry, kill_process_tree};

use crate::t;

/// The thread has no running job.
pub fn kill_no_job_text() -> &'static str {
    t!(
        th: "ไม่มีงานกำลังรันในเธรดนี้",
        en: "No job is running in this thread"
    )
}
/// A running job has no pid yet (the window before its spawn).
pub fn kill_no_pid_text() -> &'static str {
    t!(
        th: "⚠️ พบงานที่รันอยู่แต่ไม่พบ process ให้ kill ลองใหม่เมื่อ backend เริ่มรันแล้ว",
        en: "⚠️ A job is running but no process was found to kill; try again once the backend has started"
    )
}
/// Appended to a target whose tree kill was not confirmed.
pub fn kill_leftover_text() -> &'static str {
    t!(
        th: "⚠️ process ลูกบางตัวยังไม่ตาย ดู log",
        en: "⚠️ some child processes are still alive; see the log"
    )
}
/// The job's result after an owner kill mid-turn: an error result, so the pipeline posts no
/// partial output, starts no verify gate and no follow-up.
pub fn owner_killed_result() -> &'static str {
    t!(
        th: "⚠️ owner kill งานนี้แล้ว — ไม่ส่งผลค้าง ไม่ verify ไม่ follow-up",
        en: "⚠️ The owner killed this job; no partial output, no verify, no follow-up"
    )
}
/// Header over the full answer when the kill landed after the CLI's finish event (the CLI hung
/// in shutdown).
pub fn owner_killed_answered_result() -> &'static str {
    t!(
        th: "⚠️ owner สั่ง kill หลัง backend ตอบจบแล้ว (CLI ค้างตอนปิด) — นี่คือคำตอบเต็มของเทิร์นนั้น",
        en: "⚠️ The owner killed this job after the backend finished answering (the CLI hung on exit); this is the full answer of that turn"
    )
}
/// Prefixes that make a result an error result.
pub const ERROR_RESULT_PREFIXES: [&str; 3] = ["❌", "⚠️", "⏱️"];

/// Whether `result` is an error result.
pub fn is_error_result(result: &str) -> bool {
    ERROR_RESULT_PREFIXES.iter().any(|p| result.starts_with(p))
}

/// Process state shared by the runner, the parsers, the job pipeline and `!kill`. One per bot,
/// behind an `Arc`.
#[derive(Default)]
pub struct JobProcs {
    /// Live CLI pids and the job-id -> pid map (set by the runner on spawn).
    pub children: ChildRegistry,
    /// Job ids the owner killed; popped once by the job pipeline.
    owner_killed: Mutex<HashSet<String>>,
    /// Job ids whose CLI wrote its finish event this turn.
    turn_finished: Mutex<HashSet<String>>,
    /// Job ids waiting between two runs of one turn (no pid then); `!kill` marks and wakes them.
    waiting: Mutex<HashSet<String>>,
    /// Paired with `owner_killed`: notified on every owner-kill mark.
    killed_cv: Condvar,
}

fn lock(m: &Mutex<HashSet<String>>) -> MutexGuard<'_, HashSet<String>> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl JobProcs {
    /// The answer is on disk: a kill from here on keeps it. Called by the runner when its
    /// finish detector fires and by the stream parsers on a finish event.
    pub fn mark_turn_finished(&self, job_id: &str) {
        lock(&self.turn_finished).insert(job_id.to_string());
    }

    /// A new CLI spawn starts a new turn; the pipeline also clears at turn end.
    pub fn clear_turn_finished(&self, job_id: &str) {
        lock(&self.turn_finished).remove(job_id);
    }

    /// Whether `job_id`'s turn reached its finish event.
    pub fn turn_finished(&self, job_id: &str) -> bool {
        lock(&self.turn_finished).contains(job_id)
    }

    /// Whether the owner killed `job_id` (not consumed). The runner closes the job's Job Object
    /// when this holds.
    pub fn is_owner_killed(&self, job_id: &str) -> bool {
        lock(&self.owner_killed).contains(job_id)
    }

    /// True once for a job the owner killed, then false.
    pub fn pop_owner_killed(&self, job_id: &str) -> bool {
        lock(&self.owner_killed).remove(job_id)
    }

    /// Sleep `delay` between two runs of `job_id`'s turn (the harness idle retry). No pid is
    /// registered meanwhile, so [`kill_jobs`] finds the job here instead: it marks it
    /// owner-killed and wakes this wait. `true` = the owner killed the job (before or during).
    pub fn wait_between_runs(&self, job_id: &str, delay: Duration) -> bool {
        if job_id.is_empty() {
            std::thread::sleep(delay);
            return false;
        }
        lock(&self.waiting).insert(job_id.to_string());
        let deadline = Instant::now() + delay;
        let mut killed = lock(&self.owner_killed);
        while !killed.contains(job_id) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            killed = match self.killed_cv.wait_timeout(killed, left) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
        let was_killed = killed.contains(job_id);
        drop(killed);
        lock(&self.waiting).remove(job_id);
        was_killed
    }

    /// Mark `job_id` owner-killed when it waits between runs and wake it; `false` = not waiting.
    fn kill_waiting(&self, job_id: &str) -> bool {
        if !lock(&self.waiting).contains(job_id) {
            return false;
        }
        lock(&self.owner_killed).insert(job_id.to_string());
        self.killed_cv.notify_all();
        true
    }

    /// What a job posts once [`Self::pop_owner_killed`] returned true. A finished turn keeps its
    /// answer under [`owner_killed_answered_result`]; anything else is [`owner_killed_result`]
    /// (partial output is no answer). Both stay error results. Consumes the finished mark.
    pub fn killed_result(&self, job_id: &str, result: &str) -> String {
        let finished = lock(&self.turn_finished).remove(job_id);
        if finished && !is_error_result(result) {
            tracing::info!(
                job = job_id,
                outcome = "answer_kept",
                reason = "kill after finish event",
                "job: owner kill result"
            );
            format!("{}\n\n{result}", owner_killed_answered_result())
        } else {
            tracing::info!(
                job = job_id,
                outcome = "killed",
                finished,
                "job: owner kill result"
            );
            owner_killed_result().to_string()
        }
    }
}

/// Outcome of one kill request, rendered by [`kill_reply_text`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct KillReport {
    /// Labels of what was killed or cancelled.
    pub killed: Vec<String>,
    /// The thread had a running job (or a cancelled background check).
    pub any_running: bool,
    /// A running job had no registered pid yet.
    pub any_pid_missing: bool,
}

/// Label of a turn woken from its wait between two runs (no process to kill).
pub fn retry_wait_label(job_id: &str) -> String {
    format!("`{job_id}` (retry wait)")
}

/// Label of a cancelled background verify gate (the job already answered).
pub fn check_label(job_id: &str) -> String {
    format!("`{job_id}` (background check)")
}

/// Kill every running job of one thread (blocking: `kill` may take seconds per tree).
///
/// `running` = the thread's running job ids from the caller's job map; `cancelled` = labels the
/// caller already cancelled instantly ([`retry_wait_label`], [`check_label`]); `kill` = the tree
/// kill (`true` = confirmed gone). Each target is marked owner-killed before its kill: the job
/// thread wakes the moment the process dies and must already see the mark. Async
/// counterpart of the blocking kill, used by both callers.
pub fn kill_jobs(
    procs: &JobProcs,
    running: &[String],
    mut cancelled: Vec<String>,
    kill: impl Fn(u32) -> bool,
) -> KillReport {
    let mut targets = Vec::new();
    let mut any_pid_missing = false;
    tracing::info!(
        count = running.len(),
        cancelled = cancelled.len(),
        "job: kill requested"
    );
    for job_id in running {
        match procs.children.job_pid(job_id) {
            Some(pid) => targets.push((job_id.as_str(), pid)),
            // Between two runs (idle retry wait): nothing to kill, the mark stops the next run.
            None if procs.kill_waiting(job_id) => {
                tracing::info!(
                    job = %job_id,
                    outcome = "killed",
                    reason = "waiting between runs",
                    "job: kill wait"
                );
                cancelled.push(retry_wait_label(job_id));
            }
            None => {
                tracing::warn!(
                    job = %job_id,
                    reason = "no pid registered yet",
                    "job: kill target skipped"
                );
                any_pid_missing = true
            }
        }
    }
    let any_running = !running.is_empty() || !cancelled.is_empty();
    if targets.is_empty() {
        tracing::info!(
            any_running,
            cancelled = cancelled.len(),
            outcome = "skipped",
            reason = "no process to kill",
            "job: kill done"
        );
        let any_pid_missing = any_pid_missing && cancelled.is_empty();
        return KillReport {
            killed: cancelled,
            any_running,
            any_pid_missing,
        };
    }
    let mut killed = cancelled;
    for (job_id, pid) in targets {
        lock(&procs.owner_killed).insert(job_id.to_string());
        if kill(pid) {
            tracing::info!(job = job_id, pid, outcome = "killed", "job: kill tree");
            killed.push(format!("`{job_id}` (pid {pid})"));
        } else {
            // The next job may hit a held file or `.git/index.lock`.
            tracing::warn!(
                job = job_id,
                pid,
                outcome = "leftover",
                reason = "tree kill not confirmed",
                "job: kill tree"
            );
            killed.push(format!("`{job_id}` (pid {pid}, {})", kill_leftover_text()));
        }
    }
    KillReport {
        killed,
        any_running,
        any_pid_missing,
    }
}

/// [`kill_jobs`] with the real tree kill, off the async runtime (a kill can outlast Discord's
/// 3 s interaction window; the button defers first).
pub async fn kill_jobs_async(
    procs: Arc<JobProcs>,
    running: Vec<String>,
    cancelled: Vec<String>,
) -> KillReport {
    tokio::task::spawn_blocking(move || kill_jobs(&procs, &running, cancelled, kill_process_tree))
        .await
        .unwrap_or_else(|e| {
            tracing::error!(error = %e, "job: kill task failed");
            KillReport::default()
        })
}

/// The one reply text for the `!kill` command and the 💀 button.
pub fn kill_reply_text(report: &KillReport) -> String {
    if !report.any_running {
        return kill_no_job_text().to_string();
    }
    if report.killed.is_empty() {
        return kill_no_pid_text().to_string();
    }
    let killed = report.killed.join(", ");
    let mut text = t!(
        th: format!("🔴 สั่ง kill แล้ว: {killed} — ส่ง prompt ใหม่ได้เลย"),
        en: format!("🔴 Kill sent: {killed}; you can send a new prompt now")
    );
    if report.any_pid_missing {
        text.push('\n');
        text.push_str(kill_no_pid_text());
    }
    text
}
