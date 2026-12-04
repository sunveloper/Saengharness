//! The gate card (M6.2, docs/gate.md): the parked question as a Components V2 card, one lettered
//! button per option; a press or a typed reply in the thread resolves the gate and resumes the
//! turn. Discord goes through the shared fake.

use crate::fake;

use std::sync::Arc;

use bot::cards::Cards;
use bot::gate::{self, Gate, GateStore};
use bot::gate_card::{self, Pressed, Replies, already};
use bot::out::MessageRef;
use bot::out::edit_queue::EditQueue;
use bot::router::{Click, Router, Turn};
use fake::*;
use tempfile::TempDir;
use tokio::sync::mpsc::{self, UnboundedReceiver};
use twilight_model::channel::message::Component;
use twilight_model::id::Id;

const KEY: &str = "github.com/sunveloper/example";
const OWNER: u64 = 42;
/// The parked thread, under [`CHANNEL`].
const THREAD: u64 = 70;
const OPTS: [&str; 2] = ["A: ทำตาม design นี้เลย", "B) แก้ design ก่อน"];

fn opts(options: &[&str]) -> Vec<String> {
    options.iter().map(|o| (*o).to_owned()).collect()
}

fn gate_store(dir: &TempDir) -> Arc<GateStore> {
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    Arc::new(GateStore::new(conn))
}

fn open(store: &GateStore, question: &str, options: &[&str], resume: &str) -> Gate {
    store
        .open(KEY, THREAD, question, &opts(options), resume, "")
        .unwrap()
}

/// A gate as stored, without the store's option caps (no `_find_gate` patching).
fn fake_gate(options: Vec<String>) -> Gate {
    Gate {
        id: "g1".into(),
        repo_key: KEY.into(),
        channel_id: THREAD,
        question: "q?".into(),
        options,
        resume_when: String::new(),
        status: gate::Status::Open,
        answer: None,
        kind: String::new(),
        message_id: None,
        reminded_at: None,
        created_at: 0,
        resolved_at: None,
    }
}

fn flat(components: &[Component]) -> Vec<Component> {
    components
        .iter()
        .flat_map(|c| match c {
            Component::Container(c) => flat(&c.components),
            Component::ActionRow(r) => flat(&r.components),
            other => vec![other.clone()],
        })
        .collect()
}

fn buttons(components: &[Component]) -> Vec<twilight_model::channel::message::component::Button> {
    flat(components)
        .into_iter()
        .filter_map(|c| match c {
            Component::Button(b) => Some(b),
            _ => None,
        })
        .collect()
}

