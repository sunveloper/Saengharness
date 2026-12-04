//! Card-job plumbing shared by `!work` (`work.rs`) and the kanban runner (`kanban_runner.rs`),
//! plus the scheduler's start (ROADMAP §5.3, docs/card-job.md): bind a card thread, start its
//! turn as a watched job, await the outcome under a time limit (kill on timeout), kill a job's
//! tree, open a thread under a starter message, and the persisted loop on/off switch. The domain
//! stores (AzDO rows, kanban cards) stay in their own modules.

use std::time::Duration;

use rusqlite::{Connection, OptionalExtension};
use tokio::sync::oneshot;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use crate::dispatch::commands::JobControl;
use crate::dispatch::{Job, TurnKind};
use crate::kill_job::{JobProcs, kill_jobs};
use crate::out::{DISCORD_CHUNK_SIZE, Message, MessageRef, Out, chunk_text};
use crate::session::SessionStore;

/// One `crate::MIGRATIONS` step: the loop switches in one table, seeded from the two old homes
/// (`work_state.poll_enabled`, `kanban_state.loop_enabled`). The old rows stay, unread.
pub const SWITCH_SCHEMA: &str = "CREATE TABLE loop_switch (
    name TEXT PRIMARY KEY,
    enabled INTEGER NOT NULL
);
INSERT INTO loop_switch (name, enabled)
    SELECT 'work', poll_enabled FROM work_state WHERE id = 1;
INSERT INTO loop_switch (name, enabled)
    SELECT 'kanban', CASE WHEN value = '0' THEN 0 ELSE 1 END
    FROM kanban_state WHERE key = 'loop_enabled';";

/// A persisted loop on/off switch, one row of `loop_switch` per loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopSwitch(pub &'static str);

impl LoopSwitch {
    /// `!work on|off` (no row = `AZDO_AUTOSTART`).
    pub const WORK: Self = Self("work");
    /// `!kanban on|off` (no row = on).
    pub const KANBAN: Self = Self("kanban");

    /// The stored value; `None` = never switched.
    pub fn get(self, conn: &Connection) -> rusqlite::Result<Option<bool>> {
        conn.query_row(
            "SELECT enabled FROM loop_switch WHERE name = ?1",
            [self.0],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .map(|v| v.map(|v| v != 0))
    }

    pub fn set(self, conn: &Connection, on: bool) -> rusqlite::Result<()> {
        conn.execute(
            "INSERT INTO loop_switch (name, enabled) VALUES (?1, ?2)
             ON CONFLICT(name) DO UPDATE SET enabled = excluded.enabled",
            rusqlite::params![self.0, on as i64],
        )?;
        tracing::info!(name = self.0, on, "card-job: loop switch saved");
        Ok(())
    }
}

/// What a card thread is pinned to before its first turn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadPin<'a> {
    pub backend: &'a str,
    /// The turn cwd (pending repo).
    pub repo: &'a str,
    /// `None` = leave the thread's model as it is.
    pub model: Option<&'a str>,
    /// `None` = leave the thread's effort as it is.
    pub effort: Option<&'a str>,
}

/// Pins backend, repo and, when given, model and effort on `thread`. A refused backend or
/// effort logs and the rest is still bound.
pub fn bind(sessions: &SessionStore, thread: u64, pin: &ThreadPin<'_>) {
    if !sessions.set_backend(thread, pin.backend) {
        tracing::warn!(
            thread,
            backend = pin.backend,
            reason = "set_backend refused, old backend kept",
            "card-job: backend not pinned"
        );
    }
    sessions.save_pending_repo(thread, pin.repo);
    sessions.set_card(thread);
    if pin.model.is_some() {
        sessions.set_model(thread, pin.model);
    }
    if pin.effort.is_some() && !sessions.set_effort(thread, pin.effort) {
        tracing::warn!(
            thread,
            effort = pin.effort,
            reason = "unknown effort, stored none",
            "card-job: effort not accepted"
        );
    }
}

/// A job receiver: `(is_error, result)` once the job ends.
pub type Done = oneshot::Receiver<(bool, String)>;

/// Queues `prompt` as a bot-typed job in `channel` (the live ⏳ progress card, phases, usage,
/// like an owner message). `new_thread` = the thread was just opened for this turn. `None` =
/// a bad channel id or the runner is gone.
pub fn start_watched(
    jobs: &dyn JobControl,
    channel: u64,
    prompt: impl Into<String>,
    new_thread: bool,
) -> Option<(String, Done)> {
    let Some(id) = Id::<ChannelMarker>::new_checked(channel) else {
        tracing::error!(
            channel,
            reason = "channel id 0",
            "card-job: job not started"
        );
        return None;
    };
    let started = jobs.start_watched(Job {
        new_thread,
        ..Job::synthetic(id, prompt, TurnKind::Bot)
    });
    match &started {
        Some((job, _)) => tracing::info!(channel, job = %job, new_thread, "card-job: job queued"),
        None => tracing::warn!(
            channel,
            reason = "job runner refused or gone",
            "card-job: job not started"
        ),
    }
    started
}

/// Kills `job`'s registered process tree (owner-kill mark first). Blocking.
pub fn kill(procs: &JobProcs, job: &str) {
    let report = kill_jobs(
        procs,
        &[job.to_owned()],
        Vec::new(),
        common::process::kill_process_tree,
    );
    tracing::info!(job, killed = ?report.killed, pid_missing = report.any_pid_missing, "card-job: job kill");
}

/// How a watched turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnOutcome {
    /// The reply text.
    Done(String),
    /// The job ended in error; its result text (the job posted it in the thread already).
    Failed(String),
    /// The result sender was dropped without a result.
    Dropped,
    /// `limit` passed; `kill` ran.
    TimedOut,
}

