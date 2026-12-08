// From claude-mem (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Observer queue (M4.9): a finished turn becomes rows in `memory_queue` (one `observe` per
//! tool call, then one `summarize`); workers run them through the [`Observer`] chain and store
//! the result. Rows survive a restart: `running` goes back to `pending` at [`Queue::open`].
//! Doc: `docs/memory-feed.md`.

use common::store::Db;
use std::any::Any;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::experience::trace::ToolCall;
use crate::observer::{ObserveRequest, Observer, Outcome, SummaryRequest, ToolEvent};
use crate::store::{
    self, NewObservation, NewSummary, NewToolUse, NewUserPrompt, cap_chars, memory_session_id,
};

/// The queue table. Not in `crate::MIGRATIONS` until the lead appends it.
pub const SCHEMA: &str = "
CREATE TABLE memory_queue (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('observe', 'summarize', 'end')),
    session TEXT NOT NULL,
    project TEXT NOT NULL,
    payload TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'running', 'failed')),
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at_epoch INTEGER NOT NULL,
    updated_at_epoch INTEGER NOT NULL
);
CREATE INDEX memory_queue_status ON memory_queue (status, session, id);
";

/// Workers the bot runs.
pub const CONCURRENCY: usize = 2;
/// Extra tries of a failed row before it stays `failed`.
pub const RETRIES: i64 = 2;
/// Caps of the summary prompt and message, in chars.
pub const PROMPT_MAX_CHARS: usize = 4000;
pub const MESSAGE_MAX_CHARS: usize = 12000;
/// `failed` rows older than this are dropped at [`Queue::open`].
const FAILED_KEEP_MS: i64 = 7 * 86_400_000;

/// One finished turn to feed.
pub struct TurnFeed<'a> {
    /// The Discord channel id, as text.
    pub channel: &'a str,
    /// The repo key (`""` = no repo bound).
    pub project: &'a str,
    pub cwd: Option<&'a str>,
    pub prompt: &'a str,
    /// The turn's reply (summary input).
    pub last_message: &'a str,
    /// The turn's last tool calls, oldest first.
    pub calls: &'a [ToolCall],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Observe,
    Summarize,
    /// Mark the session completed (rollover, `!clear`, thread delete).
    End,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Observe => "observe",
            Kind::Summarize => "summarize",
            Kind::End => "end",
        }
    }

    fn parse(s: &str) -> Kind {
        match s {
            "observe" => Kind::Observe,
            "summarize" => Kind::Summarize,
            _ => Kind::End,
        }
    }
}

/// A claimed row.
#[derive(Debug, Clone)]
pub struct Job {
    pub id: i64,
    pub kind: Kind,
    pub session: String,
    pub project: String,
    pub payload: Value,
    pub attempts: i64,
}

/// What [`Queue::run_one`] did with the row it took.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Stored (or nothing to store); row deleted.
    Done,
    /// Failed; back to `pending` for another try.
    Retry,
    /// Failed past [`RETRIES`]; row kept as `failed`.
    Failed,
}

/// Worker timing.
#[derive(Debug, Clone, Copy)]
pub struct WorkerConfig {
    /// Re-check for rows this often even without a wake-up.
    pub idle_poll: Duration,
    /// Pause after a failed row (links down).
    pub retry_delay: Duration,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            idle_poll: Duration::from_secs(5),
            retry_delay: Duration::from_secs(30),
        }
    }
}