fn card_text(components: &[Component]) -> String {
    flat(components)
        .into_iter()
        .filter_map(|c| match c {
            Component::TextDisplay(t) => Some(t.content),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn card_is_v2_with_stable_custom_ids() {
    let dir = TempDir::new().unwrap();
    let store = gate_store(&dir);
    let gate = open(&store, "Which DB?", &["sqlite", "postgres"], "");
    let view = gate_card::view(&gate);
    assert!(matches!(view.as_slice(), [Component::Container(_)]));
    let slug = gate_card::repo_slug(KEY);
    let ids: Vec<String> = buttons(&view)
        .into_iter()
        .filter_map(|b| b.custom_id)
        .collect();
    assert_eq!(
        ids,
        [
            format!("saengharness:gate:{}:0:{slug}", gate.id),
            format!("saengharness:gate:{}:1:{slug}", gate.id),
        ]
    );
}

#[test]
fn card_has_one_lettered_button_per_option_only() {
    let dir = TempDir::new().unwrap();
    let store = gate_store(&dir);
    let gate = open(&store, "Which DB?", &["sqlite", "postgres"], "");
    let buttons = buttons(&gate_card::view(&gate));
    let labels: Vec<_> = buttons.iter().filter_map(|b| b.label.clone()).collect();
    assert_eq!(labels, ["A", "B"]);
    let ids: Vec<_> = buttons.iter().filter_map(|b| b.custom_id.clone()).collect();
    assert!(ids.iter().all(|id| id.len() <= 100));
    assert_eq!(
        ids.iter().collect::<std::collections::HashSet<_>>().len(),
        2
    );
    assert!(buttons.iter().all(|b| !b.disabled));
}

#[test]
fn card_shows_question_resume_condition_and_footer() {
    let dir = TempDir::new().unwrap();
    let store = gate_store(&dir);
    let gate = open(&store, "Which DB?", &["sqlite"], "owner picks a DB");
    let text = card_text(&gate_card::view(&gate));
    assert!(text.starts_with("### ⏸ รอ owner ตอบ"), "{text}");
    assert!(text.contains("Which DB?") && text.contains("owner picks a DB"));
    assert!(text.ends_with(gate_card::footer_text()), "{text}");
}

#[test]
fn card_lists_full_options_with_letters() {
    let long_a = "a".repeat(300);
    let gate = fake_gate(vec![long_a.clone(), "postgres".into()]);
    let text = gate_card::card_text(&gate);
    assert!(text.starts_with("### ⏸ รอ owner ตอบ\nq?\n\n"), "{text}");
    assert!(text.contains(&format!("**A.** {long_a}")));
    assert!(text.contains("**B.** postgres"));
}

/// An option is never cut with "…" to fit one card; the head goes first as plain
/// messages (owner rule: split, never cut) and the card keeps the tail.
#[test]
fn twenty_long_options_split_into_lead_never_cut() {
    let options: Vec<String> = (0..20)
        .map(|i| format!("{i:02}{}", "o".repeat(298)))
        .collect();
    let gate = fake_gate(options.clone());
    let (lead, text) = gate_card::layout(&gate);
    assert!(!lead.is_empty());
    assert!(text.chars().count() <= 3800, "{}", text.chars().count());
    assert!(lead.iter().all(|part| part.chars().count() <= 2000));
    let all = format!("{}\n{text}", lead.join("\n"));
    assert!(!all.contains('…'));
    for option in &options {
        assert!(all.contains(option.as_str()), "lost {}", &option[..2]);
    }
    assert!(
        text.contains("**T.** 19"),
        "the last option stays above the buttons"
    );
    assert_eq!(buttons(&gate_card::view(&gate)).len(), 20);
    // An answered card keeps the same lead, so the repaint edits only the card.
    let mut answered = gate.clone();
    answered.status = gate::Status::Resolved;
    answered.answer = Some(options[19].clone());
    let (answered_lead, answered_text) = gate_card::layout(&answered);
    assert_eq!(answered_lead, lead);
    assert!(answered_text.contains(&format!("✅ **T.** {}", options[19])));
}

#[test]
fn three_long_options_fit_in_full() {
    let options: Vec<String> = ["x", "y", "z"].iter().map(|c| c.repeat(1200)).collect();
    let gate = fake_gate(options.clone());
    let (lead, text) = gate_card::layout(&gate);
    assert!(lead.is_empty());
    assert!(options.iter().all(|o| text.contains(o.as_str())));
    assert!(!text.contains('…'));
}

#[test]
fn an_option_past_a_message_is_wrapped_never_cut() {
    let long = "w".repeat(4096);
    let gate = fake_gate(vec![long.clone()]);
    let (lead, text) = gate_card::layout(&gate);
    let all: String = format!("{}{text}", lead.concat()).replace('\n', "");
    assert!(all.contains(&long));
    assert!(text.chars().count() <= 3800);
}

#[test]
fn open_card_drops_the_options_own_letter() {
    let dir = TempDir::new().unwrap();
    let store = gate_store(&dir);
    let gate = open(&store, "q?", &OPTS, "");
    let text = gate_card::card_text(&gate);
    assert!(text.contains("**A.** ทำตาม design นี้เลย") && text.contains("**B.** แก้ design ก่อน"));
    assert!(!text.contains('✅') && !text.contains('❌'));
}

#[test]
fn a_mismatched_letter_is_kept() {
    let dir = TempDir::new().unwrap();
    let store = gate_store(&dir);
    let gate = open(&store, "q?", &["B: first", "Apple pie"], "");
    let text = gate_card::card_text(&gate);
    assert!(text.contains("**A.** B: first") && text.contains("**B.** Apple pie"));
}

#[test]
fn answered_card_ticks_the_choice_and_crosses_the_rest() {
    let dir = TempDir::new().unwrap();
    let store = gate_store(&dir);
    let gate = open(&store, "q?", &OPTS, "");
    let done = store.resolve(KEY, &gate.id, OPTS[0]).unwrap();
    let view = gate_card::view(&done);
    let text = card_text(&view);
    assert!(text.starts_with("### ▶ ตอบแล้ว"), "{text}");
    assert!(text.contains("✅ **A.** ทำตาม design นี้เลย"));
    assert!(text.contains("❌ **B.** แก้ design ก่อน"));
    assert!(!text.contains("คำตอบ:") && !text.contains(gate_card::footer_text()));
    assert!(buttons(&view).iter().all(|b| b.disabled));
}

#[test]
fn typed_answer_crosses_every_option() {
    let dir = TempDir::new().unwrap();
    let store = gate_store(&dir);
    let gate = open(&store, "q?", &OPTS, "");
    let done = store.resolve(KEY, &gate.id, "ทำแบบอื่น").unwrap();
    let text = gate_card::card_text(&done);
    assert!(text.contains("❌ **A.**") && text.contains("❌ **B.**") && !text.contains('✅'));
    assert!(!text.contains("ทำแบบอื่น"));
}

#[test]
fn repo_slug_is_safe_short_and_distinct() {
    let hash = sha1_smol::Sha1::from(KEY).digest().to_string();
    assert_eq!(
        gate_card::repo_slug(KEY),
        format!("github.com-sunveloper-example-{}", &hash[..8])
    );
    assert_eq!(gate_card::repo_slug(""), "");
    assert!(gate_card::repo_slug(" ../ ").starts_with("repo-"));
    assert_ne!(gate_card::repo_slug("a/b"), gate_card::repo_slug("a-b"));
    assert!(gate_card::repo_slug(&"x".repeat(200)).len() <= 69);
}

// ---- press, post, repaint ----

#[test]
fn press_answers_with_the_full_option_text_once() {
    let dir = TempDir::new().unwrap();
    let store = gate_store(&dir);
    let long = "postgres with pgvector and pgvectorscale extensions preinstalled";
    let gate = open(&store, "Which DB?", &["sqlite", long], "");
    let id = gate_card::custom_id(&gate, 1);
    let Pressed::Turn { gate: done, prompt } = gate_card::press(&store, &id) else {
        panic!("no turn");
    };
    assert_eq!(done.channel_id, THREAD);
    assert_eq!(done.status, gate::Status::Resolved);
    assert!(
        prompt.contains(&format!("Owner answer: {long}")),
        "{prompt}"
    );
    assert_eq!(gate_card::press(&store, &id), Pressed::Already);
    assert!(store.get_open(KEY, THREAD).is_none());
}

#[test]
fn press_on_an_unknown_gate_or_repo_is_missing() {
    let dir = TempDir::new().unwrap();
    let store = gate_store(&dir);
    let gate = open(&store, "q?", &["x"], "");
    let other =
        gate_card::custom_id(&gate, 0).replace(&gate_card::repo_slug(KEY), "other-1234abcd");
    assert_eq!(gate_card::press(&store, &other), Pressed::Missing);
    assert_eq!(
        gate_card::press(&store, "saengharness:gate:g9:0:x"),
        Pressed::Missing
    );
    assert_eq!(
        gate_card::press(&store, &gate_card::custom_id(&gate, 5)),
        Pressed::Missing
    );
    assert_eq!(
        gate_card::press(&store, "saengharness:gate:junk"),
        Pressed::Missing
    );
}

#[tokio::test(start_paused = true)]
async fn post_sends_a_v2_card_and_remembers_its_message() {
    let dir = TempDir::new().unwrap();
    let store = gate_store(&dir);
    let gate = open(&store, "q?", &["x"], "");
    let fake = Fake::new();
    let message = gate_card::post(&out(&fake), &store, Id::new(THREAD), &gate)
        .await
        .expect("card sent");
    let state = fake.lock();
    let [(channel, sent)] = state.sent.as_slice() else {
        panic!("{} sends", state.sent.len());
    };
    assert_eq!(*channel, THREAD);
    assert!(sent.v2 && sent.embeds.is_empty());
    assert!(card_text(&sent.components).contains("q?"));
    assert_eq!(
        store.all(KEY)[0].message_id,
        Some(message.get()),
        "message id kept for the repaint"
    );
}

#[tokio::test(start_paused = true)]
async fn post_falls_back_to_the_classic_embed_on_400() {
    let dir = TempDir::new().unwrap();
    let store = gate_store(&dir);
    let gate = open(&store, "q?", &["x"], "");
    let fake = Fake::new();
    fake.lock().send_fail_v2 = Some(http(400));
    gate_card::post(&out(&fake), &store, Id::new(THREAD), &gate)
        .await
        .expect("classic sent");
    let state = fake.lock();
    let (_, sent) = state.sent.last().unwrap();
    assert!(!sent.v2);
    let embed = &sent.embeds[0];
    assert!(
        embed
            .description
            .as_deref()
            .unwrap_or_default()
            .contains("q?")
    );
    assert_eq!(buttons(&sent.components).len(), 1);
    assert!(store.all(KEY)[0].message_id.is_some());
}

#[tokio::test(start_paused = true)]
async fn post_sends_the_lead_before_the_card() {
    let dir = TempDir::new().unwrap();
    let store = gate_store(&dir);
    let options: Vec<String> = (0..20)
        .map(|i| format!("{i:02}{}", "o".repeat(298)))
        .collect();
    let refs: Vec<&str> = options.iter().map(String::as_str).collect();
    let gate = open(&store, "q?", &refs, "");
    let fake = Fake::new();
    gate_card::post(&out(&fake), &store, Id::new(THREAD), &gate)
        .await
        .unwrap();
    let state = fake.lock();
    let (lead, card) = state.sent.split_at(state.sent.len() - 1);
    assert!(!lead.is_empty() && lead.iter().all(|(_, m)| !m.v2 && !m.content.is_empty()));
    assert!(card[0].1.v2);
}

#[tokio::test(start_paused = true)]
async fn typed_reply_resolves_and_repaints_the_posted_card() {
    let dir = TempDir::new().unwrap();
    let store = gate_store(&dir);
    let gate = open(&store, "q?", &OPTS, "");
    let fake = Fake::new();
    let out = out(&fake);
    let message = gate_card::post(&out, &store, Id::new(THREAD), &gate)
        .await
        .unwrap();
    let replies = Replies::new(store.clone(), Arc::new(|_| KEY.to_owned()));
    let prompt = replies.answer(&out, THREAD, "ทำแบบอื่น".into()).await;
    assert!(prompt.contains("Owner answer: ทำแบบอื่น"), "{prompt}");
    assert!(prompt.ends_with("\n\nทำแบบอื่น"));
    assert!(store.get_open(KEY, THREAD).is_none());
    let state = fake.lock();
    let (id, edit) = state.edits.last().expect("repaint");
    assert_eq!(*id, message.get());
    let components = edit.components.as_ref().unwrap();
    assert!(buttons(components).iter().all(|b| b.disabled));
    let text = card_text(components);
    assert!(
        text.starts_with("### ▶ ตอบแล้ว") && text.contains("❌ **A.**"),
        "{text}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_reply_with_no_open_gate_passes_through() {
    let dir = TempDir::new().unwrap();
    let store = gate_store(&dir);
    let fake = Fake::new();
    let replies = Replies::new(store, Arc::new(|_| KEY.to_owned()));
    let prompt = replies.answer(&out(&fake), THREAD, "hello".into()).await;
    assert_eq!(prompt, "hello");
    assert!(fake.lock().edits.is_empty());
}

// ---- the router ----

struct Rig {
    fake: Arc<Fake>,
    queue: EditQueue,
    store: Arc<GateStore>,
    router: Router,
    turns: UnboundedReceiver<Turn>,
    _dir: TempDir,
}

fn rig() -> Rig {
    let dir = TempDir::new().unwrap();
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let cards = Arc::new(Cards::new(conn));
    let store = gate_store(&dir);
    let fake = Fake::new();
    let queue = new_queue(&fake);
    let (sender, turns) = mpsc::unbounded_channel();
    let router = Router::new(
        queue.clone(),
        cards,
        Some(Id::new(CHANNEL)),
        Some(Id::new(OWNER)),
        sender,
    )
    .with_gates(Some(store.clone()));
    Rig {
        _dir: dir,
        fake,
        queue,
        store,
        router,
        turns,
    }
}

/// Posts `gate`'s card in [`THREAD`]; the owner's click on button `i`.
async fn post(rig: &Rig, gate: &Gate, i: usize) -> Click {
    let message = gate_card::post(rig.queue.out(), &rig.store, Id::new(THREAD), gate)
        .await
        .expect("card");
    let sent = rig.fake.lock().sent.last().unwrap().1.clone();
    Click {
        custom_id: gate_card::custom_id(gate, i),
        user: Some(Id::new(OWNER)),
        channel: Some(Id::new(THREAD)),
        parent: Some(Id::new(CHANNEL)),
        interaction: interaction(Some(MessageRef {
            channel: Id::new(THREAD),
            message,
        })),
        components: sent.components,
        v2: true,
        values: Vec::new(),
    }
}

#[tokio::test(start_paused = true)]
async fn pressing_an_option_resolves_and_starts_the_next_turn() {
    let mut rig = rig();
    let gate = open(&rig.store, "Which DB?", &["sqlite", "postgres"], "");
    let click = post(&rig, &gate, 1).await;
    rig.router.click(click).await;
    let turn = rig.turns.try_recv().expect("the resumed turn");
    assert_eq!(turn.channel, Id::new(THREAD));
    assert!(
        turn.text.contains("Owner answer: postgres"),
        "{}",
        turn.text
    );
    assert!(rig.store.get_open(KEY, THREAD).is_none());
    let state = rig.fake.lock();
    let (_, edit) = state.edits.last().expect("card repainted");
    assert!(edit.v2);
    let components = edit.components.as_ref().unwrap();
    assert!(buttons(components).iter().all(|b| b.disabled));
    let text = card_text(components);
    assert!(
        text.starts_with("### ▶ ตอบแล้ว") && text.contains("✅ **B.** postgres"),
        "{text}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_second_press_says_so_and_starts_nothing() {
    let mut rig = rig();
    let gate = open(&rig.store, "q?", &["x"], "");
    let first = post(&rig, &gate, 0).await;
    let late = post(&rig, &gate, 0).await;
    rig.router.click(first).await;
    rig.turns.try_recv().expect("first turn");
    rig.router.click(late).await;
    assert!(rig.turns.try_recv().is_err(), "a second turn started");
    assert_eq!(
        rig.fake.lock().sent_contents().last().map(String::as_str),
        Some(already())
    );
}

#[tokio::test(start_paused = true)]
async fn only_the_owner_may_answer() {
    let mut rig = rig();
    let gate = open(&rig.store, "q?", &["x"], "");
    let mut stranger = post(&rig, &gate, 0).await;
    stranger.user = Some(Id::new(999));
    rig.router.click(stranger).await;
    assert!(rig.turns.try_recv().is_err());
    assert!(
        rig.store.get_open(KEY, THREAD).is_some(),
        "a stranger answered"
    );
}

// ---- the remind step ----

#[tokio::test]
async fn a_reminder_is_marked_only_once_sent() {
    let dir = TempDir::new().unwrap();
    let store = gate_store(&dir);
    let gate = open(&store, "q?", &[], "");
    let now = gate.created_at + 25 * 3600;
    let sent = gate_card::remind_once(&store, 24, now, |_| async { false }).await;
    assert_eq!(sent, 0);
    assert_eq!(
        store.due_reminders(24, now).len(),
        1,
        "a failed send stays due"
    );
    let mut texts = Vec::new();
    let sent = gate_card::remind_once(&store, 24, now, |text| {
        texts.push(text);
        async { true }
    })
    .await;
    assert_eq!(sent, 1);
    assert!(texts[0].contains("🔔 gate g1"), "{texts:?}");
    assert!(store.due_reminders(24, now).is_empty());
    assert_eq!(
        gate_card::remind_once(&store, 24, now, |_| async { true }).await,
        0
    );
}

// ---- the dispatcher hook ----

#[tokio::test(start_paused = true)]
async fn an_owner_message_in_the_parked_thread_answers_through_dispatch() {
    use bot::dispatch::{Dispatcher, Incoming, Input};
    let dir = TempDir::new().unwrap();
    let store = gate_store(&dir);
    let gate = open(&store, "q?", &OPTS, "");
    let fake = Fake::new();
    let (sender, mut jobs) = mpsc::unbounded_channel();
    let dispatcher = Dispatcher::new(
        out(&fake),
        Some(Id::new(CHANNEL)),
        Some(Id::new(OWNER)),
        Box::new(|_, title: &str| title.to_owned()),
        sender,
    )
    .with_gate_replies(Replies::new(store.clone(), Arc::new(|_| KEY.to_owned())));
    let message = Incoming {
        id: Id::new(1),
        channel: Id::new(THREAD),
        parent: Some(Id::new(CHANNEL)),
        author: Id::new(OWNER),
        own: false,
        content: "ทำแบบอื่น".into(),
        material: false,
        title: None,
    };
    dispatcher.handle(Input::Message(message)).await;
    let job = jobs.try_recv().expect("the thread's job");
    assert!(
        job.prompt.contains("Owner answer: ทำแบบอื่น"),
        "{}",
        job.prompt
    );
    assert_eq!(
        store.find(KEY, &gate.id).unwrap().status,
        gate::Status::Resolved
    );
}
