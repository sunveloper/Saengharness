//! Latest-wins message edits: one pending payload per message, spaced per message and
//! globally, transient failures retried with backoff.

use common::config::keys::{self, FloatKey};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;
use tokio::time::{Instant, sleep, timeout};
use twilight_model::id::Id;
use twilight_model::id::marker::MessageMarker;

use super::{Edit, Interaction, MessageRef, Out};

type MessageId = Id<MessageMarker>;

/// The worker's longest sleep: a payload queued meanwhile waits at most this long.
const POLL: Duration = Duration::from_millis(50);

/// Edit spacing and retry policy; see the default below.
#[derive(Debug, Clone)]
pub struct Timing {
    /// Least time between two edits of one message.
    pub interval: Duration,
    /// Least time between any two edits.
    pub global_interval: Duration,
    /// An edit with no answer by then is requeued, never dropped.
    pub http_timeout: Duration,
    /// Wait after transient failure 1, 2, ...; the last repeats.
    pub backoff: Vec<Duration>,
    /// Transient failures in a row before the payload is dropped.
    pub max_attempts: u32,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(1),
            global_interval: Duration::from_millis(250),
            http_timeout: Duration::from_secs(30),
            backoff: [1, 2, 5, 10, 30].map(Duration::from_secs).to_vec(),
            max_attempts: 25,
        }
    }
}

/// Seconds: default 1.0, floor 0.
pub const INTERVAL_KEY: FloatKey = keys::DISCORD_EDIT_QUEUE_INTERVAL_S;
/// Seconds: default 0.25, floor 0.
pub const GLOBAL_INTERVAL_KEY: FloatKey = keys::DISCORD_EDIT_QUEUE_GLOBAL_INTERVAL_S;
/// Seconds: default 30, floor 1.
pub const HTTP_TIMEOUT_KEY: FloatKey = keys::DISCORD_EDIT_HTTP_TIMEOUT_S;
/// Cap on each of the three: `Duration::from_secs_f64` panics on infinity.
pub const MAX_SECS: f64 = 86_400.0;

impl Timing {
    /// The three spacing settings; backoff and attempts stay constants.
    pub fn from_settings(settings: &common::config::Settings) -> Self {
        let secs = |key, min| Duration::from_secs_f64(settings.float(key, min).min(MAX_SECS));
        Self {
            interval: secs(INTERVAL_KEY, 0.0),
            global_interval: secs(GLOBAL_INTERVAL_KEY, 0.0),
            http_timeout: secs(HTTP_TIMEOUT_KEY, 1.0),
            ..Self::default()
        }
    }
}

#[derive(Clone)]
struct Entry {
    /// Queue order: a higher seq is newer content.
    seq: u64,
    target: MessageRef,
    edit: Edit,
    deadline: Instant,
    /// Owner-facing (dashboard, clicked card): picked before every non-urgent due entry.
    urgent: bool,
    /// When the first payload of this pending run was queued (a coalesce keeps it): the wait
    /// [`Stats`] measures runs from here to the landed edit.
    queued_at: Instant,
}

/// One lane's landed edits since the last [`EditQueue::take_stats`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Lane {
    pub landed: u64,
    pub wait_total: Duration,
    pub wait_max: Duration,
}

impl Lane {
    fn record(&mut self, wait: Duration) {
        self.landed += 1;
        self.wait_total += wait;
        self.wait_max = self.wait_max.max(wait);
    }

    /// Mean wait; zero with nothing landed.
    pub fn wait_avg(&self) -> Duration {
        u32::try_from(self.landed)
            .ok()
            .filter(|n| *n > 0)
            .map_or(Duration::ZERO, |n| self.wait_total / n)
    }
}

/// Edit-queue activity since the last [`EditQueue::take_stats`] (owner 2026-11-01).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Messages with a payload pending now.
    pub depth: usize,
    /// Most messages pending at once in the window.
    pub depth_max: usize,
    pub queued: u64,
    /// Queued payloads that replaced a pending one (latest wins).
    pub coalesced: u64,
    pub urgent: Lane,
    pub plain: Lane,
}

