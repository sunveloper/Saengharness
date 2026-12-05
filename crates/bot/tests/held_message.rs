//! Held message cards wired in (docs/held-message.md): the dispatcher's hold, the router's
//! three buttons, the boot repaint. The turn-end flush lives in `jobs.rs` (its rig).

use crate::fake;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot::cards::Cards;
use bot::dispatch::commands::JobControl;
use bot::dispatch::{Dispatcher, Incoming, Input, Job};
use bot::held_message::{self as held, Action, Held, Replay, Status};
use bot::out::{DELETE_CUSTOM_ID, Edit, MessageRef};
use bot::router::{Click, Router};
use fake::*;
use tokio::sync::mpsc::{self, UnboundedReceiver};
use twilight_model::channel::message::Component;
use twilight_model::id::Id;

const MAIN: u64 = CHANNEL;
const THREAD: u64 = 70;
const OWNER: u64 = 42;
const JOB: &str = "job-1";

#[derive(Default)]
struct FakeJobs {
    running: Mutex<Vec<String>>,
}

impl FakeJobs {
    fn set(&self, ids: &[&str]) {
        *self.running.lock().unwrap() = ids.iter().map(|s| s.to_string()).collect();
    }
}

impl JobControl for FakeJobs {
    fn running(&self, _: u64) -> Vec<String> {
        self.running.lock().unwrap().clone()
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
}

fn cards() -> (tempfile::TempDir, Arc<Cards>) {
    let dir = tempfile::tempdir().unwrap();
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    (dir, Arc::new(Cards::new(conn)))
}

/// (label, enabled) of every button in `components`.
fn buttons(components: &[Component]) -> Vec<(String, bool)> {
    components
        .iter()
        .flat_map(|c| match c {
            Component::ActionRow(row) => buttons(&row.components),
            Component::Button(b) => vec![(b.label.clone().unwrap_or_default(), !b.disabled)],
            _ => Vec::new(),
        })
        .collect()
}

fn enabled(components: &[Component]) -> Vec<bool> {
    buttons(components).into_iter().map(|(_, on)| on).collect()
}

// ---- dispatch hold ----

struct DRig {
    fake: Arc<Fake>,
    dispatcher: Dispatcher,
    jobs: UnboundedReceiver<Job>,
    control: Arc<FakeJobs>,
    cards: Arc<Cards>,
    _dir: tempfile::TempDir,
}

fn drig(hold: bool) -> DRig {
    let fake = Fake::new();
    let (sender, jobs) = mpsc::unbounded_channel();
    let (dir, cards) = self::cards();
    let control = Arc::new(FakeJobs::default());
    let mut dispatcher = Dispatcher::new(
        out(&fake),
        Some(Id::new(MAIN)),
        Some(Id::new(OWNER)),
        Box::new(|_, title: &str| title.to_owned()),
        sender,
    );
    if hold {
        dispatcher = dispatcher.with_held(cards.clone(), control.clone() as Arc<dyn JobControl>);
    }
    DRig {
        fake,
        dispatcher,
        jobs,
        control,
        cards,
        _dir: dir,
    }
}

fn in_thread(id: u64, content: &str) -> Incoming {
    Incoming {
        id: Id::new(id),
        channel: Id::new(THREAD),
        parent: Some(Id::new(MAIN)),
        author: Id::new(OWNER),
        own: false,
        content: content.to_owned(),
        material: false,
        title: None,
    }
}

impl DRig {
    async fn send(&self, message: Incoming) {
        self.dispatcher.handle(Input::Message(message)).await;
    }
    fn jobs(&mut self) -> Vec<Job> {
        std::iter::from_fn(|| self.jobs.try_recv().ok()).collect()
    }
}

#[tokio::test]
async fn held_busy_thread_message_is_a_card_not_a_job() {
    let mut r = drig(true);
    r.control.set(&[JOB]);
    r.send(in_thread(500, "also fix the footer")).await;
    assert!(r.jobs().is_empty(), "no job while a turn runs");
    let sent = r.fake.lock().sent.clone();
    assert_eq!(sent.len(), 1, "one card: {sent:?}");
    let (channel, card) = &sent[0];
    assert_eq!(*channel, THREAD);
    assert!(card.content.contains("No. 1"), "{}", card.content);
    let ids = button_ids(&card.components);
    assert_eq!(ids.len(), 3, "{ids:?}");
    assert!(
        !ids.iter().any(|id| id == DELETE_CUSTOM_ID),
        "no ✖: {ids:?}"
    );
    assert_eq!(enabled(&card.components), [false, true, false]);
    let stored = held::list(&r.cards, Id::new(THREAD)).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].prompt, "also fix the footer");
    assert_eq!(stored[0].turn_job, JOB);
    assert_eq!(stored[0].message, Some(500));
}

