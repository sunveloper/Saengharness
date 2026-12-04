//! Background-check machinery (M3): what the verify gate (M6)
//! needs to run after the answer posts while the thread is free again.
//! - a registry `job -> task`, so `!kill` and a newer job in the same repo can cancel it;
//! - a global cap on concurrent suites (`SAENGHARNESS_VERIFY_CONCURRENCY`, default 2, floor 1);
//! - a per-repo lock, so two threads on one repo never run suites at once.
//!
//! A cancelled caller cannot stop a suite's blocking thread, so [`BgCheck::run_suite`] keeps
//! both slots until that thread really exits.

use common::config::keys;
use std::collections::HashMap;
use std::future::Future;
use std::path::{MAIN_SEPARATOR, Path};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::Semaphore;
use tokio::task::{AbortHandle, JoinError, JoinHandle};
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

struct Entry {
    serial: u64,
    abort: AbortHandle,
    channel: Id<ChannelMarker>,
    repo: String,
}

#[derive(Default)]
struct Registry {
    next: u64,
    /// Insertion order kept so `jobs()` and the cancel lists are stable.
    entries: Vec<(String, Entry)>,
}

/// One per process.
pub struct BgCheck {
    registry: Mutex<Registry>,
    suites: Arc<Semaphore>,
    repo_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Removes its registry entry when the task finishes or is aborted (the future is dropped).
struct Leave {
    checks: Arc<BgCheck>,
    job: String,
    serial: u64,
}

impl Drop for Leave {
    fn drop(&mut self) {
        lock(&self.checks.registry)
            .entries
            .retain(|(job, entry)| !(job == &self.job && entry.serial == self.serial));
    }
}

/// The form two spellings of one repo share: absolute, no trailing separator; on Windows also
/// lower case with `\` (`os.path.normcase`).
pub fn repo_key(repo: &str) -> String {
    let trimmed = repo.trim_end_matches(['/', '\\']);
    let trimmed = if trimmed.is_empty() { repo } else { trimmed };
    let absolute = std::path::absolute(Path::new(trimmed)).map_or_else(
        |_| trimmed.to_owned(),
        |path| path.to_string_lossy().into_owned(),
    );
    let key = if cfg!(windows) {
        absolute.replace('/', "\\").to_lowercase()
    } else {
        absolute
    };
    match key.strip_suffix(MAIN_SEPARATOR) {
        Some(stripped) if !stripped.is_empty() && !stripped.ends_with(':') => stripped.to_owned(),
        _ => key,
    }
}

impl BgCheck {
    /// `cap`: concurrent suites, at least 1.
    pub fn new(cap: usize) -> Arc<Self> {
        Arc::new(Self {
            registry: Mutex::default(),
            suites: Arc::new(Semaphore::new(cap.max(1))),
            repo_locks: Mutex::default(),
        })
    }

    /// `SAENGHARNESS_VERIFY_CONCURRENCY` (default 2, floor 1).
    pub fn concurrency(settings: &common::config::Settings) -> usize {
        usize::try_from(settings.int(keys::SAENGHARNESS_VERIFY_CONCURRENCY, 1, 64)).unwrap_or(1)
    }

    /// Runs `check` as `job`'s background check; returns at once. The entry leaves the
    /// registry when the task ends either way.
    pub fn start<F>(
        self: &Arc<Self>,
        job: &str,
        channel: Id<ChannelMarker>,
        repo: &str,
        check: F,
    ) -> JoinHandle<()>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let mut registry = lock(&self.registry);
        registry.next += 1;
        let serial = registry.next;
        let leave = Leave {
            checks: self.clone(),
            job: job.to_owned(),
            serial,
        };
        let task = tokio::spawn(async move {
            let _leave = leave;
            check.await;
        });
        // A newer check for the same job replaces the entry (the old task keeps running).
        let before = registry.entries.len();
        registry.entries.retain(|(id, _)| id != job);
        tracing::info!(
            job,
            channel = channel.get(),
            repo,
            replaced = registry.entries.len() != before,
            "job: bg check started"
        );
        registry.entries.push((
            job.to_owned(),
            Entry {
                serial,
                abort: task.abort_handle(),
                channel,
                repo: repo_key(repo),
            },
        ));
        task
    }

    /// Running checks' job ids, oldest first.
    pub fn jobs(&self) -> Vec<String> {
        lock(&self.registry)
            .entries
            .iter()
            .map(|(job, _)| job.clone())
            .collect()
    }

    fn cancel(&self, hit: impl Fn(&Entry) -> bool) -> Vec<String> {
        let aborts: Vec<(String, AbortHandle)> = lock(&self.registry)
            .entries
            .iter()
            .filter(|(_, entry)| hit(entry))
            .map(|(job, entry)| (job.clone(), entry.abort.clone()))
            .collect();
        // Aborting can drop the task's future here, whose `Leave` takes the registry lock.
        aborts
            .into_iter()
            .map(|(job, abort)| {
                abort.abort();
                job
            })
            .collect()
    }

    /// A new job in `repo` is about to edit the tree: checks there would verify a moving
    /// target. Checks owned by `keep_channel` survive (same-thread follow-ups continue the
    /// work). Returns the cancelled job ids.
    pub fn cancel_repo(&self, repo: &str, keep_channel: Option<Id<ChannelMarker>>) -> Vec<String> {
        let key = repo_key(repo);
        let jobs = self.cancel(|entry| entry.repo == key && Some(entry.channel) != keep_channel);
        if !jobs.is_empty() {
            tracing::info!(
                repo,
                count = jobs.len(),
                jobs = %jobs.join(","),
                reason = "newer job in repo",
                "job: bg check cancelled"
            );
        }
        jobs
    }

    /// `!kill` / the 💀 button: drops the thread's pending checks too.
    pub fn cancel_channel(&self, channel: Id<ChannelMarker>) -> Vec<String> {
        let jobs = self.cancel(|entry| entry.channel == channel);
        if !jobs.is_empty() {
            tracing::info!(
                channel = channel.get(),
                count = jobs.len(),
                jobs = %jobs.join(","),
                reason = "channel cancel",
                "job: bg check cancelled"
            );
        }
        jobs
    }

    /// `run` (blocking: a suite run) under the global cap and the repo lock. Both are held by
    /// the blocking thread, so a cancelled caller frees them only when the suite exits.
    pub async fn run_suite<T, R>(&self, repo: &str, run: R) -> Result<T, JoinError>
    where
        T: Send + 'static,
        R: FnOnce() -> T + Send + 'static,
    {
        let repo_lock = lock(&self.repo_locks)
            .entry(repo_key(repo))
            .or_default()
            .clone();
        let permit = self
            .suites
            .clone()
            .acquire_owned()
            .await
            .expect("the suite semaphore is never closed");
        let guard = repo_lock.lock_owned().await;
        tracing::info!(repo, "job: bg suite started");
        let started = std::time::Instant::now();
        let result = tokio::task::spawn_blocking(move || {
            let result = run();
            drop(guard);
            drop(permit);
            result
        })
        .await;
        let ms = started.elapsed().as_millis() as u64;
        match &result {
            Ok(_) => tracing::info!(repo, ms, outcome = "ok", "job: bg suite done"),
            Err(e) => tracing::warn!(repo, ms, outcome = "error", error = %e, "job: bg suite done"),
        }
        result
    }
}
