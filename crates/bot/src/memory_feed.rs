// From claude-mem (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Memory feed: every finished turn records experience and queues the memory worker's observer
//! rows (`memory::queue`); session ends at rollover / `!clear` / thread delete; the worker,
//! consolidate and trace-prune loops. docs/memory-feed.md.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::config::{Settings, keys};
use common::store::{self, Migrations, StoreError};
use memory::continuity::{self, ThreadState, TurnEntry};
use memory::experience::consolidate::{ConsolidateConfig, consolidate};
use memory::experience::trace::{self, OBSERVATIONS_PER_TURN};
use memory::experience::{self, Limits, Turn};
use memory::obs::{Obs, TurnRecord, record_turn};
use memory::observer::Observer;
use memory::queue::{self, Queue, WorkerConfig};

use crate::memory_ui;
use crate::runner::RunHooks;

/// One background loop (`lifecycle::BootLoop`).
pub type FeedLoop = Pin<Box<dyn Future<Output = ()> + Send>>;

/// The turn `run_job` just finished.
pub struct FinishedTurn<'a> {
    pub job_id: &'a str,
    pub channel: u64,
    pub backend: &'a str,
    /// The prompt the backend ran.
    pub prompt: &'a str,
    pub result: &'a str,
    pub error: bool,
    /// The channel's pending repo path (`SessionStore::load_pending_repo`).
    pub repo: Option<&'a str>,
    pub new_thread: bool,
    /// The follow-up round (0 = not a follow-up).
    pub attempt: u32,
    /// The post-turn verify verdict: `Some(true)` green, `Some(false)` red, `None` unverified.
    pub verified: Option<bool>,
    /// The thread's sticky state at the turn end (model, effort, session ids).
    pub state: ThreadState,
    /// The turn's `tokens` record (`RunBackend::take_turn_tokens`); `Null` = none.
    pub tokens: serde_json::Value,
    /// The turn's `SAENGHARNESS_OBS` marker (`memory::obs::take_obs`); `result` is already clean.
    pub obs: Obs,
}

/// The queue plus where the job traces live.
pub struct Feed {
    queue: Arc<Queue>,
    traces_dir: PathBuf,
    limits: Limits,
    turn_text_chars: usize,
}

fn now_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

impl Feed {
    /// Opens `db` with `migrations` (production: `memory::MIGRATIONS`, which must hold
    /// `memory::queue::SCHEMA`) and resumes the rows a restart left.
    pub fn open(
        db: &Path,
        migrations: &[Migrations],
        settings: &Settings,
        traces_dir: PathBuf,
    ) -> Result<Feed, StoreError> {
        let conn = store::open(db, migrations)?;
        let queue = Queue::open(conn).map_err(|source| StoreError::Sqlite {
            path: db.to_path_buf(),
            source,
        })?;
        Ok(Feed {
            queue: Arc::new(queue),
            traces_dir,
            limits: Limits::from_settings(settings),
            turn_text_chars: settings.int(keys::MEMORY_TURN_TEXT_CHARS, 100, 20_000) as usize,
        })
    }

    pub fn queue(&self) -> &Arc<Queue> {
        &self.queue
    }

    pub fn traces_dir(&self) -> &Path {
        &self.traces_dir
    }

    /// Experience row and its continuity mirror (`registry_turns` / `registry_sessions`), then the job trace's last
    /// [`OBSERVATIONS_PER_TURN`] tool calls and the turn's marker (or raw record) straight into the
    /// store (`memory::obs::record_turn`, no queue). Done and error turns alike; failures only log.
    pub fn after_turn(&self, t: &FinishedTurn<'_>) {
        let status = if t.error { "error" } else { "done" };
        let turn = Turn {
            job_id: t.job_id.to_owned(),
            channel: t.channel as i64,
            backend: t.backend.to_owned(),
            prompt: t.prompt.to_owned(),
            result: t.result.to_owned(),
            status: status.to_owned(),
            repo: t.repo.map(str::to_owned),
            is_new_thread: t.new_thread,
            followup_attempt: i64::from(t.attempt),
            verified: t.verified,
            tokens: t.tokens.clone(),
            active_skills: t.state.active_skills.clone(),
            ..Turn::default()
        };
        let limits = &self.limits;
        if let Err(error) = self
            .queue
            .with(|c| experience::record_experience(c, &turn, now_s(), limits))
        {
            tracing::warn!(job = %t.job_id, channel = t.channel, %error, "memory-feed: experience skipped");
        }
        // Owner 👍/👎 given before the row landed wins over the verify gate's verdict.
        self.queue.with(|c| crate::feedback::reapply(c, t.job_id));
        let source_type = experience::source_type_for(turn.channel);
        let entry = TurnEntry {
            job_id: turn.job_id.clone(),
            channel_id: Some(t.channel),
            repo: turn.repo.clone(),
            backend: Some(turn.backend.clone()),
            status: turn.status.clone(),
            prompt: turn.prompt.clone(),
            result: turn.result.clone(),
            is_new_thread: t.new_thread,
            followup_attempt: turn.followup_attempt,
            source_type: Some(source_type.to_owned()),
            verified: t.verified,
            confidence: Some(experience::confidence_for(source_type, status, t.verified)),
            usable_for_instruction: t.verified != Some(false),
            tokens: t.tokens.clone(),
            active_skills: t.state.active_skills.clone(),
            ..TurnEntry::default()
        };
        let ids = common::repo_identity::global();
        self.queue
            .with(|c| continuity::record_turn(c, ids, &entry, &t.state));
        let mut calls = trace::last_tool_calls(&self.traces_dir, t.job_id, usize::MAX);
        for call in &calls {
            crate::feature_usage::hit(&format!("tool:{}", call.tool_name));
        }
        calls.drain(..calls.len().saturating_sub(OBSERVATIONS_PER_TURN));
        let project = memory_ui::project_of(t.repo).unwrap_or_default(); // silent-ok: no repo means empty project, Option
        let channel = t.channel.to_string();
        let record = TurnRecord {
            job: t.job_id,
            channel: &channel,
            project: &project,
            cwd: t.repo,
            prompt: t.prompt,
            result: t.result,
            error: t.error,
            calls: &calls,
            obs: &t.obs,
            turn_text_chars: self.turn_text_chars,
        };
        // record_turn logs its own ERROR `op=memory.obs.record`; the turn is unaffected.
        let _ = self.queue.with(|c| record_turn(c, &record)); // silent-ok: logged inside record_turn
    }