#[tokio::test]
async fn held_idle_thread_or_switch_off_starts_the_job() {
    let mut idle = drig(true);
    idle.send(in_thread(500, "go")).await;
    assert_eq!(idle.jobs().len(), 1, "idle thread = job");
    assert!(idle.fake.lock().sent.is_empty());

    let mut off = drig(false);
    off.control.set(&[JOB]);
    off.send(in_thread(501, "go")).await;
    assert_eq!(off.jobs().len(), 1, "switch off = FIFO job");
    assert!(off.fake.lock().sent.is_empty());
}

#[tokio::test]
async fn held_store_failure_falls_back_to_a_normal_job() {
    let mut r = drig(true);
    r.control.set(&[JOB]);
    r.cards
        .with_conn(|c| c.execute("DROP TABLE cards", []))
        .unwrap();
    r.send(in_thread(500, "keep me")).await;
    let jobs = r.jobs();
    assert_eq!(jobs.len(), 1, "text never lost");
    assert_eq!(jobs[0].prompt, "keep me");
}

// ---- router clicks ----

struct RRig {
    fake: Arc<Fake>,
    router: Router,
    control: Arc<FakeJobs>,
    cards: Arc<Cards>,
    jobs: UnboundedReceiver<Job>,
    _dir: tempfile::TempDir,
}

fn rrig(replies: Option<bot::gate_card::Replies>) -> RRig {
    let fake = Fake::new();
    let (dir, cards) = self::cards();
    let control = Arc::new(FakeJobs::default());
    control.set(&[JOB]);
    let (sender, jobs) = mpsc::unbounded_channel();
    let (turns, _) = mpsc::unbounded_channel();
    let router = Router::new(
        new_queue(&fake),
        cards.clone(),
        Some(Id::new(MAIN)),
        Some(Id::new(OWNER)),
        turns,
    )
    .with_jobs(Some(control.clone() as Arc<dyn JobControl>))
    .with_held(Replay {
        replies,
        jobs: sender,
    });
    RRig {
        fake,
        router,
        control,
        cards,
        jobs,
        _dir: dir,
    }
}

