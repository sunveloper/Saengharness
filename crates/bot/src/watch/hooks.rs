//! The watchdog as the runner's poll hook.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use super::{Limits, Snapshots, Trip, Watch, trip_reason};
use crate::repetition::LoopKind;
use crate::runner::{RunHooks, Tick, Verdict};

/// Wall clock, epoch seconds (the watch's `now`).
pub fn epoch_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// Feeds every poll's stdout chunk to a [`Watch`], publishes its snapshot under the job id,
/// and answers [`Verdict::Kill`]`(trip_reason)` on a trip; [`WatchHooks::trip`] then holds it
/// for the notice ([`super::trip_notice`]) and the self-repair card. The snapshot is removed
/// in `before_cleanup`. One per CLI call; build it right before `run_cli`.
pub struct WatchHooks {
    watch: Watch,
    backend: String,
    job_id: Option<String>,
    snapshots: Arc<Snapshots>,
    trip: Option<Trip>,
    /// The loop last logged, so `watch: loop detected` fires once per new loop.
    seen_loop: Option<(LoopKind, String)>,
    /// Harness sub-agent events dir; a change in its files is a heartbeat (progress).
    heartbeat_dir: Option<PathBuf>,
    /// Last seen (total bytes, newest mtime) of the events files.
    heartbeat_seen: Option<(u64, Option<SystemTime>)>,
}

impl WatchHooks {
    /// `started` = epoch seconds ([`epoch_now`]); `job_id` None = nothing published.
    pub fn new(
        limits: Limits,
        backend: &str,
        job_id: Option<&str>,
        snapshots: Arc<Snapshots>,
        started: f64,
    ) -> Self {
        tracing::info!(
            job = job_id.unwrap_or("-"),
            backend,
            silent_s = limits.silent_s,
            tool_s = limits.tool_s,
            repeat_answer_s = limits.repeat_answer_s,
            repeat_think_s = limits.repeat_think_s,
            max_total_s = limits.max_total_s,
            repeat = limits.repeat,
            "watch: started"
        );
        Self {
            watch: Watch::new(limits, started),
            backend: backend.to_string(),
            job_id: job_id.map(String::from),
            snapshots,
            trip: None,
            seen_loop: None,
            heartbeat_dir: None,
            heartbeat_seen: None,
        }
    }

    /// Count growth of `<dir>/<name>/events.jsonl` (harness sub agents) as progress.
    pub fn with_heartbeat_dir(mut self, dir: PathBuf) -> Self {
        self.heartbeat_dir = Some(dir);
        self
    }

    /// The sub agents' events files changed since the last poll (the first poll only records).
    fn heartbeat(&mut self) -> bool {
        let Some(dir) = &self.heartbeat_dir else {
            return false;
        };
        let scans = crate::live_progress::sub_agents::scan(dir);
        let now = (
            scans.iter().map(|s| s.seen.len).sum(),
            scans.iter().map(|s| s.seen.modified).max(),
        );
        let changed = self.heartbeat_seen.is_some_and(|seen| seen != now);
        self.heartbeat_seen = Some(now);
        changed
    }

    /// One poll at `now`: feed, check, publish.
    pub fn poll(&mut self, chunk: &str, now: f64) -> Verdict {
        self.watch.feed(chunk, now);
        if self.heartbeat() {
            self.watch.heartbeat(now);
        }
        let trip = self.watch.check(now);
        let snap = self.watch.snapshot(now);
        let job = self.job_id.as_deref().unwrap_or("-");
        let current = snap.loop_info.as_ref().map(|l| (l.kind, l.sample.clone()));
        if current != self.seen_loop {
            match &snap.loop_info {
                Some(l) => tracing::info!(
                    job,
                    backend = %self.backend,
                    condition = l.condition.as_str(),
                    kind = l.kind.as_str(),
                    count = l.count,
                    limit_s = l.limit_s,
                    preview = %l.sample.chars().take(120).collect::<String>(),
                    "watch: loop detected"
                ),
                None => tracing::debug!(job, backend = %self.backend, "watch: loop cleared"),
            }
            self.seen_loop = current;
        }
        if let Some(id) = &self.job_id {
            self.snapshots.publish(id, snap);
        }
        match trip {
            Some(trip) => {
                let reason = trip_reason(&self.backend, &trip);
                tracing::warn!(
                    job,
                    backend = %self.backend,
                    condition = trip.condition.as_str(),
                    ms = (trip.held_s * 1000.0) as u64,
                    limit_s = trip.limit_s,
                    reason = %reason,
                    "watch: trip"
                );
                self.trip = Some(trip);
                Verdict::Kill(reason)
            }
            None => Verdict::Continue,
        }
    }

    /// The trip that ended the run, if any.
    pub fn trip(&self) -> Option<&Trip> {
        self.trip.as_ref()
    }
}

impl RunHooks for WatchHooks {
    fn on_poll(&mut self, tick: &Tick<'_>) -> Verdict {
        self.poll(tick.chunk, epoch_now())
    }

    fn before_cleanup(&mut self, _stdout_path: &Path, _stderr_path: &Path) {
        if let Some(id) = &self.job_id {
            self.snapshots.unpublish(id);
        }
    }
}
