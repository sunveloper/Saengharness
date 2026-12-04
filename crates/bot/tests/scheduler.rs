//! `scheduler`: the tick's store-failure paths, the host-refused job, the ticking loop over a
//! paused clock, and `LiveHost` (Discord state lookup + job queue) over the fake Discord.
//! The happy-path tick lives in `lounge.rs`. Doc `docs/lounge.md`.

use crate::fake;

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use bot::dispatch::Job;
use bot::dispatch::commands::JobControl;
use bot::lounge::{self, Lounge};
use bot::out::ChannelState;
use bot::scheduler::{self, Host, HostFut, LiveHost};
use fake::*;
use rusqlite::Connection;
use twilight_model::id::Id;

/// A host with fixed per-channel states; `accept` = what `start` answers.
struct Recorder {
    states: Vec<(i64, Option<ChannelState>)>,
    accept: bool,
    started: Mutex<Vec<(i64, String)>>,
}

impl Recorder {
    fn new(accept: bool) -> Arc<Self> {
        Self::with(accept, &[])
    }

    fn with(accept: bool, states: &[(i64, Option<ChannelState>)]) -> Arc<Self> {
        Arc::new(Self {
            states: states.to_vec(),
            accept,
            started: Mutex::new(Vec::new()),
        })
    }

    fn started(&self) -> Vec<(i64, String)> {
        self.started.lock().unwrap().clone()
    }
}

impl Host for Recorder {
    fn state(&self, channel: i64) -> HostFut<'_, Option<ChannelState>> {
        let state = self
            .states
            .iter()
            .find(|(c, _)| *c == channel)
            .map_or(Some(ChannelState::Open), |(_, s)| *s);
        Box::pin(async move { state })
    }
    fn start(&self, channel: i64, prompt: String) -> bool {
        self.started.lock().unwrap().push((channel, prompt));
        self.accept
    }
}

/// A real on-disk store; `sql` runs on a second connection (a trigger that makes one write
/// kind fail while reads keep working).
fn store_with(sql: &str) -> (tempfile::TempDir, Lounge) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bot.db");
    let store = Lounge::open(&path).unwrap();
    if !sql.is_empty() {
        Connection::open(&path).unwrap().execute_batch(sql).unwrap();
    }
    (dir, store)
}

const NO_UPDATE: &str = "CREATE TRIGGER no_update BEFORE UPDATE ON scheduled_tasks \
     BEGIN SELECT RAISE(ABORT, 'update blocked'); END;";
const NO_DELETE: &str = "CREATE TRIGGER no_delete BEFORE DELETE ON scheduled_tasks \
     BEGIN SELECT RAISE(ABORT, 'delete blocked'); END;";

fn logged(log: &fake::Log, needle: &str) -> bool {
    log.borrow().iter().any(|line| line.contains(needle))
}

// ── run_due: failures ──

#[tokio::test]
async fn an_unreadable_store_ends_the_tick_with_nothing_fired() {
    let log = fake::captured();
    // No tables at all: the due-task query fails.
    let store = Lounge::new(Connection::open_in_memory().unwrap());
    let host = Recorder::new(true);
    assert_eq!(scheduler::run_due(&store, host.as_ref(), 1.0e9).await, 0);
    assert!(host.started().is_empty());
    assert!(logged(&log, "scheduler: tick failed"), "{:?}", log.borrow());
}

#[tokio::test]
async fn a_failed_reschedule_skips_the_run_instead_of_firing_it_every_tick() {
    let log = fake::captured();
    let (_dir, store) = store_with(NO_UPDATE);
    let task = store.create_task(5, "repeat", 60, 1000.0).unwrap();
    let host = Recorder::new(true);
    assert_eq!(scheduler::run_due(&store, host.as_ref(), 1100.0).await, 0);
    assert!(host.started().is_empty(), "no new slot: not fired");
    assert_eq!(
        store.task(task.id).unwrap().unwrap().next_run_at,
        1060.0,
        "row untouched"
    );
    assert!(
        logged(&log, "scheduler: reschedule failed"),
        "{:?}",
        log.borrow()
    );
}