impl RRig {
    /// A Waiting card `No. no` on message `card`, held during [`JOB`].
    fn hold(&self, card: u64, no: u32, prompt: &str) -> Held {
        let asked = MessageRef {
            channel: Id::new(THREAD),
            message: Id::new(card - 100),
        };
        let mut h = Held::new(Id::new(THREAD), no, prompt, Some(asked), JOB);
        held::insert(&self.cards, Id::new(card), &mut h).unwrap();
        h
    }
    async fn click(&self, action: Action, h: &Held) {
        self.router
            .click(Click {
                custom_id: held::custom_id(action, &h.id),
                user: Some(Id::new(OWNER)),
                channel: Some(Id::new(THREAD)),
                parent: Some(Id::new(MAIN)),
                interaction: interaction(Some(MessageRef {
                    channel: Id::new(THREAD),
                    message: Id::new(h.card),
                })),
                components: Vec::new(),
                v2: false,
                values: Vec::new(),
            })
            .await;
        // Repaints of the other cards go through the edit queue.
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    fn status(&self, h: &Held) -> Status {
        held::load(&self.cards, Id::new(h.card), &h.id)
            .unwrap()
            .unwrap()
            .status
    }
    /// The last edit that landed on `card`.
    fn last_edit(&self, card: u64) -> Option<Edit> {
        let state = self.fake.lock();
        state
            .edits
            .iter()
            .rev()
            .find(|(id, _)| *id == card)
            .map(|(_, e)| e.clone())
    }
    fn label2(&self, card: u64) -> String {
        let edit = self.last_edit(card).expect("card repainted");
        buttons(edit.components.as_deref().unwrap())[1].0.clone()
    }
}

#[tokio::test(start_paused = true)]
async fn held_next_ranks_by_press_order_and_cancel_reranks() {
    let r = rrig(None);
    let (a, b, c) = (
        r.hold(2001, 1, "a"),
        r.hold(2002, 2, "b"),
        r.hold(2003, 3, "c"),
    );
    r.click(Action::Next, &c).await;
    r.click(Action::Next, &a).await;
    r.click(Action::Next, &b).await;
    assert_eq!(r.label2(2003), held::queue_label(1));
    assert_eq!(r.label2(2001), held::queue_label(2));
    assert_eq!(r.label2(2002), held::queue_label(3));
    let queued = r.last_edit(2001).unwrap();
    assert_eq!(
        enabled(queued.components.as_deref().unwrap()),
        [false, false, true]
    );

    r.click(Action::Cancel, &c).await;
    assert_eq!(r.status(&c), Status::Waiting);
    assert_eq!(r.label2(2003), held::next_label(), "button 2 back");
    assert_eq!(
        enabled(r.last_edit(2003).unwrap().components.as_deref().unwrap()),
        [false, true, false]
    );
    assert_eq!(r.label2(2001), held::queue_label(1), "ranks shift");
    assert_eq!(r.label2(2002), held::queue_label(2));
}

#[tokio::test(start_paused = true)]
async fn held_late_next_after_the_turn_ended_queues_nothing() {
    let r = rrig(None);
    let a = r.hold(2001, 1, "a");
    r.control.set(&["job-2"]);
    r.click(Action::Next, &a).await;
    assert_eq!(r.status(&a), Status::Waiting);
    let edit = r.last_edit(2001).unwrap();
    assert_eq!(
        enabled(edit.components.as_deref().unwrap()),
        [true, false, false],
        "ended row"
    );
}

#[tokio::test(start_paused = true)]
async fn held_now_while_a_turn_runs_is_refused_and_the_card_unchanged() {
    let mut r = rrig(None);
    let a = r.hold(2001, 1, "a");
    r.control.set(&["job-2"]);
    r.click(Action::Now, &a).await;
    assert_eq!(r.status(&a), Status::Waiting);
    assert!(r.last_edit(2001).is_none(), "card unchanged");
    let sent = r.fake.lock().sent_contents();
    assert_eq!(sent, [held::refused_text()]);
    assert_eq!(r.fake.lock().defers, 1, "click acked");
    assert!(r.jobs.try_recv().is_err(), "nothing sent");
}

#[tokio::test(start_paused = true)]
async fn held_now_when_idle_is_one_owner_turn_that_answers_an_open_gate() {
    let dir = tempfile::tempdir().unwrap();
    let gates = Arc::new(bot::gate::GateStore::new(
        common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    gates.open("repo", THREAD, "ship it?", &[], "", "").unwrap();
    let repo_of: bot::gate_card::RepoOf = Arc::new(|_| "repo".to_owned());
    let mut r = rrig(Some(bot::gate_card::Replies::new(gates.clone(), repo_of)));
    let a = r.hold(2001, 1, "yes ship");
    r.control.set(&[]);
    r.click(Action::Now, &a).await;
    assert_eq!(r.status(&a), Status::Sent);
    let edit = r.last_edit(2001).unwrap();
    assert_eq!(
        enabled(edit.components.as_deref().unwrap()),
        [false, false, false]
    );
    let job = r.jobs.try_recv().expect("one turn");
    assert!(r.jobs.try_recv().is_err(), "only one");
    assert_eq!(job.kind, bot::dispatch::TurnKind::Owner);
    assert_eq!(job.message.map(|m| m.message.get()), Some(1901));
    assert!(job.prompt.contains("yes ship"), "{}", job.prompt);
    assert_ne!(job.prompt, "yes ship", "gate resume prompt");
    assert!(gates.get_open("repo", THREAD).is_none(), "gate answered");
}

#[tokio::test(start_paused = true)]
async fn held_restart_repaints_every_unsent_card_to_the_restart_row() {
    let r = rrig(None);
    let a = r.hold(2001, 1, "a");
    held::press_next(&r.cards, Id::new(2001), &a.id, Some(JOB)).unwrap();
    held::boot_repaint(&r.cards, &new_queue(&r.fake));
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(r.status(&a), Status::Waiting);
    let edit = r.last_edit(2001).expect("repainted");
    assert_eq!(
        enabled(edit.components.as_deref().unwrap()),
        [true, false, false]
    );
}
