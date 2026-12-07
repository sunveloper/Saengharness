//! Stateful half of live progress: the per-thread preference, the live-card registry, the
//! offer card, the auto-off timer, the tick loop and `STREAM_NARRATION` posts.

use common::config::keys;
use common::store::Db;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use twilight_model::channel::message::component::{
    ActionRow, Button, ButtonStyle, Container, TextDisplay,
};
use twilight_model::channel::message::{Component, Embed, EmojiReactionType};
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use super::{COLOR, PROGRESS_COMMAND, Parser, activity, assistant_blocks, progress_embed, text_of};
use crate::cards::{PREFIX, disable_buttons};
use crate::claude::usage::Limits;
use crate::jobs::summary::Summary;
use crate::out::edit_queue::EditQueue;
use crate::out::{DISCORD_CHUNK_SIZE, DeleteButton, Edit, Error, Message, MessageRef, chunk_text};
use crate::router::Click;

/// Tables this module owns; `CREATE ... IF NOT EXISTS`, so running it on every open is safe.
pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS live_cards(
    job_id TEXT PRIMARY KEY,
    channel_id INTEGER NOT NULL,
    message_id INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS live_progress_pref(
    channel_id INTEGER PRIMARY KEY,
    enabled INTEGER NOT NULL
);";

/// Custom-id kind of the offer card's buttons (`saengharness:progress:<on|off>`).
pub const OFFER_KIND: &str = "progress";
pub const CLICK_ON: &str = "saengharness:progress:on";
pub const CLICK_OFF: &str = "saengharness:progress:off";

fn on_text() -> &'static str {
    crate::t!(
        th: "📡 เปิด live progress แล้ว (ค้างไว้ทั้งเธรด) — ปิดด้วย `!progress off`",
        en: "📡 Live progress on (stays on for this thread) — turn off with `!progress off`",
    )
}

fn off_text() -> &'static str {
    crate::t!(
        th: "🚫 ปิด live progress แล้ว — เปิดใหม่ด้วย `!progress on`",
        en: "🚫 Live progress off — turn on again with `!progress on`",
    )
}

fn decline_text() -> &'static str {
    crate::t!(
        th: "🚫 ไม่เปิด live progress — เปิดทีหลังได้ด้วย `!progress on`",
        en: "🚫 Live progress stays off — turn on later with `!progress on`",
    )
}

/// What the module reads from the settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// `LIVE_CLI_PROGRESS_INTERVAL_S` (5, floor 1): least tick spacing; [`LiveProgress::tick`]
    /// stretches it with the open cards.
    pub interval: Duration,
    /// `LIVE_PROGRESS_OFFER_AFTER_S` (300, floor 30): job age before the offer card.
    pub offer_after: Duration,
    /// `LIVE_PROGRESS_AUTO_OFF_AFTER_S` (300, floor 0; 0 = never): opt-in expiry after a job.
    pub auto_off_after: Duration,
    /// `LIVE_CLI_PROGRESS` (true): a thread with no stored choice.
    pub default_on: bool,
    /// `STREAM_NARRATION` (false): post the backend's text between tool calls.
    pub stream_narration: bool,
    /// Idle gap that flushes a pending narration block (2.0 s).
    pub narration_idle: Duration,
    /// `SUB_AGENT_DONE_NOTICE` (false): post `✅ sub agent .. finished`; failed/stopped lines
    /// always post.
    pub sub_agent_done_notice: bool,
    /// `SUB_AGENT_ERROR_MAX_CHARS` (400, 1..=1800): error chars in a failed line's code block.
    pub sub_agent_error_max: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(5),
            offer_after: Duration::from_secs(300),
            auto_off_after: Duration::from_secs(300),
            default_on: true,
            stream_narration: false,
            narration_idle: Duration::from_secs(2),
            sub_agent_done_notice: false,
            sub_agent_error_max: 400,
        }
    }
}

impl Settings {
    pub fn from_settings(settings: &common::config::Settings) -> Self {
        let secs = |key, min| Duration::from_secs_f64(settings.float(key, min));
        Self {
            interval: secs(keys::LIVE_CLI_PROGRESS_INTERVAL_S, 1.0),
            offer_after: secs(keys::LIVE_PROGRESS_OFFER_AFTER_S, 30.0),
            auto_off_after: secs(keys::LIVE_PROGRESS_AUTO_OFF_AFTER_S, 0.0),
            default_on: settings.bool(keys::LIVE_CLI_PROGRESS),
            stream_narration: settings.bool(keys::STREAM_NARRATION),
            sub_agent_done_notice: settings.bool(keys::SUB_AGENT_DONE_NOTICE),
            sub_agent_error_max: settings.int(keys::SUB_AGENT_ERROR_MAX_CHARS, 1, 1800) as usize,
            ..Self::default()
        }
    }
}