#[tokio::test]
async fn a_wakeup_that_cannot_be_deleted_is_not_fired() {
    let log = fake::captured();
    let (_dir, store) = store_with("");
    let wake = store.create_wakeup(5, "once", 60, 1000.0).unwrap();
    store
        .confirm_wakeup(wake.id, 1000.0)
        .unwrap()
        .expect("armed");
    Connection::open(store.path().unwrap())
        .unwrap()
        .execute_batch(NO_DELETE)
        .unwrap();
    let host = Recorder::new(true);
    assert_eq!(scheduler::run_due(&store, host.as_ref(), 1100.0).await, 0);
    assert!(
        host.started().is_empty(),
        "a stuck one-shot must not repeat"
    );
    assert!(store.task(wake.id).unwrap().is_some());
    assert!(
        logged(&log, "scheduler: reschedule failed"),
        "{:?}",
        log.borrow()
    );
}

#[tokio::test]
async fn a_gone_thread_whose_task_cannot_be_deleted_keeps_it_and_fires_nothing() {
    let log = fake::captured();
    let (_dir, store) = store_with(NO_DELETE);
    let task = store.create_task(9, "orphan", 60, 1000.0).unwrap();
    let host = Recorder::with(true, &[(9, Some(ChannelState::Gone))]);
    assert_eq!(scheduler::run_due(&store, host.as_ref(), 1100.0).await, 0);
    assert!(host.started().is_empty());
    assert_eq!(
        store.task(task.id).unwrap().unwrap().next_run_at,
        1060.0,
        "not rescheduled either: the close failed, the next tick retries it"
    );
    assert!(
        logged(&log, "scheduler: close failed"),
        "{:?}",
        log.borrow()
    );
}

#[tokio::test]
async fn a_job_the_host_refuses_is_not_counted_but_the_task_moves_on() {
    let log = fake::captured();
    let (_dir, store) = store_with("");
    let task = store.create_task(5, "busy", 60, 1000.0).unwrap();
    let host = Recorder::new(false);
    assert_eq!(scheduler::run_due(&store, host.as_ref(), 1100.0).await, 0);
    assert_eq!(host.started(), vec![(5, "busy".to_owned())], "it was tried");
    assert_eq!(
        store.task(task.id).unwrap().unwrap().next_run_at,
        1120.0,
        "rescheduled on the grid before the start"
    );
    assert!(
        logged(&log, "scheduler: job not started"),
        "{:?}",
        log.borrow()
    );
}

// ── run_loop ──

#[tokio::test(start_paused = true)]
async fn the_loop_waits_for_the_host_then_fires_due_tasks_on_a_tick() {
    let log = fake::captured();
    let (_dir, store) = store_with("");
    let store = Arc::new(store);
    let now = lounge::now();
    let task = store.create_task(31, "tick me", 60, now - 1000.0).unwrap();
    let due_at = task.next_run_at;
    let host_cell: Arc<OnceLock<Arc<dyn Host>>> = Arc::new(OnceLock::new());
    let recorder = Recorder::new(true);
    let looping = tokio::spawn(scheduler::run_loop(store.clone(), host_cell.clone()));

    // No host yet: the loop polls once a second and fires nothing, however long.
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(recorder.started().is_empty());
    assert_eq!(store.task(task.id).unwrap().unwrap().next_run_at, due_at);

    host_cell
        .set(recorder.clone() as Arc<dyn Host>)
        .ok()
        .unwrap();
    // The poll sees the host within a second; the first tick is skipped, the next lands
    // one TICK later.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        recorder.started().is_empty(),
        "no run before the first tick"
    );
    tokio::time::sleep(scheduler::TICK + Duration::from_secs(2)).await;
    assert_eq!(recorder.started(), vec![(31, "tick me".to_owned())]);
    let next = store.task(task.id).unwrap().unwrap().next_run_at;
    assert!(next > now, "moved to a future slot: {next}");
    let steps = (next - due_at) / 60.0;
    assert!((steps - steps.round()).abs() < 1e-6, "on the grid: {steps}");

    // Not due again within the following tick: nothing new.
    tokio::time::sleep(scheduler::TICK).await;
    assert_eq!(recorder.started().len(), 1);
    assert!(logged(&log, "scheduler: loop on"), "{:?}", log.borrow());
    looping.abort();
}

// ── LiveHost ──

#[derive(Default)]
struct Jobs {
    accept: bool,
    seen: Mutex<Vec<Job>>,
}

