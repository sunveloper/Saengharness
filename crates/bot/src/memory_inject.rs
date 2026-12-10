//! Memory injection into every backend run prompt (M4.10). Doc: `docs/memory-inject.md`.
//!
//! [`MemoryInject::turn_suffix`] builds what `run_job` appends after the prompt (new thread:
//! carry-over, context, recall, repo map under one budget; resumed: recall alone);
//! [`MemoryInject::session_prefix`] is what a runner puts in front of a fresh CLI session
//! (context plus the curated session block). All logic lives in `memory::inject`; this module
//! gathers the inputs. Blocking (SQLite, git, file walk): async callers use `spawn_blocking`.

use std::path::Path;
use std::sync::Arc;

use chrono::Local;
use common::codegraph;
use common::config::{Settings, keys};
use common::store::{Db, StoreError};
use memory::continuity::{CarryoverSettings, PendingJob, maybe_build_carryover};
use memory::inject::{
    context_block, inject_max_chars, recall_block, recall_recency_days, turn_memory,
    with_session_memory,
};
use memory::job_memory::{self, JobRecord, TurnText, job_memory_max_chars};
use rusqlite::Connection;

use crate::claude::run::log_preview;

pub const PHASE_CARRYOVER: &str = "Preparing prompt: carry-over from last thread";
pub const PHASE_JOB_MEMORY: &str = "Preparing prompt: job memory";
pub const PHASE_REPO_MAP: &str = "Preparing prompt: repo map (codegraph)";
pub const PHASE_MEMORY: &str = "Preparing prompt: memory";

/// One turn's inputs, gathered by the caller from the session stores.
pub struct Turn<'a> {
    pub channel_id: u64,
    /// The bare owner prompt (no anchor, no suffix).
    pub prompt: &'a str,
    pub new_thread: bool,
    /// The thread's bound folder (`load_pending_repo`).
    pub repo: Option<&'a str>,
    /// `!clear carryover` mute time for `repo`.
    pub muted_at: Option<f64>,
    /// Jobs still marked pending (any thread); carry-over keeps other threads on the same repo.
    /// A job id spelled in the prompt (`job <id>`) is looked up here too: a job that never
    /// finished has a marker and no `registry_turns` row.
    pub unfinished: &'a [PendingJob],
    /// The job ids the owner named in this prompt, in order ([`memory::job_memory::job_refs`]).
    pub jobs: &'a [String],
    /// The curated session block a fresh session will also carry (budget is shared).
    pub session_block: &'a str,
}

pub struct MemoryInject {
    db: Db,
    settings: Arc<Settings>,
}

impl MemoryInject {
    /// Opens `db` with the memory migrations and restamps the search index when the segmenter
    /// changed (`search::ensure_segmenter_version`, once per process).
    pub fn open(db: &Path, settings: Arc<Settings>) -> Result<Self, StoreError> {
        let mut conn = common::store::open(db, &[memory::MIGRATIONS])?;
        match memory::search::ensure_segmenter_version(&mut conn) {
            Ok(0) => {}
            Ok(rows) => tracing::info!(rows, "memory-inject: segmenter restamped"),
            Err(error) => tracing::warn!(%error, "memory-inject: segmenter check failed"),
        }
        Ok(Self {
            db: Db::new(conn),
            settings,
        })
    }

    fn max(&self) -> i64 {
        inject_max_chars(&self.settings)
    }