    /// Ends every open memory session of `channel` (rollover, `!clear`, thread delete).
    pub fn end_channel(&self, channel: u64, reason: &str) {
        let prefix = memory::store::memory_session_id(&channel.to_string(), "");
        let prefix = &prefix[..=prefix.rfind('-').unwrap_or(0)];
        let ended = self.queue.with(|c| {
            c.execute(
                "UPDATE sessions SET status = 'completed'
                 WHERE status = 'active' AND substr(memory_session_id, 1, ?2) = ?1",
                rusqlite::params![prefix, prefix.len() as i64],
            )
        });
        match ended {
            Ok(count) => {
                tracing::info!(channel, reason, count, "memory-feed: sessions completed")
            }
            Err(error) => {
                tracing::error!(op = "memory.obs.end", channel, reason, err = %error, "memory-feed: session end failed")
            }
        }
    }
}

/// `RunHooks::before_cleanup`: the CLI stdout becomes `traces/job_<id>.jsonl` (a job's last
/// spawn wins). `None` dir (no feed) or job (ping, priming) = nothing.
pub struct TraceCapture<'a> {
    pub traces_dir: Option<&'a Path>,
    pub job: Option<&'a str>,
}

impl RunHooks for TraceCapture<'_> {
    fn before_cleanup(&mut self, stdout_path: &Path, _stderr_path: &Path) {
        let (Some(dir), Some(job)) = (self.traces_dir, self.job) else {
            return;
        };
        if let Err(error) = trace::capture_job_trace(dir, job, stdout_path) {
            tracing::warn!(job, path = %stdout_path.display(), %error, "memory-feed: trace not captured");
        }
    }
}

/// [`queue::CONCURRENCY`] observer workers (none without an observer), the consolidate loop
/// (`SAENGHARNESS_CONSOLIDATE_INTERVAL_S`) and the trace prune (`STORAGE_TRACES_KEEP_DAYS`, at
/// boot then each consolidate tick).
pub fn loops(feed: &Arc<Feed>, observer: Option<Observer>, settings: &Settings) -> Vec<FeedLoop> {
    let mut out: Vec<FeedLoop> = Vec::new();
    if let Some(observer) = observer {
        let observer = Arc::new(observer);
        for _ in 0..queue::CONCURRENCY {
            let (q, o) = (feed.queue.clone(), observer.clone());
            out.push(Box::pin(async move {
                q.worker(&o, WorkerConfig::default()).await
            }));
        }
    }
    let cfg = ConsolidateConfig::from_settings(settings);
    let keep_days = trace::keep_days(settings);
    let feed = feed.clone();
    out.push(Box::pin(async move {
        let interval = Duration::from_secs(cfg.interval_s.max(1));
        tracing::info!(
            ms = interval.as_millis() as u64,
            "memory-feed: maintenance loop started"
        );
        loop {
            let f = feed.clone();
            let pruned = tokio::task::spawn_blocking(move || {
                trace::prune_traces(&f.traces_dir, keep_days, SystemTime::now())
            })
            .await
            .unwrap_or(0);
            if pruned > 0 {
                tracing::info!(count = pruned, "memory-feed: traces pruned");
            }
            tokio::time::sleep(interval).await;
            let f = feed.clone();
            if let Err(error) = tokio::task::spawn_blocking(move || {
                let _busy = common::busy::hold("consolidate");
                f.queue.with(|c| consolidate(c, now_s(), &cfg));
            })
            .await
            {
                tracing::warn!(%error, "memory-feed: consolidate failed");
            }
        }
    }));
    out
}