/// Narration streamed for one job: the joined text and the chain of posts still landing.
#[derive(Default)]
struct Narration {
    text: String,
    chain: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct Memory {
    /// Threads that already got the offer card (once per thread per process).
    offered: HashSet<Id<ChannelMarker>>,
    offer_cards: HashMap<Id<ChannelMarker>, MessageRef>,
    auto_off: HashMap<Id<ChannelMarker>, JoinHandle<()>>,
    narration: HashMap<String, Narration>,
    /// Jobs whose narration hides `<llm_feedback>` blocks ([`LiveProgress::hide_feedback`]).
    hide_feedback: HashSet<String>,
}

/// One per process: see the module doc.
// ponytail: SQLite calls run on the async worker thread, fine for a row per job or click;
// move them to spawn_blocking if the bot database ever gets slow.
pub struct LiveProgress {
    db: Db,
    settings: Settings,
    queue: EditQueue,
    memory: Mutex<Memory>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn raw(id: u64) -> i64 {
    i64::try_from(id).unwrap_or(i64::MAX)
}

impl LiveProgress {
    /// `conn` must hold [`SCHEMA`].
    pub fn new(conn: Connection, settings: Settings, queue: EditQueue) -> Arc<Self> {
        Arc::new(Self {
            db: Db::new(conn),
            settings,
            queue,
            memory: Mutex::default(),
        })
    }