/// The queue: one DB handle plus the workers' wake-up.
pub struct Queue {
    conn: Arc<Db>,
    wake: Notify,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn text_of(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// The text of a caught panic payload.
fn panic_text(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-text panic".to_owned())
}

impl Queue {
    /// Takes an open connection (schema applied); stamps the segmenter version, resumes
    /// `running` rows as `pending` and drops old `failed` rows.
    pub fn open(mut conn: Connection) -> rusqlite::Result<Queue> {
        crate::search::ensure_segmenter_version(&mut conn)?;
        let now = now_ms();
        let (resumed, dropped) = common::store::write(&mut conn, |tx| {
            let resumed = tx.execute(
                "UPDATE memory_queue SET status = 'pending', updated_at_epoch = ?1
                 WHERE status = 'running'",
                [now],
            )?;
            let dropped = tx.execute(
                "DELETE FROM memory_queue WHERE status = 'failed' AND updated_at_epoch < ?1",
                [now - FAILED_KEEP_MS],
            )?;
            Ok((resumed, dropped))
        })?;
        let pending: i64 = conn.query_row(
            "SELECT COUNT(*) FROM memory_queue WHERE status = 'pending'",
            [],
            |r| r.get(0),
        )?;
        tracing::info!(
            count = pending,
            resumed,
            dropped,
            "memory-feed: queue opened"
        );
        Ok(Queue {
            conn: Arc::new(Db::new(conn)),
            wake: Notify::new(),
        })
    }

    /// Runs `f` on the queue's connection (tests, the bot's experience write). Blocking: call it
    /// off the async threads.
    pub fn with<T>(&self, f: impl FnOnce(&mut Connection) -> T) -> T {
        f(&mut self.conn.conn())
    }

    /// Runs `f` on the connection in `spawn_blocking`, so a busy DB never stalls the runtime; the
    /// lock is taken and dropped inside the blocking task. A panic in `f` resumes here. A cancelled
    /// task means the runtime is shutting down (nothing aborts it): this never resolves, the row
    /// stays `running` and `Queue::open` resumes it as `pending` at the next boot.
    async fn db<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> T + Send + 'static,
    ) -> T {
        let conn = self.conn.clone();
        match tokio::task::spawn_blocking(move || f(&mut conn.conn())).await {
            Ok(value) => value,
            Err(error) => match error.try_into_panic() {
                Ok(payload) => panic::resume_unwind(payload),
                Err(error) => {
                    tracing::info!(
                        op = "memory_feed.db",
                        %error,
                        reason = "runtime shutting down",
                        next = "row stays running; resumed as pending at next open",
                        "memory-feed: DB task cancelled"
                    );
                    std::future::pending::<T>().await
                }
            },
        }
    }

    /// Opens (or reopens) the turn's session, stores the prompt, queues one `observe` per call
    /// and one `summarize`, all in one transaction. Returns the rows queued.
    pub fn enqueue_turn(&self, turn: &TurnFeed<'_>) -> rusqlite::Result<usize> {
        let session = memory_session_id(turn.channel, turn.project);
        let prompt = cap_chars(turn.prompt, PROMPT_MAX_CHARS);
        let now = now_ms();
        let (count, prompt_number) = common::store::write(&mut self.conn.conn(), |tx| {
            store::create_session_in(tx, &session, &session, turn.project, Some(&prompt))?;
            let prompt_number: i64 = tx.query_row(
                "SELECT COUNT(*) + 1 FROM user_prompts WHERE memory_session_id = ?1",
                [&session],
                |r| r.get(0),
            )?;
            store::insert_user_prompt_in(
                tx,
                &NewUserPrompt {
                    content_session_id: session.clone(),
                    memory_session_id: session.clone(),
                    project: turn.project.to_owned(),
                    prompt_number,
                    prompt_text: prompt.clone(),
                    created_at_epoch: Some(now),
                },
            )?;
            let mut rows: Vec<(Kind, Value)> = turn
                .calls
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let id = if c.tool_use_id.is_empty() {
                        format!("{session}-{prompt_number}-{i}")
                    } else {
                        c.tool_use_id.clone()
                    };
                    let payload = json!({
                        "user_prompt": prompt, "prompt_number": prompt_number, "cwd": turn.cwd,
                        "tool_name": c.tool_name, "tool_input": text_of(&c.tool_input),
                        "tool_output": text_of(&c.tool_response), "tool_use_id": id,
                        "created_at_epoch_ms": now,
                    });
                    (Kind::Observe, payload)
                })
                .collect();
            rows.push((
                Kind::Summarize,
                json!({
                    "user_prompt": prompt, "prompt_number": prompt_number,
                    "last_assistant_message": cap_chars(turn.last_message, MESSAGE_MAX_CHARS),
                }),
            ));
            tx.execute(
                "UPDATE sessions SET status = 'active' WHERE memory_session_id = ?1",
                [&session],
            )?;
            Ok((
                insert_rows(tx, &session, turn.project, &rows, now)?,
                prompt_number,
            ))
        })?;
        tracing::info!(
            session = %session,
            channel = turn.channel,
            count,
            prompt_number,
            "memory-feed: turn queued"
        );
        self.wake.notify_waiters();
        Ok(count)
    }

    /// Queues an `end` row for every active session of `channel`. Returns the rows queued.
    pub fn enqueue_end(&self, channel: &str, reason: &str) -> rusqlite::Result<usize> {
        let prefix = memory_session_id(channel, "");
        let prefix = &prefix[..=prefix.rfind('-').unwrap_or(0)];
        let now = now_ms();
        let n = common::store::write(&mut self.conn.conn(), |tx| {
            let sessions: Vec<(String, String)> = tx
                .prepare(
                    "SELECT memory_session_id, project FROM sessions
                     WHERE status = 'active' AND substr(memory_session_id, 1, ?2) = ?1",
                )?
                .query_map(params![prefix, prefix.len() as i64], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?
                .collect::<rusqlite::Result<_>>()?;
            for (session, project) in &sessions {
                insert_rows(
                    tx,
                    session,
                    project,
                    &[(Kind::End, json!({"reason": reason}))],
                    now,
                )?;
            }
            Ok(sessions.len())
        })?;
        tracing::info!(
            channel,
            reason,
            count = n,
            "memory-feed: session end queued"
        );
        self.wake.notify_waiters();
        Ok(n)
    }

    /// Takes the oldest `pending` row whose session has no `running` row and no older `pending`
    /// row (per-session order), marking it `running`.
    pub fn claim(&self) -> rusqlite::Result<Option<Job>> {
        claim_in(&mut self.conn.conn())
    }

    /// (pending, running, failed) row counts.
    pub fn counts(&self) -> rusqlite::Result<(i64, i64, i64)> {
        self.conn.conn().query_row(
            "SELECT COALESCE(SUM(status = 'pending'), 0), COALESCE(SUM(status = 'running'), 0),
                    COALESCE(SUM(status = 'failed'), 0) FROM memory_queue",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
    }

    /// Claims one row, runs it, records the outcome. `None` = nothing claimable. DB work runs in
    /// `spawn_blocking`; a panic while running the row counts as a failed attempt.
    pub async fn run_one(&self, observer: &Observer) -> rusqlite::Result<Option<Step>> {
        let Some(job) = self.db(claim_in).await? else {
            return Ok(None);
        };
        let result = match AssertUnwindSafe(self.process(observer, &job))
            .catch_unwind()
            .await
        {
            Ok(result) => result,
            Err(payload) => {
                let error = format!("panic: {}", panic_text(&*payload));
                tracing::error!(
                    session = %job.session, kind = job.kind.as_str(), id = job.id, %error,
                    "memory-feed: row panicked"
                );
                Err(error)
            }
        };
        self.db(move |c| finish_in(c, &job, result)).await.map(Some)
    }

    /// Runs the row; what it stores commits in one transaction with the row's delete, so a
    /// retry never stores twice.
    async fn process(&self, observer: &Observer, job: &Job) -> Result<(), String> {
        let p = &job.payload;
        let s = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
        let prompt_number = p.get("prompt_number").and_then(Value::as_i64).unwrap_or(1);
        let (id, session, project) = (job.id, job.session.clone(), job.project.clone());
        match job.kind {
            Kind::End => {
                self.db(move |c| {
                    common::store::write(c, |tx| {
                        tx.execute(
                            "UPDATE sessions SET status = 'completed' WHERE memory_session_id = ?1",
                            [&session],
                        )?;
                        delete_row(tx, id)
                    })
                })
                .await
                .map_err(|e| e.to_string())?;
                tracing::info!(session = %job.session, reason = %s("reason"), "memory-feed: session completed");
                Ok(())
            }
            Kind::Observe => {
                let event = ToolEvent {
                    tool_name: s("tool_name"),
                    tool_input: s("tool_input"),
                    tool_output: s("tool_output"),
                    created_at_epoch_ms: p
                        .get("created_at_epoch_ms")
                        .and_then(Value::as_i64)
                        .unwrap_or_else(now_ms),
                    cwd: p.get("cwd").and_then(Value::as_str).map(str::to_owned),
                };
                let outcome = observer
                    .observe(&ObserveRequest {
                        user_prompt: s("user_prompt"),
                        prompt_number: prompt_number as u32,
                        prior_context: String::new(),
                        event: event.clone(),
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                let tool_use_id = s("tool_use_id");
                let stored = self
                    .db(move |c| {
                        common::store::write(c, |tx| {
                            let mut stored = Vec::new();
                            if let Outcome::Parsed { parsed, .. } = &outcome {
                                for o in &parsed.observations {
                                    let obs = NewObservation {
                                        memory_session_id: session.clone(),
                                        project: project.clone(),
                                        obs_type: o.kind.clone(),
                                        // silent-ok: Option, an untitled observation stores an empty title
                                        title: o.title.clone().unwrap_or_default(),
                                        subtitle: o.subtitle.clone(),
                                        narrative: o.narrative.clone(),
                                        facts: o.facts.clone(),
                                        concepts: o.concepts.clone(),
                                        files_read: o.files_read.clone(),
                                        files_modified: o.files_modified.clone(),
                                        prompt_number,
                                        discovery_tokens: 0,
                                        created_at_epoch: Some(event.created_at_epoch_ms),
                                    };
                                    if let Some((id, fresh)) =
                                        store::insert_observation_in(tx, &obs)?
                                    {
                                        stored.push((obs, id, fresh));
                                    }
                                }
                            }
                            store::insert_tool_use_in(
                                tx,
                                &NewToolUse {
                                    tool_use_id: tool_use_id.clone(),
                                    content_session_id: session.clone(),
                                    memory_session_id: session.clone(),
                                    project: project.clone(),
                                    tool_name: event.tool_name.clone(),
                                    tool_input: event.tool_input.clone(),
                                    tool_response: event.tool_output.clone(),
                                    cwd: event.cwd.clone(),
                                    prompt_number,
                                    observation_id: stored.first().map(|(_, id, _)| *id),
                                    created_at_epoch: Some(event.created_at_epoch_ms),
                                },
                            )?;
                            delete_row(tx, id)?;
                            Ok(stored)
                        })
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                for (obs, id, fresh) in &stored {
                    store::log_observation(obs, *id, *fresh);
                }
                Ok(())
            }
            Kind::Summarize => {
                let outcome = observer
                    .summarize(&SummaryRequest {
                        user_prompt: s("user_prompt"),
                        prompt_number: prompt_number as u32,
                        prior_context: String::new(),
                        last_assistant_message: s("last_assistant_message"),
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                let Outcome::Parsed { parsed, .. } = outcome else {
                    return Ok(());
                };
                let Some(sum) = parsed.summary.filter(|s| !s.skipped) else {
                    return Ok(());
                };
                let summary = NewSummary {
                    memory_session_id: session,
                    project,
                    request: sum.request,
                    investigated: sum.investigated,
                    learned: sum.learned,
                    completed: sum.completed,
                    next_steps: sum.next_steps,
                    notes: sum.notes,
                    prompt_number,
                    ..Default::default()
                };
                let row = self
                    .db(move |c| {
                        common::store::write(c, |tx| {
                            let row = store::insert_summary_in(tx, &summary)?;
                            delete_row(tx, id)?;
                            Ok(row)
                        })
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                tracing::info!(session = %job.session, project = %job.project, id = row, "memory-store: summary stored");
                Ok(())
            }
        }
    }

    /// One worker: runs rows until the process ends; sleeps on an empty queue (woken by an
    /// enqueue or `idle_poll`) and `retry_delay` after a failed row.
    pub async fn worker(&self, observer: &Observer, cfg: WorkerConfig) {
        loop {
            let pause = match self.run_one(observer).await {
                Ok(Some(Step::Done)) => continue,
                Ok(Some(_)) => cfg.retry_delay,
                Ok(None) => {
                    let _ = tokio::time::timeout(cfg.idle_poll, self.wake.notified()).await;
                    continue;
                }
                Err(error) => {
                    tracing::warn!(%error, reason = "queue DB error", "memory-feed: worker paused");
                    cfg.retry_delay
                }
            };
            tokio::time::sleep(pause).await;
        }
    }
}

fn claim_in(conn: &mut Connection) -> rusqlite::Result<Option<Job>> {
    let now = now_ms();
    common::store::write(conn, |tx| {
        let job = tx
            .query_row(
                "SELECT q.id, q.kind, q.session, q.project, q.payload, q.attempts
                 FROM memory_queue q
                 WHERE q.status = 'pending'
                   AND NOT EXISTS (SELECT 1 FROM memory_queue r WHERE r.session = q.session
                        AND (r.status = 'running' OR (r.status = 'pending' AND r.id < q.id)))
                 ORDER BY q.id LIMIT 1",
                [],
                |r| {
                    let payload: String = r.get(4)?;
                    Ok(Job {
                        id: r.get(0)?,
                        kind: Kind::parse(&r.get::<_, String>(1)?),
                        session: r.get(2)?,
                        project: r.get(3)?,
                        payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
                        attempts: r.get(5)?,
                    })
                },
            )
            .optional()?;
        if let Some(job) = &job {
            tx.execute(
                "UPDATE memory_queue SET status = 'running', updated_at_epoch = ?2 WHERE id = ?1",
                params![job.id, now],
            )?;
        }
        Ok(job)
    })
}

fn delete_row(tx: &rusqlite::Transaction<'_>, id: i64) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM memory_queue WHERE id = ?1", [id])
        .map(drop)
}

fn finish_in(
    conn: &mut Connection,
    job: &Job,
    result: Result<(), String>,
) -> rusqlite::Result<Step> {
    let now = now_ms();
    let kind = job.kind.as_str();
    let step = match &result {
        Ok(()) => Step::Done,
        Err(_) if job.attempts >= RETRIES => Step::Failed, // silent-ok: error stored in last_error and logged below
        Err(_) => Step::Retry, // silent-ok: error stored in last_error and logged below
    };
    let error = result.as_ref().err().cloned();
    common::store::write(conn, |tx| match step {
        Step::Done => delete_row(tx, job.id),
        Step::Retry | Step::Failed => tx
            .execute(
                "UPDATE memory_queue SET status = ?2, attempts = attempts + 1, last_error = ?3,
                     updated_at_epoch = ?4 WHERE id = ?1",
                params![
                    job.id,
                    if step == Step::Failed {
                        "failed"
                    } else {
                        "pending"
                    },
                    error,
                    now
                ],
            )
            .map(drop),
    })?;
    match (step, &error) {
        (Step::Done, _) => {
            tracing::debug!(session = %job.session, kind, id = job.id, "memory-feed: row done")
        }
        (Step::Retry, Some(e)) => tracing::warn!(
            session = %job.session, kind, id = job.id, attempt = job.attempts + 1, error = %e,
            outcome = "retry", "memory-feed: row failed"
        ),
        (_, e) => tracing::warn!(
            session = %job.session, kind, id = job.id, error = %e.as_deref().unwrap_or(""),
            outcome = "failed", reason = "retries used up", "memory-feed: row failed"
        ),
    }
    Ok(step)
}

fn insert_rows(
    tx: &rusqlite::Transaction<'_>,
    session: &str,
    project: &str,
    rows: &[(Kind, Value)],
    now: i64,
) -> rusqlite::Result<usize> {
    let mut stmt = tx.prepare(
        "INSERT INTO memory_queue (kind, session, project, payload, created_at_epoch, updated_at_epoch)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
    )?;
    for (kind, payload) in rows {
        stmt.execute(params![
            kind.as_str(),
            session,
            project,
            payload.to_string(),
            now
        ])?;
    }
    Ok(rows.len())
}