impl Stats {
    /// Nothing queued or landed in the window and nothing pending.
    pub fn is_quiet(&self) -> bool {
        self.depth == 0 && self.queued == 0 && self.urgent.landed == 0 && self.plain.landed == 0
    }
}

#[derive(Default)]
struct State {
    stats: Stats,
    pending: HashMap<MessageId, Entry>,
    next_edit_at: HashMap<MessageId, Instant>,
    attempts: HashMap<MessageId, u32>,
    closed: HashSet<MessageId>,
    // ponytail: per-message maps (locks, next_edit_at, closed) are never pruned, ~100 B per
    // edited message; prune on close if a long run ever shows it.
    locks: HashMap<MessageId, Arc<tokio::sync::Mutex<()>>>,
    last_edit: Option<Instant>,
    in_flight: usize,
    worker_active: bool,
    seq: u64,
}

impl State {
    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// Keeps the edit alive after a retryable failure: the newer of `entry` and the pending
    /// payload fires after `delay`, and the message's cooldown is held out past it.
    fn requeue(&mut self, entry: Entry, delay: Duration, interval: Duration) {
        let now = Instant::now();
        let id = entry.target.message;
        let deadline = now + delay;
        match self.pending.get_mut(&id) {
            Some(pending) if pending.seq > entry.seq => pending.deadline = deadline,
            _ => {
                self.pending.insert(id, Entry { deadline, ..entry });
            }
        }
        self.next_edit_at.insert(id, now + delay.max(interval));
    }

    /// `entry` is done with (landed or dropped): its payload and anything older goes, a newer
    /// payload queued meanwhile stays.
    fn settle(&mut self, entry: &Entry) {
        let id = entry.target.message;
        if self
            .pending
            .get(&id)
            .is_some_and(|pending| pending.seq <= entry.seq)
        {
            self.pending.remove(&id);
        }
        self.attempts.remove(&id);
    }

    /// The oldest due payload whose message is out of its cooldown, urgent ones first; ties go
    /// to the first queued.
    fn pick_due(&self, now: Instant) -> Option<Entry> {
        self.pending
            .values()
            .filter(|entry| {
                now >= entry.deadline
                    && self
                        .next_edit_at
                        .get(&entry.target.message)
                        .is_none_or(|at| now >= *at)
            })
            .min_by_key(|entry| (!entry.urgent, entry.deadline, entry.seq))
            .cloned()
    }

    /// Time until the next pending payload is due; `None` when nothing is pending.
    fn earliest_wait(&self, now: Instant) -> Option<Duration> {
        self.pending
            .values()
            .map(|entry| {
                let ready = self
                    .next_edit_at
                    .get(&entry.target.message)
                    .map_or(entry.deadline, |at| entry.deadline.max(*at));
                ready.saturating_duration_since(now)
            })
            .min()
    }

    fn record_edit_done(&mut self, id: MessageId, interval: Duration) {
        let now = Instant::now();
        self.last_edit = Some(now);
        let next = self.next_edit_at.entry(id).or_insert(now);
        *next = (*next).max(now + interval);
    }

    fn drop_pending(&mut self, id: MessageId) {
        self.pending.remove(&id);
        self.attempts.remove(&id);
    }

    fn close(&mut self, id: MessageId) {
        self.drop_pending(id);
        self.closed.insert(id);
    }

    fn is_idle(&self) -> bool {
        self.pending.is_empty() && self.in_flight == 0
    }

    fn lock_for(&mut self, id: MessageId) -> Arc<tokio::sync::Mutex<()>> {
        self.locks.entry(id).or_default().clone()
    }
}

/// The coalescing editor; clones share one queue and one worker task.
#[derive(Clone)]
pub struct EditQueue(Arc<Inner>);

struct Inner {
    out: Out,
    timing: Timing,
    state: Mutex<State>,
    drained: Notify,
}