    pub fn queue(&self) -> &EditQueue {
        &self.queue
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Spacing of the next card tick: `interval`, stretched to open cards x the edit queue's
    /// global spacing so the ticks together never fill the queue (owner 2026-11-01, gate B).
    pub fn tick(&self) -> Duration {
        let open: i64 = self
            .db
            .conn()
            .query_row("SELECT COUNT(*) FROM live_cards", [], |row| row.get(0))
            .unwrap_or_else(|error| {
                tracing::warn!(error = %error, "progress: card count not read; base tick");
                0
            });
        let open = u32::try_from(open).unwrap_or(u32::MAX);
        self.settings
            .interval
            .max(self.queue.timing().global_interval.saturating_mul(open))
    }

    // --- preference: the one resolver -------------------------------------------------

    /// Whether `channel` shows the live card: its stored choice, else `LIVE_CLI_PROGRESS`.
    pub fn enabled(&self, channel: Id<ChannelMarker>) -> bool {
        let stored = self
            .db
            .conn()
            .query_row(
                "SELECT enabled FROM live_progress_pref WHERE channel_id = ?1",
                [raw(channel.get())],
                |row| row.get::<_, bool>(0),
            )
            .optional();
        match stored {
            Ok(Some(enabled)) => enabled,
            Ok(None) => self.settings.default_on,
            Err(error) => {
                tracing::warn!(
                    channel = channel.get(),
                    default_on = self.settings.default_on,
                    error = %error,
                    "progress: pref not read, using default"
                );
                self.settings.default_on
            }
        }
    }

    pub fn set(&self, channel: Id<ChannelMarker>, enabled: bool) {
        let result = self.db.conn().execute(
            "INSERT OR REPLACE INTO live_progress_pref(channel_id, enabled) VALUES (?1, ?2)",
            params![raw(channel.get()), enabled],
        );
        match result {
            Ok(_) => tracing::info!(channel = channel.get(), enabled, "progress: pref set"),
            Err(error) => tracing::warn!(
                channel = channel.get(),
                enabled,
                error = %error,
                "progress: pref not saved"
            ),
        }
    }

    /// Drops the stored choice: the thread follows `LIVE_CLI_PROGRESS` again.
    pub fn clear(&self, channel: Id<ChannelMarker>) {
        let result = self.db.conn().execute(
            "DELETE FROM live_progress_pref WHERE channel_id = ?1",
            [raw(channel.get())],
        );
        match result {
            Ok(_) => tracing::info!(channel = channel.get(), "progress: pref cleared"),
            Err(error) => tracing::warn!(
                channel = channel.get(),
                error = %error,
                "progress: pref not cleared"
            ),
        }
    }

    /// `!progress [on|off]`: the reply text. No (or another) argument answers the status.
    pub async fn progress_command(&self, channel: Id<ChannelMarker>, arg: &str) -> String {
        let arg = arg.trim().to_lowercase();
        tracing::info!(channel = channel.get(), arg = %arg, "progress: command");
        match arg.as_str() {
            "on" => {
                self.cancel_auto_off(channel);
                self.set(channel, true);
                on_text().to_owned()
            }
            "off" => {
                self.cancel_auto_off(channel);
                self.set(channel, false);
                self.delete_offer_card(channel).await;
                off_text().to_owned()
            }
            _ => status_text(self.enabled(channel)),
        }
    }

    // --- live-card registry -----------------------------------------------------------

    /// Records the ⏳ card of `job` so a restart can sweep it.
    pub fn register_card(&self, job: &str, card: MessageRef) {
        let result = self.db.conn().execute(
            "INSERT OR REPLACE INTO live_cards(job_id, channel_id, message_id) VALUES (?1, ?2, ?3)",
            params![job, raw(card.channel.get()), raw(card.message.get())],
        );
        if let Err(error) = result {
            tracing::warn!(
                job,
                channel = card.channel.get(),
                error = %error,
                "progress: card not recorded, restart sweep will miss it"
            );
        }
    }

    pub fn cards(&self) -> Vec<(String, MessageRef)> {
        let db = self.db.conn();
        let rows = db
            .prepare("SELECT job_id, channel_id, message_id FROM live_cards ORDER BY rowid")
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, i64>(2)?,
                        ))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()
            });
        match rows {
            Ok(rows) => rows
                .into_iter()
                .filter_map(|(job, channel, message)| {
                    let channel = Id::new_checked(u64::try_from(channel).ok()?)?; // silent-ok: negative or zero id row is skipped, not a valid message ref
                    let message = Id::new_checked(u64::try_from(message).ok()?)?; // silent-ok: negative or zero id row is skipped, not a valid message ref
                    Some((job, MessageRef { channel, message }))
                })
                .collect(),
            Err(error) => {
                tracing::warn!(error = %error, "progress: card registry not read");
                Vec::new()
            }
        }
    }

    /// Job end: closes the card in the queue (no later tick lands) and drops its row.
    pub fn forget(&self, job: &str) {
        let card = self.cards().into_iter().find(|(id, _)| id == job);
        tracing::info!(job, had_card = card.is_some(), "progress: card closed");
        if let Some((_, card)) = card {
            self.queue.close(card.message);
        }
        if let Err(error) = self
            .db
            .conn()
            .execute("DELETE FROM live_cards WHERE job_id = ?1", [job])
        {
            tracing::warn!(job, error = %error, "progress: card row not dropped");
        }
    }

    /// Boot: every card a dead process left gets one note, then is deleted; a card already
    /// gone gets neither. Every row is dropped. Returns how many rows there were.
    pub async fn sweep(&self) -> usize {
        let cards = self.cards();
        let out = self.queue.out();
        for (job, card) in &cards {
            let result: Result<(), Error> = async {
                out.channel_message(*card).await?;
                let note = Message {
                    content: crate::t!(
                        th: format!(
                            "🔄 บอท restart ระหว่าง job `{job}` รันอยู่ — ลบการ์ดค้าง\n\
                             งานที่ยังรันจะถูกกู้แบบเงียบ (ผลเข้า transcript) งานที่ตายไปสั่งใหม่ได้"
                        ),
                        en: format!(
                            "🔄 Bot restarted while job `{job}` was running — stale card removed\n\
                             Jobs still running are recovered silently (result goes to the \
                             transcript); a job that died can be sent again"
                        ),
                    ),
                    ..Message::default()
                };
                out.send(card.channel, &note).await?;
                out.delete(*card).await
            }
            .await;
            if let Err(error) = result {
                tracing::warn!(
                    job = job.as_str(),
                    channel = card.channel.get(),
                    error = %error,
                    "progress: stale card not swept"
                );
            }
            if let Err(error) = self
                .db
                .conn()
                .execute("DELETE FROM live_cards WHERE job_id = ?1", [job])
            {
                tracing::warn!(job = job.as_str(), error = %error, "progress: card row not dropped");
            }
        }
        tracing::info!(count = cards.len(), "progress: stale cards swept");
        cards.len()
    }

    // --- offer card -------------------------------------------------------------------

    /// Posts the offer card in `channel` once per thread: V2, classic on a Discord 400.
    async fn offer(&self, channel: Id<ChannelMarker>) {
        if !lock(&self.memory).offered.insert(channel) {
            tracing::debug!(
                channel = channel.get(),
                reason = "already offered",
                "progress: offer skipped"
            );
            return;
        }
        let out = self.queue.out();
        let text = offer_text(self.settings.offer_after);
        let v2 = Message {
            components: offer_components(&text, false),
            v2: true,
            ..Message::default()
        };
        let sent = match out.send(channel, &v2).await {
            Err(error @ Error::Http { status: 400, .. }) => {
                tracing::warn!(
                    channel = channel.get(),
                    error = %error,
                    "progress: offer v2 refused, sending classic"
                );
                let classic = Message {
                    embeds: vec![offer_embed(self.settings.offer_after)],
                    components: vec![offer_row(false)],
                    ..Message::default()
                };
                out.send(channel, &classic).await
            }
            other => other,
        };
        match sent {
            Ok(message) => {
                tracing::info!(channel = channel.get(), "progress: offer sent");
                let card = MessageRef { channel, message };
                lock(&self.memory).offer_cards.insert(channel, card);
            }
            Err(error) => tracing::warn!(
                channel = channel.get(),
                error = %error,
                "progress: offer not sent"
            ),
        }
    }

    async fn delete_offer_card(&self, channel: Id<ChannelMarker>) {
        let card = lock(&self.memory).offer_cards.remove(&channel);
        if let Some(card) = card {
            self.queue.cancel_pending(card.message);
            match self.queue.out().delete(card).await {
                Ok(()) => tracing::info!(channel = channel.get(), "progress: offer deleted"),
                Err(error) => tracing::warn!(
                    channel = channel.get(),
                    msg_id = card.message.get(),
                    error = %error,
                    "progress: offer not deleted"
                ),
            }
        }
    }

    /// A click on the offer card ([`CLICK_ON`] / [`CLICK_OFF`]): stores the choice, then
    /// settles the card to its answer with both buttons disabled. Touches no job.
    pub async fn click(&self, click: Click) {
        let Some(channel) = click.channel else {
            tracing::warn!(custom_id = %click.custom_id, reason = "no channel", "progress: click skipped");
            return;
        };
        tracing::info!(channel = channel.get(), custom_id = %click.custom_id, "progress: offer click");
        let text = if click.custom_id == CLICK_ON {
            self.cancel_auto_off(channel);
            self.set(channel, true);
            on_text()
        } else if click.custom_id == CLICK_OFF {
            self.set(channel, false);
            decline_text()
        } else {
            tracing::warn!(
                channel = channel.get(),
                custom_id = %click.custom_id,
                "progress: unknown button"
            );
            return;
        };
        let settled = if click.v2 {
            Edit {
                components: Some(offer_components(text, true)),
                v2: true,
                ..Edit::default()
            }
        } else {
            Edit {
                content: Some(text.to_owned()),
                embeds: Some(Vec::new()),
                components: Some(disable_buttons(&click.components, &[])),
                ..Edit::default()
            }
        };
        let mut interaction = click.interaction;
        self.queue.respond_edit(&mut interaction, settled).await;
    }

    // --- auto-off ---------------------------------------------------------------------

    /// Job end: arms the expiry of a thread's opt-in. No-op when `auto_off_after` is 0, when
    /// the default is on (nothing to expire) or when the thread's progress is off.
    pub fn schedule_auto_off(self: &Arc<Self>, channel: Id<ChannelMarker>) {
        self.cancel_auto_off(channel);
        let delay = self.settings.auto_off_after;
        if delay.is_zero() || self.settings.default_on || !self.enabled(channel) {
            let reason = if delay.is_zero() {
                "disabled"
            } else if self.settings.default_on {
                "default on"
            } else {
                "progress off"
            };
            tracing::debug!(
                channel = channel.get(),
                reason,
                "progress: auto-off not armed"
            );
            return;
        }
        tracing::info!(
            channel = channel.get(),
            ms = delay.as_millis() as u64,
            "progress: auto-off armed"
        );
        let live = self.clone();
        let task = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            tracing::info!(channel = channel.get(), "progress: auto-off fired");
            lock(&live.memory).auto_off.remove(&channel);
            // Back to the default rather than "off": the timer expires an opt-in only.
            live.clear(channel);
            live.delete_offer_card(channel).await;
        });
        lock(&self.memory).auto_off.insert(channel, task);
    }

    /// A new job (or `!progress`) in the thread: the countdown stops.
    pub fn cancel_auto_off(&self, channel: Id<ChannelMarker>) {
        if let Some(task) = lock(&self.memory).auto_off.remove(&channel) {
            tracing::info!(channel = channel.get(), "progress: auto-off cancelled");
            task.abort();
        }
    }

    // --- tick loop --------------------------------------------------------------------

    /// Repaints `card` every `interval` until aborted (the job end aborts it). Rereads the
    /// thread's preference each tick: while off it only offers the card once the job runs
    /// past `offer_after`. With `stream`, reads new stdout each tick: the text so far goes
    /// to `render` as live text and, with `STREAM_NARRATION`, is posted block by block.
    /// `channel: None` (backend switch) never offers and never checks the preference.
    pub async fn run_loop<F>(
        self: Arc<Self>,
        card: MessageRef,
        job: String,
        channel: Option<Id<ChannelMarker>>,
        started: Instant,
        mut stream: Option<StreamReader>,
        mut render: F,
    ) where
        F: FnMut(f64, &str) -> Embed + Send + 'static,
    {
        tracing::info!(
            job = job.as_str(),
            channel = card.channel.get(),
            preference = channel.is_some(),
            stream = stream.is_some(),
            narration = self.settings.stream_narration && stream.is_some(),
            "progress: card started"
        );
        self.register_card(&job, card);
        let mut offered = false;
        let mut live_text = String::new();
        let hide_feedback = lock(&self.memory).hide_feedback.remove(&job);
        let mut narrator = (self.settings.stream_narration && stream.is_some()).then(|| Narrator {
            live: self.clone(),
            job: job.clone(),
            channel: card.channel,
            pending: Vec::new(),
            last_delta: Instant::now(),
            hide_feedback,
            held: None,
        });
        loop {
            tokio::time::sleep(self.tick()).await;
            let elapsed = started.elapsed();
            if let Some(channel) = channel
                && !self.enabled(channel)
            {
                if !offered && elapsed >= self.settings.offer_after {
                    offered = true;
                    tracing::info!(
                        job = job.as_str(),
                        channel = channel.get(),
                        ms = elapsed.as_millis() as u64,
                        "progress: offering, progress off"
                    );
                    self.offer(channel).await;
                }
                continue;
            }
            if let Some(reader) = stream.as_mut() {
                for (parts, saw_tool) in reader.read() {
                    if !parts.is_empty() {
                        live_text.push_str(&parts.concat());
                        if let Some(narrator) = narrator.as_mut() {
                            narrator.pending.extend(parts);
                            narrator.last_delta = Instant::now();
                        }
                    }
                    if saw_tool && let Some(narrator) = narrator.as_mut() {
                        narrator.flush();
                    }
                }
                if let Some(narrator) = narrator.as_mut()
                    && !narrator.pending.is_empty()
                    && narrator.last_delta.elapsed() >= self.settings.narration_idle
                {
                    narrator.flush();
                }
            }
            let edit = Edit {
                content: Some(String::new()),
                embeds: Some(vec![render(elapsed.as_secs_f64(), &live_text)]),
                ..Edit::default()
            };
            self.queue.queue_edit(card, edit);
        }
    }

    /// Delivery: waits up to `wait` for every narration post of `job` to land, then returns
    /// the joined streamed text (once). None when nothing streamed or the posts did not
    /// finish in time: the answer then posts in full, a repeat beats a gap.
    pub async fn streamed_text(&self, job: &str, wait: Duration) -> Option<String> {
        let narration = lock(&self.memory).narration.remove(job)?;
        if let Some(chain) = narration.chain {
            let abort = chain.abort_handle();
            if tokio::time::timeout(wait, chain).await.is_err() {
                abort.abort();
                tracing::warn!(
                    job,
                    ms = wait.as_millis() as u64,
                    "progress: narration not finished, posting full answer"
                );
                return None;
            }
        }
        (!narration.text.is_empty()).then_some(narration.text)
    }

    /// A feedback-ask job (`TurnKind::FeedbackAsk`): its narration posts never show the raw
    /// `<llm_feedback>` block, the job's own confirmation line stands for it. Call before
    /// [`run_loop`](Self::run_loop); the loop takes the mark once.
    pub fn hide_feedback(&self, job: &str) {
        lock(&self.memory).hide_feedback.insert(job.to_owned());
    }

    /// A job whose thread is gone: drops its narration without waiting.
    pub fn drop_narration(&self, job: &str) {
        if let Some(chain) = lock(&self.memory)
            .narration
            .remove(job)
            .and_then(|n| n.chain)
        {
            chain.abort();
        }
    }

    /// Queues one narration post behind the job's previous one, so blocks land in order.
    fn chain_post(self: &Arc<Self>, job: &str, channel: Id<ChannelMarker>, block: String) {
        let mut memory = lock(&self.memory);
        let narration = memory.narration.entry(job.to_owned()).or_default();
        narration.text = if narration.text.is_empty() {
            block.clone()
        } else {
            format!("{} {block}", narration.text)
        };
        let previous = narration.chain.take();
        let out = self.queue.out().clone();
        narration.chain = Some(tokio::spawn(async move {
            if let Some(previous) = previous
                && let Err(error) = previous.await
                && !error.is_cancelled()
            {
                tracing::warn!(channel = channel.get(), error = %error, "progress: previous narration post panicked");
            }
            // Archived or locked mid-job: a send would unarchive it.
            if !crate::thread_presence::presence_quiet(&out, channel)
                .await
                .is_ok_and(crate::thread_presence::accepts_posts)
            {
                tracing::info!(
                    channel = channel.get(),
                    reason = "thread not open",
                    "progress: narration skipped"
                );
                return;
            }
            for chunk in chunk_text(&block, DISCORD_CHUNK_SIZE) {
                let message = Message {
                    content: chunk,
                    delete_button: DeleteButton::Reply,
                    ..Message::default()
                };
                if let Err(error) = out.send(channel, &message).await {
                    tracing::warn!(
                        channel = channel.get(),
                        len = block.chars().count(),
                        error = %error,
                        "progress: narration post failed"
                    );
                    return;
                }
            }
        }));
    }
}

