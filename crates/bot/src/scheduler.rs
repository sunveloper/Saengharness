//! Scheduled-task loop: every [`TICK`], each due task in [`crate::lounge::Lounge`] is moved to
//! its next grid slot and its prompt handed to the job queue of its thread. docs/lounge.md.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::dispatch::channel_id;
use crate::dispatch::commands::JobControl;
use crate::lounge::Lounge;
use crate::out::{ChannelState, Out};

/// Scheduler tick interval.
pub const TICK: Duration = Duration::from_secs(30);

pub type HostFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What a tick needs from Discord and the job queue.
pub trait Host: Send + Sync {
    /// The thread's state; `None` = the lookup failed (fire anyway).
    fn state(&self, channel: i64) -> HostFut<'_, Option<ChannelState>>;
    /// Queues `prompt` as a job in `channel` (FIFO behind a running one); `false` = not started.
    fn start(&self, channel: i64, prompt: String) -> bool;
}

/// The first slot after `now` on the grid `next_run_at + k * interval`: a late tick does not
/// drift the schedule, and missed runs are skipped rather than fired in a burst.
pub fn next_run(next_run_at: f64, interval: i64, now: f64) -> f64 {
    let step = interval.max(1) as f64;
    let k = ((now - next_run_at) / step).floor().max(0.0) + 1.0;
    next_run_at + k * step
}

/// One tick: fires every due task (by id); a gone thread closes (deletes) its task, an archived
/// one skips this run. Returns how many jobs were queued.
pub async fn run_due(store: &Lounge, host: &dyn Host, now: f64) -> usize {
    let due = match store.due_tasks(now) {
        Ok(due) => due,
        Err(error) => {
            tracing::error!(%error, "scheduler: tick failed");
            return 0;
        }
    };
    let mut fired = 0;
    for task in due {
        let state = host.state(task.channel_id).await;
        if state == Some(ChannelState::Gone) {
            match store.delete_task(task.id) {
                Ok(_) => tracing::info!(
                    task = task.id,
                    channel = task.channel_id,
                    reason = "thread gone",
                    "scheduler: task closed"
                ),
                Err(error) => tracing::error!(%error, task = task.id, "scheduler: close failed"),
            }
            continue;
        }
        // Owner 2026-11-09: a wakeup the owner never confirmed does not run; it expires and the
        // owner's next message tells the model (`Lounge::take_wakeup_notes`).
        if task.state == crate::lounge::WAKE_ASKED {
            match store.expire_wakeup(task.id) {
                Ok(_) => tracing::info!(
                    task = task.id,
                    channel = task.channel_id,
                    reason = "not confirmed by its run time",
                    "scheduler: wakeup expired"
                ),
                Err(error) => tracing::error!(%error, task = task.id, "scheduler: expire failed"),
            }
            continue;
        }
        let next = next_run(task.next_run_at, task.interval_seconds, now);
        // A one-shot wakeup goes before it fires: a failed delete must not fire it every tick.
        let settled = if task.once {
            store.delete_task(task.id).map(|_| ())
        } else {
            store.reschedule(task.id, next)
        };
        if let Err(error) = settled {
            // Firing without a new slot would repeat every tick: skip it.
            tracing::error!(%error, task = task.id, "scheduler: reschedule failed");
            continue;
        }
        if state == Some(ChannelState::Closed) {
            tracing::warn!(
                task = task.id,
                channel = task.channel_id,
                outcome = "skipped",
                "scheduler: thread archived"
            );
            continue;
        }
        if state.is_none() {
            tracing::warn!(
                task = task.id,
                channel = task.channel_id,
                outcome = "fired",
                "scheduler: thread lookup failed"
            );
        }
        if host.start(task.channel_id, task.prompt.clone()) {
            fired += 1;
            tracing::info!(
                task = task.id,
                channel = task.channel_id,
                next_run_at = next,
                "scheduler: task fired"
            );
        } else {
            tracing::warn!(
                task = task.id,
                channel = task.channel_id,
                "scheduler: job not started"
            );
        }
    }
    fired
}

/// Ticks forever once the commands closure filled `host` (it holds the job queue).
pub async fn run_loop(store: Arc<Lounge>, host: Arc<OnceLock<Arc<dyn Host>>>) {
    let host = loop {
        if let Some(host) = host.get() {
            break host.clone();
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    tracing::info!(tick_s = TICK.as_secs(), "scheduler: loop on");
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;
    loop {
        tick.tick().await;
        run_due(&store, host.as_ref(), crate::lounge::now()).await;
    }
}

/// Discord + the job consumer.
pub struct LiveHost {
    pub out: Out,
    pub jobs: Arc<dyn JobControl>,
}

impl Host for LiveHost {
    fn state(&self, channel: i64) -> HostFut<'_, Option<ChannelState>> {
        Box::pin(async move {
            let Some(id) = channel_id(channel) else {
                return Some(ChannelState::Gone);
            };
            crate::thread_presence::presence(&self.out, id).await.ok()
        })
    }

    fn start(&self, channel: i64, prompt: String) -> bool {
        let Ok(channel) = u64::try_from(channel) else {
            tracing::error!(
                channel,
                reason = "negative channel id",
                "scheduler: task not started"
            );
            return false;
        };
        crate::card_job::start_watched(&*self.jobs, channel, prompt, false).is_some()
    }
}