impl EditQueue {
    pub fn new(out: Out, timing: Timing) -> Self {
        Self(Arc::new(Inner {
            out,
            timing,
            state: Mutex::new(State::default()),
            drained: Notify::new(),
        }))
    }

    pub fn out(&self) -> &Out {
        &self.0.out
    }

    pub fn timing(&self) -> &Timing {
        &self.0.timing
    }

    /// The window's [`Stats`] with `depth` now; the counters restart (depth max from now).
    pub fn take_stats(&self) -> Stats {
        let mut state = self.state();
        let depth = state.pending.len();
        let mut stats = std::mem::take(&mut state.stats);
        state.stats.depth_max = depth;
        stats.depth = depth;
        stats.depth_max = stats.depth_max.max(depth);
        stats
    }

    /// Logs [`Self::take_stats`] every `every` at INFO `edit-queue: stats`; a quiet window
    /// (nothing queued, landed or pending) logs nothing. Runs until the process ends.
    pub async fn stats_loop(self, every: Duration) {
        loop {
            sleep(every).await;
            let s = self.take_stats();
            if s.is_quiet() {
                continue;
            }
            let ms = |d: Duration| d.as_millis() as u64;
            tracing::info!(
                depth = s.depth,
                depth_max = s.depth_max,
                queued = s.queued,
                coalesced = s.coalesced,
                urgent = s.urgent.landed,
                urgent_wait_avg_ms = ms(s.urgent.wait_avg()),
                urgent_wait_max_ms = ms(s.urgent.wait_max),
                plain = s.plain.landed,
                plain_wait_avg_ms = ms(s.plain.wait_avg()),
                plain_wait_max_ms = ms(s.plain.wait_max),
                "edit-queue: stats"
            );
        }
    }

    /// Queues `edit` for `target`, replacing (never merging) any payload still pending for it.
    /// Ignored once the message is closed. Never blocks.
    pub fn queue_edit(&self, target: MessageRef, edit: Edit) {
        self.queue(target, edit, false);
    }

    /// [`Self::queue_edit`] picked before every non-urgent due payload (dashboard repaints, a
    /// clicked card): progress ticks wait behind it. Global spacing still holds.
    pub fn queue_edit_urgent(&self, target: MessageRef, edit: Edit) {
        self.queue(target, edit, true);
    }

    fn queue(&self, target: MessageRef, edit: Edit, urgent: bool) {
        {
            let mut state = self.state();
            if state.closed.contains(&target.message) {
                tracing::debug!(
                    message_id = target.message.get(),
                    reason = "message closed",
                    "edit-queue: edit skipped"
                );
                return;
            }
            let seq = state.next_seq();
            let now = Instant::now();
            let queued_at = state
                .pending
                .get(&target.message)
                .map_or(now, |pending| pending.queued_at);
            let entry = Entry {
                seq,
                target,
                edit,
                deadline: now,
                urgent,
                queued_at,
            };
            state.stats.queued += 1;
            let replaced = state.pending.insert(target.message, entry).is_some();
            state.stats.depth_max = state.stats.depth_max.max(state.pending.len());
            if replaced {
                state.stats.coalesced += 1;
                tracing::debug!(
                    message_id = target.message.get(),
                    "edit-queue: coalesced; older payload replaced"
                );
            }
        }
        self.ensure_worker();
    }

    /// Edits now with terminal content and waits for it: drops the pending payload, keeps the
    /// global spacing, lands even on a closed message. A transient failure requeues it for the
    /// worker, so a caller that closed the message closes it again afterwards.
    pub async fn flush_edit(&self, target: MessageRef, edit: Edit) {
        let entry = {
            let mut state = self.state();
            if state.pending.remove(&target.message).is_some() {
                tracing::debug!(
                    message_id = target.message.get(),
                    "edit-queue: flush replaced a pending payload"
                );
            }
            state.in_flight += 1;
            Entry {
                seq: state.next_seq(),
                target,
                edit,
                deadline: Instant::now(),
                // A failed flush requeues this entry: terminal / clicked content goes first.
                urgent: true,
                queued_at: Instant::now(),
            }
        };
        let _done = FlushDone {
            queue: self,
            message: target.message,
        };
        if let Some(wait) = self.global_wait() {
            sleep(wait).await;
        }
        self.do_edit(entry, false).await;
    }