/// Narration text waiting for a tool call or an idle gap. Dropping it (the loop aborted at
/// job end) flushes what is left.
struct Narrator {
    live: Arc<LiveProgress>,
    job: String,
    channel: Id<ChannelMarker>,
    pending: Vec<String>,
    last_delta: Instant,
    /// A feedback-ask job: `<llm_feedback>` blocks are cut from each post.
    hide_feedback: bool,
    /// An open feedback tag not closed by the last flush: waits for the rest of its block.
    held: Option<String>,
}

impl Narrator {
    fn flush(&mut self) {
        let mut block = std::mem::take(&mut self.pending).concat();
        if self.hide_feedback {
            let text = self.held.take().unwrap_or_default() + &block;
            let (visible, held) = crate::llm_feedback::narration_split(&text);
            if held.is_some() {
                tracing::debug!(
                    job = self.job.as_str(),
                    visible = visible.chars().count(),
                    "progress: narration holds an open feedback block"
                );
            }
            (block, self.held) = (visible, held);
        }
        let block = block.trim().to_owned();
        if block.is_empty() {
            return;
        }
        if tokio::runtime::Handle::try_current().is_err() {
            tracing::debug!(
                job = self.job.as_str(),
                len = block.chars().count(),
                reason = "no runtime",
                "progress: narration dropped"
            );
            return;
        }
        self.live.chain_post(&self.job, self.channel, block);
    }
}