/// Waits for `done` up to `limit`. On timeout runs `kill` off the async runtime (a tree kill
/// blocks) and returns [`TurnOutcome::TimedOut`].
pub async fn await_turn(
    done: Done,
    limit: Duration,
    kill: Box<dyn FnOnce() + Send>,
) -> TurnOutcome {
    match tokio::time::timeout(limit, done).await {
        Ok(Ok((false, reply))) => TurnOutcome::Done(reply),
        Ok(Ok((true, reply))) => TurnOutcome::Failed(reply),
        Ok(Err(e)) => {
            tracing::warn!(error = %e, reason = "result sender dropped", "card-job: turn ended without a result");
            TurnOutcome::Dropped
        }
        Err(_) => {
            tracing::warn!(
                secs = limit.as_secs(),
                next = "kill",
                "card-job: turn timed out"
            );
            if let Err(e) = tokio::task::spawn_blocking(kill).await {
                tracing::error!(error = %e, reason = "kill task panicked", "card-job: kill failed");
            }
            TurnOutcome::TimedOut
        }
    }
}

/// ROADMAP3 M2: opens a repo thread the way the dashboard's `My Computer` button does
/// (`explorer::open_thread`): a ⏳ wait embed in `channel` first, then `ping` (the backend's
/// pre-open ping, blocking work already moved off the runtime by the caller), the thread named
/// `title` created on that embed, the embed deleted. An error ping or a refused create posts one
/// ❌ line in `channel` and returns `None`. `backend_label` = the backend's display name.
pub async fn open_repo_thread(
    out: &Out,
    channel: Id<ChannelMarker>,
    backend_label: &str,
    path: &str,
    title: &str,
    ping: impl std::future::Future<Output = String>,
) -> Option<Id<ChannelMarker>> {
    let name = crate::dispatch::leaf(path).to_owned();
    let wait = Message {
        embeds: vec![crate::live_progress::backend_switch_embed(
            backend_label,
            backend_label,
            &crate::live_progress::clock_now(),
            None,
            Some(&crate::t!(
                th: format!("⏳ กำลังเปิด thread: {name}"),
                en: format!("⏳ Opening thread: {name}")
            )),
            Some(&crate::t!(
                th: format!("ทดสอบการเชื่อมต่อ {backend_label}"),
                en: format!("Testing the connection to {backend_label}")
            )),
        )],
        delete_button: crate::out::DeleteButton::Never,
        ..Message::default()
    };
    let wait = match out.send(channel, &wait).await {
        Ok(id) => Some(MessageRef {
            channel,
            message: id,
        }),
        Err(error) => {
            tracing::warn!(%error, "card-job: wait card not sent");
            None
        }
    };
    let say = |text: String| async move {
        let message = Message {
            content: text,
            ..Message::default()
        };
        if let Err(error) = out.send(channel, &message).await {
            tracing::warn!(%error, channel = channel.get(), "card-job: reply failed");
        }
    };
    let ping = ping.await;
    let mut thread = None;
    if crate::kill_job::is_error_result(&ping) {
        tracing::warn!(
            backend = backend_label,
            path,
            "card-job: ping failed; no thread"
        );
        say(crate::t!(
            th: format!("❌ ไม่สามารถสร้าง thread ได้ เพราะเชื่อมต่อ `{backend_label}` ไม่สำเร็จ:\n{ping}"),
            en: format!("❌ Could not create the thread: connecting to `{backend_label}` failed:\n{ping}")
        ))
        .await;
    } else if let Some(wait) = wait {
        match out.create_thread_from_message(wait, title).await {
            Ok(id) => thread = Some(id),
            Err(error) => {
                tracing::warn!(%error, "card-job: thread not created");
                say(crate::t!(
                    th: format!("❌ ไม่สามารถสร้าง thread ได้: {error}"),
                    en: format!("❌ Could not create the thread: {error}")
                ))
                .await;
            }
        }
    } else {
        say(crate::t!(
            th: "❌ ไม่สามารถสร้าง thread ได้: ส่งการ์ดรอไม่สำเร็จ",
            en: "❌ Could not create the thread: the waiting card was not sent"
        )
        .to_owned())
        .await;
    }
    if let Some(wait) = wait
        && let Err(error) = out.delete(wait).await
    {
        tracing::warn!(%error, "card-job: wait card delete failed");
    }
    let thread = thread?;
    tracing::info!(thread = thread.get(), path, "card-job: repo thread opened");
    Some(thread)
}

/// Posts `starter` in `main` (split at the Discord limit) and opens a thread named `name` on its
/// last message. `None` = a send or the thread create was refused (logged).
pub async fn open_starter_thread(out: &Out, main: u64, starter: &str, name: &str) -> Option<u64> {
    let Some(channel) = Id::<ChannelMarker>::new_checked(main) else {
        tracing::error!(
            main,
            name,
            reason = "main channel id 0",
            "card-job: thread not opened"
        );
        return None;
    };
    let mut last = None;
    for chunk in chunk_text(starter, DISCORD_CHUNK_SIZE) {
        let message = Message {
            content: chunk,
            ..Message::default()
        };
        match out.send(channel, &message).await {
            Ok(id) => last = Some(id),
            Err(e) => {
                tracing::warn!(main, name, error = %e, next = "no thread", "card-job: starter not sent");
                return None;
            }
        }
    }
    let target = MessageRef {
        channel,
        message: last?,
    };
    match out.create_thread_from_message(target, name).await {
        Ok(thread) => {
            tracing::info!(main, thread = thread.get(), name, "card-job: thread opened");
            Some(thread.get())
        }
        Err(e) => {
            tracing::error!(main, name, error = %e, "card-job: thread not opened");
            None
        }
    }
}