impl JobControl for Jobs {
    fn running(&self, _: u64) -> Vec<String> {
        Vec::new()
    }
    fn cancel_pending(&self, _: u64) -> Vec<String> {
        Vec::new()
    }
    fn owner_spoke(&self, _: u64) -> bool {
        false
    }
    fn continue_on(&self, _: u64, _: u32) {}
    fn continue_take(&self, _: u64) -> bool {
        false
    }
    fn backend(&self, _: u64) -> String {
        "claude".to_owned()
    }
    fn set_backend(&self, _: u64, _: &str) -> bool {
        true
    }
    fn display_name(&self, backend: &str) -> String {
        backend.to_owned()
    }
    fn clear_reset(&self, _: u64) {}
    fn repo(&self, _: u64) -> Option<String> {
        None
    }
    fn mute_carryover(&self, _: &str) -> bool {
        true
    }
    fn start_watched(
        &self,
        job: Job,
    ) -> Option<(String, tokio::sync::oneshot::Receiver<(bool, String)>)> {
        self.seen.lock().unwrap().push(job);
        let (_tx, rx) = tokio::sync::oneshot::channel();
        self.accept.then(|| ("job1".to_owned(), rx))
    }
}

fn live(accept: bool) -> (Arc<Fake>, Arc<Jobs>, LiveHost) {
    let fake = Fake::new();
    let jobs = Arc::new(Jobs {
        accept,
        ..Jobs::default()
    });
    let host = LiveHost {
        out: out(&fake),
        jobs: jobs.clone(),
    };
    (fake, jobs, host)
}

#[tokio::test]
async fn the_live_host_reads_the_thread_state_from_discord() {
    let (fake, _jobs, host) = live(true);
    let c = CHANNEL as i64;
    assert_eq!(host.state(c).await, Some(ChannelState::Open));
    fake.lock()
        .channels
        .insert(CHANNEL, Ok(ChannelState::Closed));
    assert_eq!(host.state(c).await, Some(ChannelState::Closed));
    // A dead lookup (404) is a vanished thread; any other failure is "unknown": fire anyway.
    fake.lock().channels.insert(CHANNEL, Err(http(404)));
    assert_eq!(host.state(c).await, Some(ChannelState::Gone));
    fake.lock().channels.insert(CHANNEL, Err(http(500)));
    assert_eq!(host.state(c).await, None);
    fake.lock().channels.insert(CHANNEL, Err(transport("dns")));
    assert_eq!(host.state(c).await, None);
}

#[tokio::test]
async fn a_channel_id_discord_cannot_hold_reads_as_gone_and_never_starts() {
    let (_fake, jobs, host) = live(true);
    for bad in [0_i64, -1, i64::MIN] {
        assert_eq!(host.state(bad).await, Some(ChannelState::Gone), "{bad}");
        assert!(!host.start(bad, "x".to_owned()), "{bad}");
    }
    assert!(jobs.seen.lock().unwrap().is_empty(), "no job queued");
}

#[tokio::test]
async fn the_live_host_queues_the_prompt_as_a_bot_typed_job() {
    let (_fake, jobs, host) = live(true);
    assert!(host.start(CHANNEL as i64, "run the check".to_owned()));
    assert_eq!(
        *jobs.seen.lock().unwrap(),
        vec![Job {
            channel: Id::new(CHANNEL),
            prompt: "run the check".to_owned(),
            message: None,
            new_thread: false,
            repo: None,
            backend: None,
            kind: bot::dispatch::TurnKind::Bot,
        }]
    );
}

#[tokio::test]
async fn a_job_side_that_does_not_start_reads_as_not_started() {
    let (_fake, jobs, host) = live(false);
    assert!(!host.start(CHANNEL as i64, "p".to_owned()));
    assert_eq!(jobs.seen.lock().unwrap().len(), 1, "it was offered");
}

#[tokio::test]
async fn a_tick_through_the_live_host_closes_a_dead_thread_and_queues_a_live_one() {
    let (fake, jobs, host) = live(true);
    fake.lock().channels.insert(8, Err(http(404)));
    let (_dir, store) = store_with("");
    let dead = store.create_task(8, "dead", 60, 0.0).unwrap();
    let alive = store.create_task(CHANNEL as i64, "alive", 60, 0.0).unwrap();
    assert_eq!(scheduler::run_due(&store, &host, 61.0).await, 1);
    assert!(store.task(dead.id).unwrap().is_none(), "404: task closed");
    assert_eq!(store.task(alive.id).unwrap().unwrap().next_run_at, 120.0);
    let seen = jobs.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        (seen[0].channel.get(), seen[0].prompt.as_str()),
        (CHANNEL, "alive")
    );
}