impl Drop for Narrator {
    fn drop(&mut self) {
        self.flush();
        if let Some(held) = self.held.take() {
            tracing::info!(
                job = self.job.as_str(),
                len = held.chars().count(),
                reason = "unclosed feedback block at job end",
                "progress: narration dropped"
            );
        }
    }
}

/// Reads a job's stdout from where the last read stopped; a line without its newline yet
/// waits for the next read. Follows [`current_job_stdout`](super::current_job_stdout): a
/// switch to a retry / handoff file starts that file from byte 0.
pub struct StreamReader {
    parser: Parser,
    path: PathBuf,
    current: PathBuf,
    offset: u64,
    incomplete: Vec<u8>,
}

impl StreamReader {
    pub fn new(parser: Parser, path: PathBuf) -> Self {
        Self {
            parser,
            current: path.clone(),
            path,
            offset: 0,
            incomplete: Vec::new(),
        }
    }

    /// (text parts, saw a tool call) per complete JSON object line written since the last read.
    pub fn read(&mut self) -> Vec<(Vec<String>, bool)> {
        let current = super::current_job_stdout(&self.path);
        if current != self.current {
            tracing::debug!(path = %current.display(), "progress: stream follows a new stdout");
            self.current = current;
            self.offset = 0;
            self.incomplete.clear();
        }
        let mut data = Vec::new();
        let read = File::open(&self.current).and_then(|mut file| {
            file.seek(SeekFrom::Start(self.offset))?;
            file.read_to_end(&mut data)
        });
        match read {
            Ok(n) => self.offset += n as u64,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::debug!(path = %self.current.display(), error = %e, "progress: stream read failed");
                }
                return Vec::new();
            }
        }
        self.incomplete.extend_from_slice(&data);
        let Some(end) = self.incomplete.iter().rposition(|byte| *byte == b'\n') else {
            return Vec::new();
        };
        let complete: Vec<u8> = self.incomplete.drain(..=end).collect();
        String::from_utf8_lossy(&complete)
            .lines()
            .filter_map(|line| match serde_json::from_str(line.trim()) {
                Ok(Value::Object(event)) => Some(self.extract(&event)),
                _ => None,
            })
            .collect()
    }

    fn extract(&self, event: &serde_json::Map<String, Value>) -> (Vec<String>, bool) {
        match self.parser {
            Parser::Agy => {
                if event.get("event").and_then(Value::as_str) != Some("step_update") {
                    return (Vec::new(), false);
                }
                let Some(step) = event.get("step_update").and_then(Value::as_object) else {
                    return (Vec::new(), false);
                };
                match step.get("step_type").and_then(Value::as_str) {
                    Some("agent_response") => {
                        let delta = text_of(step.get("text_delta"));
                        let parts = if delta.trim().is_empty() {
                            Vec::new()
                        } else {
                            vec![delta]
                        };
                        (parts, false)
                    }
                    Some("tool") => (Vec::new(), true),
                    _ => (Vec::new(), false),
                }
            }
            Parser::Claude => {
                let mut parts = Vec::new();
                let mut saw_tool = false;
                for block in assistant_blocks(event) {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let text = text_of(block.get("text"));
                            if !text.trim().is_empty() {
                                parts.push(text);
                            }
                        }
                        Some("tool_use") => saw_tool = true,
                        _ => {}
                    }
                }
                (parts, saw_tool)
            }
            Parser::Harness => match event.get("type").and_then(Value::as_str) {
                Some("text") => {
                    let text = text_of(event.get("text"));
                    let parts = if text.trim().is_empty() {
                        Vec::new()
                    } else {
                        vec![text]
                    };
                    (parts, false)
                }
                Some("tool_call") => (Vec::new(), true),
                _ => (Vec::new(), false),
            },
        }
    }
}