    /// Answers a button click on its card: acknowledges it (deferred update), then flushes
    /// `edit` so no queued pre-click payload lands after it. With no message, edits the
    /// interaction's original response instead.
    pub async fn respond_edit(&self, interaction: &mut Interaction, edit: Edit) {
        let out = self.out();
        if !interaction.acknowledged {
            match out.defer_update(interaction).await {
                Ok(()) => interaction.acknowledged = true,
                Err(error) => tracing::warn!(
                    %error,
                    status = ?error.status(),
                    "edit-queue: interaction defer failed; editing anyway"
                ),
            }
        }
        match interaction.message {
            Some(target) => self.flush_edit(target, edit).await,
            None => {
                if let Err(error) = out.edit_original(interaction, &edit).await {
                    tracing::warn!(
                        %error,
                        status = ?error.status(),
                        "edit-queue: interaction response edit failed"
                    );
                }
            }
        }
    }

    /// Waits until nothing is pending and no edit is in flight (tests, shutdown). With
    /// `limit`, gives up then and returns false.
    pub async fn drain(&self, limit: Option<Duration>) -> bool {
        self.ensure_worker();
        let idle = async {
            loop {
                let mut notified = std::pin::pin!(self.0.drained.notified());
                notified.as_mut().enable();
                if self.state().is_idle() {
                    return;
                }
                notified.await;
            }
        };
        let Some(limit) = limit else {
            idle.await;
            return true;
        };
        let drained = timeout(limit, idle).await.is_ok();
        if !drained {
            tracing::warn!(
                ms = limit.as_millis() as u64,
                "edit-queue: drain timed out; work still pending"
            );
        }
        drained
    }

    /// Drops the pending payload of a message that will not be edited again.
    pub fn cancel_pending(&self, message: MessageId) {
        self.state().drop_pending(message);
    }

    /// Retires a message: drops its payload and ignores every later [`Self::queue_edit`];
    /// [`Self::flush_edit`] still lands (the caller's own terminal write).
    pub fn close(&self, message: MessageId) {
        self.state().close(message);
    }

    pub fn is_pending(&self, message: MessageId) -> bool {
        self.state().pending.contains_key(&message)
    }

    /// Nothing pending or in flight (idle restart).
    pub fn is_idle(&self) -> bool {
        self.state().is_idle()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Time left before the global spacing allows another edit.
    fn global_wait(&self) -> Option<Duration> {
        let last = self.state().last_edit?;
        let wait = (last + self.0.timing.global_interval).saturating_duration_since(Instant::now());
        (!wait.is_zero()).then_some(wait)
    }

    fn ensure_worker(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            tracing::warn!(
                reason = "no tokio runtime",
                "edit-queue: worker not started; payload held"
            );
            return;
        };
        {
            let mut state = self.state();
            if state.worker_active {
                return;
            }
            state.worker_active = true;
        }
        handle.spawn(self.clone().work());
    }

    // ponytail: a panic inside an edit leaves `worker_active` set and stalls the queue; add an
    // unwind guard if one is ever seen.
    async fn work(self) {
        loop {
            {
                let mut state = self.state();
                if state.is_idle() {
                    // Under the lock queue_edit takes: a racing queue_edit either saw this
                    // worker active (it is served on the next loop) or starts a new one.
                    state.worker_active = false;
                    drop(state);
                    self.0.drained.notify_waiters();
                    return;
                }
            }
            if let Some(wait) = self.global_wait() {
                sleep(wait).await;
                continue;
            }
            let now = Instant::now();
            let picked = {
                let mut state = self.state();
                match state.pick_due(now) {
                    Some(entry) => {
                        state.in_flight += 1;
                        Ok(entry)
                    }
                    None => Err(state.earliest_wait(now).unwrap_or(POLL).min(POLL)),
                }
            };
            match picked {
                Ok(entry) => {
                    let id = entry.target.message;
                    self.do_edit(entry, true).await;
                    let mut state = self.state();
                    state.in_flight -= 1;
                    state.record_edit_done(id, self.0.timing.interval);
                }
                Err(wait) => sleep(wait).await,
            }
        }
    }