    /// The repo-memory project for `repo`: `None` when no repo or `[memory] exclude_projects`
    /// matches (then context and recall inject nothing; job memory, carry-over, repo map stay).
    fn repo_memory_project(&self, repo: Option<&str>, at: &str) -> Option<String> {
        let project = crate::memory_ui::project_of(repo)?;
        let globs = self.settings.list(keys::MEMORY_EXCLUDE_PROJECTS);
        if memory::obs::project_excluded(&globs, &project, repo) {
            tracing::info!(op = "memory.exclude", project = %project, r#where = at, "memory-inject: project excluded");
            return None;
        }
        Some(project)
    }

    /// The prompt suffix for this turn (no leading separator); `""` = nothing to add.
    /// `phase` gets the dashboard phase labels in order.
    pub fn turn_suffix(&self, turn: &Turn<'_>, phase: &dyn Fn(&str)) -> String {
        let project = self.repo_memory_project(turn.repo, "turn_suffix");
        let conn = self.db.conn();
        let mut carryover = String::new();
        let mut repo_map = String::new();
        // One block per named job, each inside `SAENGHARNESS_JOB_MEMORY_MAX_CHARS` (owner
        // 2026-11-15: a prompt may name several jobs); together they are the suffix's job slot.
        let job = match job_memory_max_chars(&self.settings) {
            max if max > 0 && !turn.jobs.is_empty() => {
                phase(PHASE_JOB_MEMORY);
                turn.jobs
                    .iter()
                    .map(|id| job_block(&conn, id, turn.unfinished, max))
                    .filter(|block| !block.is_empty())
                    .collect::<Vec<_>>()
                    .join(memory::inject::BLOCK_SEPARATOR)
            }
            _ => String::new(),
        };
        if turn.new_thread {
            phase(PHASE_CARRYOVER);
            carryover = maybe_build_carryover(
                &conn,
                common::repo_identity::global(),
                CarryoverSettings::from_settings(&self.settings),
                turn.repo,
                turn.channel_id,
                turn.muted_at,
                turn.unfinished,
            )
            .unwrap_or_default(); // silent-ok: no carryover is an empty string, Option
            let graph = codegraph::Settings::from_settings(&self.settings);
            if let Some(repo) = turn.repo.map(Path::new).filter(|p| p.is_dir())
                && graph.enabled
            {
                phase(PHASE_REPO_MAP);
                repo_map = codegraph::build_repo_map(repo, turn.prompt, &graph);
            }
        }
        phase(PHASE_MEMORY);
        let recall = recall_block(
            &conn,
            project.as_deref(),
            turn.prompt,
            recall_recency_days(&self.settings),
        );
        let max = self.max();
        let (suffix, sizes) = turn_memory(
            turn.new_thread,
            turn.session_block.chars().count(),
            &job,
            &carryover,
            &recall,
            &repo_map,
            max,
            |room| context_block(&conn, project.as_deref(), max, room, &Local::now()),
        );
        tracing::info!(
            channel = turn.channel_id,
            new_thread = turn.new_thread,
            project = project.as_deref().unwrap_or(""),
            job_chars = sizes.job_chars,
            carryover_chars = sizes.carryover_chars,
            memory_chars = sizes.memory_chars,
            repo_map_chars = sizes.repo_map_chars,
            len = suffix.chars().count(),
            preview = %log_preview(&suffix),
            "memory-inject: turn suffix"
        );
        suffix
    }

    /// A fresh CLI session's prompt: worker context (skipped when the turn suffix already
    /// carried it), the curated `session_block`, then `prompt`.
    pub fn session_prefix(&self, prompt: &str, repo: Option<&str>, session_block: &str) -> String {
        let project = self.repo_memory_project(repo, "session_prefix");
        let max = self.max();
        let conn = self.db.conn();
        let out = with_session_memory(prompt, session_block, max, |limit| {
            context_block(&conn, project.as_deref(), max, limit, &Local::now())
        });
        tracing::info!(
            project = project.as_deref().unwrap_or(""),
            block_chars = session_block.chars().count(),
            added = out.chars().count() - prompt.chars().count(),
            "memory-inject: session prefix"
        );
        out
    }
}

/// The named job's memory block: its recorded turn, else a running marker (a job that never
/// finished has no `registry_turns` row), plus the newest turns of its thread's transcript.
fn job_block(conn: &Connection, id: &str, running: &[PendingJob], max: i64) -> String {
    let record = memory::continuity::get_turn(conn, id)
        .map(|row| JobRecord {
            job_id: row.job_id,
            status: row.status,
            backend: row.backend,
            ts: row.ts,
            channel_id: row.channel_id,
            prompt: row.prompt,
            result: row.result,
        })
        .or_else(|| {
            running
                .iter()
                .find(|marker| marker.job_id == id)
                .map(|marker| JobRecord {
                    job_id: marker.job_id.clone(),
                    status: "running".to_owned(),
                    backend: Some(marker.backend.clone()),
                    ts: marker.started_at as i64,
                    channel_id: marker.channel_id,
                    prompt: marker.prompt.clone(),
                    result: String::new(),
                })
        });
    let Some(record) = record else {
        tracing::info!(job = id, "memory-inject: job memory unknown");
        return job_memory::job_not_found(id);
    };
    let turns: Vec<TurnText> = crate::session::transcript::load(conn, record.channel_id)
        .into_iter()
        .map(|entry| TurnText {
            prompt: entry.prompt,
            result: entry.result,
        })
        .collect();
    let block = job_memory::render_job(&record, &turns, max);
    tracing::info!(
        job = id,
        status = %record.status,
        channel = record.channel_id,
        turns = turns.len(),
        chars = block.chars().count(),
        "memory-inject: job memory"
    );
    block
}

impl MemoryInject {
    /// Whether `job_id` is a job of `repo_key`'s repo: a finished turn's row, else a running
    /// job's marker. An id no record knows, and every other repo, answer `false` — the owner is
    /// asked before such a prompt reaches the backend ([`crate::job_hold`], owner 2026-11-11).
    pub fn job_in_scope(
        &self,
        job_id: &str,
        repo_key: Option<&str>,
        unfinished: &[memory::continuity::PendingJob],
    ) -> bool {
        let Some(key) = repo_key.filter(|k| !k.is_empty()) else {
            // A thread without a folder has no job to own: every id is another repo's.
            return false;
        };
        let conn = self.db.conn();
        if let Some(turn) = memory::continuity::get_turn(&conn, job_id) {
            return turn.repo_key == key;
        }
        drop(conn);
        unfinished.iter().any(|job| {
            job.job_id == job_id
                && crate::memory_ui::project_of(job.repo_path.as_deref()).as_deref() == Some(key)
        })
    }
}