/// The ⏳ card renderer for a job: activity from `file` when the parser finds any, else
/// the thinking line plus live text; `head` = the card's model/account lines (its `secs` set to
/// the elapsed time each tick); `status` gives the status lines each tick. `meter` prices the
/// live usage and reads the billed account's 5h/7d (`None` = no ledger or a non-harness parser).
pub fn job_renderer(
    head: Summary,
    parser: Option<Parser>,
    file: Option<PathBuf>,
    status: impl Fn() -> Vec<String> + Send + 'static,
    meter: Option<CardMeter>,
) -> impl FnMut(f64, &str) -> Embed + Send + 'static {
    move |elapsed, live_text| {
        let mut found = activity(parser, file.as_deref());
        let head = metered(&head, &mut found, elapsed.max(0.0) as u64, meter.as_ref());
        let lines = status();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        progress_embed(&head, found.as_ref(), Some(live_text), &lines)
    }
}

/// One tick's head: `head` at `secs`, the meter's limits over the stored ones, and `found`'s live
/// usage priced (turn + thread total). The job card and the sub-agent cards both read it.
pub(super) fn metered(
    head: &Summary,
    found: &mut Option<super::Activity>,
    secs: u64,
    meter: Option<&CardMeter>,
) -> Summary {
    let mut head = head.clone();
    head.secs = secs;
    if let Some(meter) = meter {
        head.limits = (meter.usage)().or(head.limits);
        if let Some(usage) = found.as_mut().and_then(|a| a.usage.as_mut()) {
            usage.cost_usd = (meter.cost)(usage);
            usage.thread_usd = usage.cost_usd.map(|turn| meter.thread_before + turn);
        }
    }
    head
}