    /// One edit, serialized with every other edit of the message; never fails.
    async fn do_edit(&self, entry: Entry, from_queue: bool) {
        let id = entry.target.message;
        let lock = self.state().lock_for(id);
        let _held = lock.lock().await;
        if from_queue {
            // A flush may have run while this waited for the lock: it dropped this payload or
            // a newer one replaced it. Either way this content must not land now.
            let stale = self
                .state()
                .pending
                .get(&id)
                .is_none_or(|pending| pending.seq != entry.seq);
            if stale {
                tracing::debug!(
                    message_id = id.get(),
                    reason = "flushed or replaced while waiting",
                    "edit-queue: stale payload skipped"
                );
                return;
            }
        }
        let timing = &self.0.timing;
        let result = timeout(
            timing.http_timeout,
            self.0.out.edit(entry.target, &entry.edit),
        )
        .await;
        let mut state = self.state();
        let error = match result {
            Ok(Ok(())) => {
                let wait = entry.queued_at.elapsed();
                let lane = if entry.urgent {
                    &mut state.stats.urgent
                } else {
                    &mut state.stats.plain
                };
                lane.record(wait);
                state.settle(&entry);
                return;
            }
            Err(_) => {
                // A black-holed connection answers nothing; retried later, no attempt counted.
                tracing::warn!(
                    message_id = id.get(),
                    ms = timing.http_timeout.as_millis() as u64,
                    "edit-queue: edit timed out; retrying later"
                );
                state.requeue(entry, timing.http_timeout, timing.interval);
                return;
            }
            Ok(Err(error)) => error,
        };
        if error.is_transient() {
            let attempt = {
                let count = state.attempts.entry(id).or_default();
                *count += 1;
                *count
            };
            if attempt >= timing.max_attempts {
                tracing::error!(
                    message_id = id.get(),
                    count = attempt,
                    %error,
                    status = ?error.status(),
                    "edit-queue: edit still failing; giving up"
                );
                state.settle(&entry);
                return;
            }
            let delay = timing
                .backoff
                .get((attempt - 1) as usize)
                .or(timing.backoff.last())
                .copied()
                .unwrap_or_default();
            tracing::warn!(
                message_id = id.get(),
                count = attempt,
                ms = delay.as_millis() as u64,
                %error,
                status = ?error.status(),
                "edit-queue: edit failed transiently; retrying"
            );
            state.requeue(entry, delay, timing.interval);
        } else if error.is_dead() {
            tracing::info!(
                message_id = id.get(),
                %error,
                status = ?error.status(),
                "edit-queue: message gone; closed"
            );
            state.close(id);
        } else if error.is_rate_limited() {
            let delay = error.retry_after();
            tracing::warn!(
                message_id = id.get(),
                ms = delay.as_millis() as u64,
                "edit-queue: rate limited; retrying"
            );
            state.requeue(entry, delay, timing.interval);
        } else {
            tracing::warn!(
                message_id = id.get(),
                %error,
                status = ?error.status(),
                "edit-queue: edit failed; payload dropped"
            );
            state.settle(&entry);
        }
    }
}

/// Ends a flush even when its future is dropped: counts it done and wakes the worker for a
/// payload it requeued.
struct FlushDone<'a> {
    queue: &'a EditQueue,
    message: MessageId,
}

impl Drop for FlushDone<'_> {
    fn drop(&mut self) {
        {
            let mut state = self.queue.state();
            state.in_flight -= 1;
            state.record_edit_done(self.message, self.queue.0.timing.interval);
        }
        self.queue.ensure_worker();
    }
}