/// The live usage -> USD, from the ledger's price table.
pub type CardCost = dyn Fn(&crate::live_progress::CardUsage) -> Option<f64> + Send + Sync;

/// What the ⏳ card adds to the live tokens (owner, 2026-10-30), built once per job by
/// `Backends::card_meter`: the price, the thread's recorded total before this turn and the
/// billed Claude account's 5h/7d (read each tick from the shared usage cache).
#[derive(Clone)]
pub struct CardMeter {
    pub cost: std::sync::Arc<CardCost>,
    pub thread_before: f64,
    pub usage: std::sync::Arc<dyn Fn() -> Option<Limits> + Send + Sync>,
}

/// `!progress` with no argument.
pub fn status_text(enabled: bool) -> String {
    crate::t!(
        th: format!(
            "📡 live progress ของเธรดนี้: **{}**\n\
             - `{PROGRESS_COMMAND} on` — เปิด (โชว์ tool ที่กำลังรัน + ข้อความล่าสุด)\n\
             - `{PROGRESS_COMMAND} off` — ปิด",
            if enabled { "เปิด" } else { "ปิด" }
        ),
        en: format!(
            "📡 Live progress in this thread: **{}**\n\
             - `{PROGRESS_COMMAND} on` — on (shows the running tool + latest text)\n\
             - `{PROGRESS_COMMAND} off` — off",
            if enabled { "on" } else { "off" }
        ),
    )
}

fn offer_title(offer_after: Duration) -> String {
    let min = offer_after.as_secs() / 60;
    crate::t!(
        th: format!("⏳ งานนี้รันนานเกิน {min} นาทีแล้ว"),
        en: format!("⏳ This job has run over {min} min"),
    )
}

fn offer_body() -> &'static str {
    crate::t!(
        th: "อยากเห็น live progress ไหม? จะโชว์ tool ที่กำลังรันและข้อความล่าสุดของ backend\n\
             อ่านจาก log ของงานอย่างเดียว — ไม่กระทบงานที่รันอยู่หรือบทสนทนาเดิม",
        en: "Want live progress? It shows the backend's running tool and latest text\n\
             Reads the job's log only — the running job and the conversation are untouched",
    )
}

/// The V2 offer card's text.
pub fn offer_text(offer_after: Duration) -> String {
    format!("### {}\n{}", offer_title(offer_after), offer_body())
}

/// The classic offer card.
pub fn offer_embed(offer_after: Duration) -> Embed {
    Embed {
        author: None,
        color: Some(COLOR),
        description: Some(offer_body().to_owned()),
        fields: Vec::new(),
        footer: None,
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title: Some(offer_title(offer_after)),
        url: None,
        video: None,
    }
}

fn offer_button(
    action: &str,
    emoji: &str,
    label: &str,
    style: ButtonStyle,
    disabled: bool,
) -> Component {
    Component::Button(Button {
        id: None,
        custom_id: Some(format!("{PREFIX}{OFFER_KIND}:{action}")),
        disabled,
        emoji: Some(EmojiReactionType::Unicode {
            name: emoji.to_owned(),
        }),
        label: Some(label.to_owned()),
        style,
        url: None,
        sku_id: None,
    })
}

fn offer_row(disabled: bool) -> Component {
    Component::ActionRow(ActionRow {
        id: None,
        components: vec![
            offer_button(
                "on",
                "📡",
                crate::t!(th: "เปิด live progress", en: "Turn on live progress"),
                ButtonStyle::Primary,
                disabled,
            ),
            offer_button(
                "off",
                "🚫",
                crate::t!(th: "ไม่ต้อง", en: "No thanks"),
                ButtonStyle::Secondary,
                disabled,
            ),
        ],
    })
}

/// The V2 offer card: `text` over the two buttons, in one accent container.
pub fn offer_components(text: &str, disabled: bool) -> Vec<Component> {
    vec![Component::Container(Container {
        id: None,
        accent_color: Some(Some(COLOR)),
        spoiler: None,
        components: vec![
            Component::TextDisplay(TextDisplay {
                id: None,
                content: text.to_owned(),
            }),
            offer_row(disabled),
        ],
    })]
}
