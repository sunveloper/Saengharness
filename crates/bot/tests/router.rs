//! The component router: a bot answers only clicks on its own cards or in its own channel and
//! threads (several machines share one Discord app), only from the owner, then by custom id:
//! ✖ deletes, an ActionCard button starts its turn.

use crate::fake;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use bot::cards::{Card, Cards, Chip, disable_buttons, followups_card};
use bot::dispatch::commands::JobControl;
use bot::out::edit_queue::EditQueue;
use bot::out::{DELETE_CUSTOM_ID, MessageRef};
use bot::router::{Click, Router, Turn};
use fake::*;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::time::sleep;
use twilight_model::application::interaction::Interaction as Gateway;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;

/// This bot's main channel, where [`msg`] points.
const OWN: u64 = CHANNEL;
/// Another machine's main channel.
const OTHER: u64 = 222;
const THREAD: u64 = 999;
const OWNER: u64 = 42;
/// A message no card row knows.
const PLAIN: u64 = 901;

struct Rig {
    fake: Arc<Fake>,
    queue: EditQueue,
    cards: Arc<Cards>,
    router: Router,
    turns: UnboundedReceiver<Turn>,
    dir: TempDir,
}

impl Rig {
    fn db(&self) -> PathBuf {
        self.dir.path().join("bot.db")
    }
}

fn rig(main: Option<u64>, owner: Option<u64>) -> Rig {
    let dir = tempfile::tempdir().expect("temp dir");
    let conn =
        common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).expect("open bot.db");
    let cards = Arc::new(Cards::new(conn));
    let fake = Fake::new();
    let queue = new_queue(&fake);
    let (sender, turns) = mpsc::unbounded_channel();
    let router = Router::new(
        queue.clone(),
        cards.clone(),
        main.map(Id::new),
        owner.map(Id::new),
        sender,
    );
    Rig {
        dir,
        fake,
        queue,
        cards,
        router,
        turns,
    }
}

/// The owner clicking `custom_id` on [`PLAIN`] in `channel`, a thread of `parent` when set.
fn click(custom_id: &str, channel: u64, parent: Option<u64>) -> Click {
    Click {
        custom_id: custom_id.to_owned(),
        user: Some(Id::new(OWNER)),
        channel: Some(Id::new(channel)),
        parent: parent.map(Id::new),
        interaction: interaction(Some(MessageRef {
            channel: Id::new(channel),
            message: Id::new(PLAIN),
        })),
        components: Vec::new(),
        v2: false,
        values: Vec::new(),
    }
}

/// Nothing answered: no ack, no message, no edit, no delete.
fn untouched(state: &State) -> bool {
    state.defers == 0
        && state.sent.is_empty()
        && state.edits.is_empty()
        && state.original_edits.is_empty()
        && state.deletes.is_empty()
}

fn chips() -> Card {
    followups_card(&[
        Chip {
            label: "Suite".to_owned(),
            prompt: "run suite".to_owned(),
        },
        Chip {
            label: "Push".to_owned(),
            prompt: "push".to_owned(),
        },
    ])
}

/// A card as Discord holds it.
struct Posted {
    target: MessageRef,
    components: Vec<Component>,
    v2: bool,
}

impl Posted {
    /// The owner clicking its button `custom_id`.
    fn click(&self, custom_id: &str) -> Click {
        Click {
            interaction: interaction(Some(self.target)),
            components: self.components.clone(),
            v2: self.v2,
            ..click(custom_id, self.target.channel.get(), None)
        }
    }
}

/// Posts the two-chip follow-up card (Suite: "run suite", Push: "push") in `channel`.
async fn post(rig: &Rig, channel: u64) -> Posted {
    let message = rig
        .cards
        .send(rig.queue.out(), Id::new(channel), &chips())
        .await
        .expect("send card");
    let sent = rig.fake.lock().sent.last().expect("card sent").1.clone();
    Posted {
        target: MessageRef {
            channel: Id::new(channel),
            message,
        },
        components: sent.components,
        v2: sent.v2,
    }
}

/// A guild button click as the gateway delivers it: by the owner, on Components V2 message
/// [`PLAIN`] in `channel_id`; `channel` is Discord's partial channel object.
fn gateway(custom_id: &str, channel_id: u64, channel: Option<Value>) -> Gateway {
    let mut raw = json!({
        "application_id": "1",
        "authorizing_integration_owners": {},
        "channel_id": channel_id.to_string(),
        "data": {"custom_id": custom_id, "component_type": 2},
        "id": "2",
        "member": {
            "deaf": false, "flags": 0, "mute": false, "roles": [],
            "user": {"id": OWNER.to_string(), "username": "owner", "discriminator": "0"},
        },
        "message": {
            "attachments": [],
            "author": {"id": "1", "username": "bot", "discriminator": "0", "bot": true},
            "channel_id": channel_id.to_string(),
            "components": [{"type": 17, "components": [
                {"type": 10, "content": "card"},
                {"type": 1, "components": [
                    {"type": 2, "style": 2, "label": "A", "custom_id": "saengharness:followup:0"},
                ]},
            ]}],
            "content": "",
            "embeds": [],
            "flags": 32768,
            "id": PLAIN.to_string(),
            "mention_everyone": false,
            "mention_roles": [],
            "mentions": [],
            "pinned": false,
            "timestamp": "2026-10-21T00:00:00.000000+00:00",
            "tts": false,
            "type": 0,
        },
        "token": "token",
        "type": 3,
        "version": 1,
    });
    if let Some(channel) = channel {
        raw["channel"] = channel;
    }
    serde_json::from_value(raw).expect("a gateway interaction")
}

#[tokio::test(start_paused = true)]
async fn foreign_channel_and_foreign_thread_clicks_get_no_response() {
    for custom_id in [DELETE_CUSTOM_ID, "other:gate:approve:3"] {
        for (channel, parent) in [(OTHER, None), (THREAD, Some(OTHER))] {
            let rig = rig(Some(OWN), Some(OWNER));
            rig.router.click(click(custom_id, channel, parent)).await;
            assert!(untouched(&rig.fake.lock()), "{custom_id} in {channel}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn own_channel_own_thread_and_any_channel_without_a_main_are_answered() {
    for (main, channel, parent) in [
        (Some(OWN), OWN, None),
        (Some(OWN), THREAD, Some(OWN)),
        (None, OTHER, None),
    ] {
        let rig = rig(main, Some(OWNER));
        rig.router
            .click(click(DELETE_CUSTOM_ID, channel, parent))
            .await;
        assert_eq!(rig.fake.lock().deletes, [PLAIN], "{channel}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_multi_pick_on_the_follow_up_card_starts_one_turn_with_every_step() {
    let mut rig = rig(Some(OWN), Some(OWNER));
    let card = post(&rig, OWN).await;
    let pick = Click {
        values: vec!["1".to_owned(), "0".to_owned()],
        ..card.click("saengharness:followup:multi")
    };
    rig.router.click(pick).await;
    assert_eq!(
        rig.turns.try_recv().ok(),
        Some(Turn {
            channel: Id::new(OWN),
            text: bot::cards::multi_prompt(&["run suite".into(), "push".into()], true),
            kind: bot::dispatch::TurnKind::Owner,
        })
    );
}

#[tokio::test(start_paused = true)]
async fn own_card_is_answered_outside_the_main_channel() {
    let mut rig = rig(Some(OWN), Some(OWNER));
    let card = post(&rig, OTHER).await;
    rig.router
        .click(card.click("saengharness:followup:1"))
        .await;
    assert_eq!(
        rig.turns.try_recv().ok(),
        Some(Turn {
            channel: Id::new(OTHER),
            text: "push".to_owned(),
            kind: bot::dispatch::TurnKind::Owner,
        })
    );
}

#[tokio::test(start_paused = true)]
async fn without_the_channel_object_the_channel_id_decides() {
    for (channel_id, answered) in [(OWN, true), (OTHER, false)] {
        let rig = rig(Some(OWN), Some(OWNER));
        let click = Click::from_interaction(&gateway(DELETE_CUSTOM_ID, channel_id, None))
            .expect("a component click");
        assert_eq!(
            (click.channel, click.parent),
            (Some(Id::new(channel_id)), None)
        );
        rig.router.click(click).await;
        assert_eq!(rig.fake.lock().deletes.len() == 1, answered, "{channel_id}");
    }
}

#[test]
fn a_text_channel_click_has_no_parent_even_with_a_category() {
    // Discord's partial channel holds the category as `parent_id` for a plain text channel.
    let raw = gateway(
        DELETE_CUSTOM_ID,
        OWN,
        Some(json!({"id": OWN.to_string(), "type": 0, "parent_id": OTHER.to_string()})),
    );
    let click = Click::from_interaction(&raw).expect("a component click");
    assert_eq!((click.channel, click.parent), (Some(Id::new(OWN)), None));
}

#[test]
fn a_gateway_click_carries_its_thread_parent_owner_and_card() {
    let raw = gateway(
        "saengharness:followup:0",
        THREAD,
        Some(json!({"id": THREAD.to_string(), "type": 11, "parent_id": OWN.to_string()})),
    );
    let click = Click::from_interaction(&raw).expect("a component click");
    assert_eq!(click.custom_id, "saengharness:followup:0");
    assert_eq!(click.user, Some(Id::new(OWNER)));
    assert_eq!(
        (click.channel, click.parent),
        (Some(Id::new(THREAD)), Some(Id::new(OWN)))
    );
    assert_eq!(
        click.interaction.message,
        Some(MessageRef {
            channel: Id::new(THREAD),
            message: Id::new(PLAIN),
        })
    );
    assert!(!click.interaction.acknowledged);
    assert!(click.v2);
    assert_eq!(
        Some(&click.components),
        raw.message.as_ref().map(|message| &message.components)
    );
    let ping: Gateway = serde_json::from_value(json!({
        "application_id": "1", "authorizing_integration_owners": {}, "id": "2",
        "token": "token", "type": 1,
    }))
    .expect("a ping");
    assert!(Click::from_interaction(&ping).is_none());
}

#[test]
fn a_modal_submit_is_a_click_whose_values_hold_the_typed_text() {
    let mut raw = serde_json::to_value(gateway("x", THREAD, None)).unwrap();
    raw["type"] = json!(5);
    raw["data"] = json!({
        "custom_id": "saengharness:claude_account:code:7",
        "components": [{"type": 18, "id": 1, "component": {
            "type": 4, "id": 2, "custom_id": "code", "value": " abc-123 ",
        }}],
    });
    let raw: Gateway = serde_json::from_value(raw).expect("a modal submit");
    let click = Click::from_interaction(&raw).expect("a modal submit click");
    assert_eq!(click.custom_id, "saengharness:claude_account:code:7");
    assert_eq!(click.values, [" abc-123 "]);
    assert_eq!(click.user, Some(Id::new(OWNER)));
    assert_eq!(click.channel, Some(Id::new(THREAD)));
}

/// M10.8: a profile modal holds up to five inputs; every value comes back in modal order, blanks
/// included (a blank effort unsets it).
#[test]
fn a_multi_input_modal_submit_keeps_every_value_in_order() {
    let mut raw = serde_json::to_value(gateway("x", THREAD, None)).unwrap();
    raw["type"] = json!(5);
    let input = |id: i32, value: &str| {
        json!({"type": 18, "id": id, "component": {
            "type": 4, "id": id + 10, "custom_id": format!("f{id}"), "value": value,
        }})
    };
    raw["data"] = json!({
        "custom_id": "saengharness:main_dashboard:pp:save:profile:a",
        "components": [input(0, "p"), input(1, "m-a"), input(2, ""), input(3, "4096")],
    });
    let raw: Gateway = serde_json::from_value(raw).expect("a modal submit");
    let click = Click::from_interaction(&raw).expect("a modal submit click");
    assert_eq!(click.values, ["p", "m-a", "", "4096"]);
}

#[tokio::test(start_paused = true)]
async fn x_deletes_the_message_and_drops_its_queued_edit() {
    let rig = rig(Some(OWN), Some(OWNER));
    rig.queue.queue_edit(msg(PLAIN), text("stale tick"));
    rig.router.click(click(DELETE_CUSTOM_ID, OWN, None)).await;
    assert!(rig.queue.drain(Some(Duration::from_millis(300))).await);
    sleep(Duration::from_millis(300)).await;
    let state = rig.fake.lock();
    assert_eq!(state.deletes, [PLAIN]);
    assert!(state.edits.is_empty(), "{:?}", state.contents());
    assert_eq!(state.defers, 0);
}

#[tokio::test(start_paused = true)]
async fn only_the_owner_can_delete_and_a_stranger_gets_a_silent_ack() {
    for (owner, user, allowed) in [
        (Some(OWNER), OWNER, true),
        (Some(OWNER), 8, false),
        (None, 8, true),
    ] {
        let rig = rig(Some(OWN), owner);
        let mut click = click(DELETE_CUSTOM_ID, OWN, None);
        click.user = Some(Id::new(user));
        rig.router.click(click).await;
        let state = rig.fake.lock();
        assert_eq!(state.deletes.len() == 1, allowed, "{owner:?} {user}");
        assert_eq!(state.defers == 1, !allowed, "{owner:?} {user}");
        assert!(state.sent.is_empty() && state.edits.is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn a_failed_delete_still_acks_the_click() {
    let rig = rig(Some(OWN), Some(OWNER));
    rig.fake.lock().delete_fail = Some(http(403));
    rig.router.click(click(DELETE_CUSTOM_ID, OWN, None)).await;
    assert_eq!(rig.fake.lock().defers, 1);
}

#[tokio::test(start_paused = true)]
async fn unknown_custom_ids_get_a_silent_ack_only() {
    for custom_id in ["other:gate:approve:3", "saengharness:nope:1", "other"] {
        let rig = rig(Some(OWN), Some(OWNER));
        rig.router.click(click(custom_id, OWN, None)).await;
        let state = rig.fake.lock();
        assert_eq!(state.defers, 1, "{custom_id}");
        assert!(
            state.sent.is_empty()
                && state.edits.is_empty()
                && state.original_edits.is_empty()
                && state.deletes.is_empty(),
            "{custom_id}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_card_click_disables_the_card_ticks_the_choice_and_starts_its_turn() {
    let mut rig = rig(Some(OWN), Some(OWNER));
    let card = post(&rig, OWN).await;
    rig.router
        .click(card.click("saengharness:followup:1"))
        .await;
    assert_eq!(
        rig.turns.try_recv().ok(),
        Some(Turn {
            channel: Id::new(OWN),
            text: "push".to_owned(),
            kind: bot::dispatch::TurnKind::Owner,
        })
    );
    let state = rig.fake.lock();
    assert_eq!(state.defers, 1);
    let [(id, edit)] = state.edits.as_slice() else {
        panic!("{} edits", state.edits.len());
    };
    assert_eq!(*id, card.target.message.get());
    assert_eq!(
        edit.components,
        Some(disable_buttons(
            &card.components,
            &["saengharness:followup:1".to_owned()]
        ))
    );
    assert!(edit.v2);
    assert_eq!(state.sent.len(), 1, "the tick is the only confirmation");
}

#[tokio::test(start_paused = true)]
async fn a_later_click_shows_the_first_choice_and_starts_nothing() {
    let mut rig = rig(Some(OWN), Some(OWNER));
    let card = post(&rig, OWN).await;
    rig.router
        .click(card.click("saengharness:followup:1"))
        .await;
    rig.router
        .click(card.click("saengharness:followup:0"))
        .await;
    assert!(rig.turns.try_recv().is_ok());
    assert!(rig.turns.try_recv().is_err(), "a second turn");
    let first = Some(disable_buttons(
        &card.components,
        &["saengharness:followup:1".to_owned()],
    ));
    let state = rig.fake.lock();
    assert_eq!(
        state
            .edits
            .iter()
            .map(|(_, edit)| edit.components.clone())
            .collect::<Vec<_>>(),
        [first.clone(), first]
    );
}

#[tokio::test(start_paused = true)]
async fn a_card_gone_from_the_table_is_acked_and_disabled() {
    let mut rig = rig(Some(OWN), Some(OWNER));
    let gone = Posted {
        target: msg(PLAIN),
        ..post(&rig, OWN).await
    };
    rig.router
        .click(gone.click("saengharness:followup:1"))
        .await;
    assert!(rig.turns.try_recv().is_err());
    let state = rig.fake.lock();
    assert_eq!(state.defers, 1);
    let landed: Vec<_> = state
        .edits
        .iter()
        .map(|(id, edit)| (*id, &edit.components))
        .collect();
    assert_eq!(
        landed,
        [(PLAIN, &Some(disable_buttons(&gone.components, &[])))]
    );
}

#[tokio::test(start_paused = true)]
async fn a_stranger_click_on_a_card_is_acked_and_claims_nothing() {
    let mut rig = rig(Some(OWN), Some(OWNER));
    let card = post(&rig, OWN).await;
    let mut stranger = card.click("saengharness:followup:1");
    stranger.user = Some(Id::new(8));
    rig.router.click(stranger).await;
    assert!(rig.turns.try_recv().is_err());
    assert_eq!(rig.fake.lock().defers, 1);
    assert!(rig.fake.lock().edits.is_empty());
    rig.router
        .click(card.click("saengharness:followup:0"))
        .await;
    assert_eq!(
        rig.turns.try_recv().ok().map(|turn| turn.text),
        Some("run suite".to_owned())
    );
}

#[tokio::test(start_paused = true)]
async fn a_card_table_failure_acks_the_click_and_leaves_the_card() {
    let mut rig = rig(Some(OWN), Some(OWNER));
    let card = post(&rig, OWN).await;
    rusqlite::Connection::open(rig.db())
        .expect("raw connection")
        .execute("DROP TABLE cards", [])
        .expect("drop cards");
    rig.router
        .click(card.click("saengharness:followup:1"))
        .await;
    assert!(rig.turns.try_recv().is_err());
    let state = rig.fake.lock();
    assert_eq!(state.defers, 1);
    assert!(state.edits.is_empty());
}

// ---- preference card (M6.5) ----

#[tokio::test]
async fn a_preference_card_click_reaches_the_store_and_repaints_the_card() {
    use bot::preference::{Preferences, Scope, Source, Status};
    let Rig {
        dir, fake, router, ..
    } = rig(Some(OWN), Some(OWNER));
    let prefs = Arc::new(Preferences::open(&dir.path().join("bot.db")).expect("open prefs"));
    let source = Some(Source {
        channel_id: THREAD,
        message_id: None,
    });
    let pref = prefs
        .add("reply in Thai", Scope::Global, source, None, 1)
        .expect("stored");
    let router = router.with_preferences(Some(prefs.clone()));

    let mut scope = click(
        &format!("saengharness:pref:scope:{}", pref.id),
        THREAD,
        Some(OWN),
    );
    scope.values = vec!["thread".to_owned()];
    router.click(scope).await;
    let scoped = prefs.get(&pref.id).unwrap().unwrap();
    assert_eq!(scoped.scope, Scope::Thread { channel_id: THREAD });

    router
        .click(click(
            &format!("saengharness:pref:discard:{}", pref.id),
            THREAD,
            Some(OWN),
        ))
        .await;
    assert_eq!(
        prefs.get(&pref.id).unwrap().unwrap().status,
        Status::Discarded
    );
    let state = fake.lock();
    let titles: Vec<_> = state
        .original_edits
        .iter()
        .chain(state.edits.iter().map(|(_, e)| e))
        .filter_map(|e| e.embeds.as_ref()?.first()?.title.clone())
        .collect();
    assert!(titles.iter().any(|t| t == "🗑 ทิ้งแล้ว"), "{titles:?}");
    let repaints: Vec<_> = state
        .original_edits
        .iter()
        .chain(state.edits.iter().map(|(_, e)| e))
        .filter_map(|e| e.components.as_ref())
        .collect();
    assert!(!repaints.is_empty());
    assert!(
        repaints
            .iter()
            .all(|c| !format!("{c:?}").contains(bot::out::DELETE_CUSTOM_ID)),
        "a repaint grew a ✖: {repaints:?}"
    );
}

// ---- goal card (M6.4) ----

#[tokio::test]
async fn a_goal_card_click_reaches_the_store_owner_only_and_repaints_the_card() {
    let jobs = Arc::new(GoalJobs::default());
    use bot::goal::{Goals, Status};
    let Rig {
        dir,
        fake,
        router,
        mut turns,
        ..
    } = rig(Some(OWN), Some(OWNER));
    let router = router.with_jobs(Some(jobs.clone() as Arc<dyn JobControl>));
    let goals = Arc::new(
        Goals::open(&dir.path().join("bot.db"), bot::goal::LOOP_CAP_DEFAULT).expect("open goals"),
    );
    let key = "github.com/acme/app";
    goals
        .propose(key, "Ship it", &["a".to_owned()], "", None)
        .expect("stored");
    let router = router.with_goals(Some(goals.clone()));
    let confirm = format!("saengharness:goal:confirm:{}", bot::goal_ui::repo_slug(key));

    let mut stranger = click(&confirm, THREAD, Some(OWN));
    stranger.user = Some(Id::new(8));
    router.click(stranger).await;
    assert_eq!(
        goals.get(key).unwrap().status,
        Status::Proposed,
        "only the owner"
    );
    assert!(
        jobs.started.lock().unwrap().is_empty(),
        "a stranger starts no turn"
    );

    router.click(click(&confirm, THREAD, Some(OWN))).await;
    assert_eq!(goals.get(key).unwrap().status, Status::Active);
    // Confirming starts the loop: the first turn goes to the thread on `!goal go`'s path
    // (ROADMAP §5.2: the job side's `start_watched`, a `Job::synthetic`), not the card-turn queue.
    let started = jobs.started.lock().unwrap().clone();
    assert_eq!(
        started,
        [bot::dispatch::Job::synthetic(
            Id::new(THREAD),
            bot::goal::GOAL_START_PROMPT,
            bot::dispatch::TurnKind::GoalLoop,
        )],
        "one turn, not two"
    );
    assert!(turns.try_recv().is_err(), "nothing on the card-turn queue");
    let state = fake.lock();
    let status: Vec<_> = state
        .original_edits
        .iter()
        .chain(state.edits.iter().map(|(_, e)| e))
        .filter_map(|e| Some(e.embeds.as_ref()?.first()?.fields.first()?.value.clone()))
        .collect();
    assert_eq!(status, vec!["🟢 active".to_owned()]);
}

/// The job side the goal confirm press starts its first turn on; records each job.
#[derive(Default)]
struct GoalJobs {
    started: std::sync::Mutex<Vec<bot::dispatch::Job>>,
}

impl JobControl for GoalJobs {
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
        String::new()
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
        job: bot::dispatch::Job,
    ) -> Option<(String, tokio::sync::oneshot::Receiver<(bool, String)>)> {
        self.started.lock().unwrap().push(job);
        let (_tx, rx) = tokio::sync::oneshot::channel();
        Some(("g1".to_owned(), rx))
    }
}

/// ROADMAP §2 P1: the confirm press with no job side handles the dropped first turn like
/// `!goal go` does (one path since §5.2): the loop goes back off and the thread is told.
#[tokio::test]
async fn a_goal_confirm_with_no_dispatcher_stops_the_loop_and_says_so() {
    use bot::goal::Goals;
    let Rig {
        dir,
        fake,
        router,
        turns,
        ..
    } = rig(Some(OWN), Some(OWNER));
    drop(turns);
    let goals = Arc::new(
        Goals::open(&dir.path().join("bot.db"), bot::goal::LOOP_CAP_DEFAULT).expect("open goals"),
    );
    let key = "github.com/acme/app";
    goals
        .propose(key, "Ship it", &["a".to_owned()], "", None)
        .expect("stored");
    let router = router.with_goals(Some(goals.clone()));
    let confirm = format!("saengharness:goal:confirm:{}", bot::goal_ui::repo_slug(key));
    router.click(click(&confirm, THREAD, Some(OWN))).await;
    assert!(!goals.get(key).unwrap().loop_on, "no first turn, no loop");
    let sent: Vec<String> = fake
        .lock()
        .sent
        .iter()
        .map(|(_, m)| m.content.clone())
        .collect();
    assert!(
        sent.iter().any(|t| t.contains("เริ่ม turn แรกของ goal ไม่ได้")),
        "{sent:?}"
    );
}

/// Owner 2026-11-01: after a pick the card marks every letter: ✅ on the picked ones, ❌ on the
/// rest; a later click redraws the same marks from the stored claim.
#[tokio::test(start_paused = true)]
async fn a_multi_pick_ticks_the_picked_letters_and_crosses_the_rest() {
    let rig = rig(Some(OWN), Some(OWNER));
    let card = post(&rig, OWN).await;
    let pick = Click {
        values: vec!["1".to_owned()],
        ..card.click("saengharness:followup:multi")
    };
    rig.router.click(pick).await;
    rig.router
        .click(card.click("saengharness:followup:0"))
        .await;
    let marked = vec!["saengharness:followup:1".to_owned()];
    let expected = Some(disable_buttons(&card.components, &marked));
    let state = rig.fake.lock();
    let edits: Vec<_> = state
        .edits
        .iter()
        .map(|(_, e)| e.components.clone())
        .collect();
    assert_eq!(edits, [expected.clone(), expected]);
}

/// Emoji of every `saengharness:ask:<n>` button, in order.
fn ask_marks(components: &[Component]) -> Vec<Option<String>> {
    use twilight_model::channel::message::EmojiReactionType;
    components
        .iter()
        .flat_map(|c| match c {
            Component::Container(container) => ask_marks(&container.components),
            Component::ActionRow(row) => ask_marks(&row.components),
            Component::Button(b)
                if b.custom_id
                    .as_deref()
                    .is_some_and(|id| id.starts_with("saengharness:ask:")) =>
            {
                vec![match &b.emoji {
                    Some(EmojiReactionType::Unicode { name }) => Some(name.clone()),
                    _ => None,
                }]
            }
            _ => Vec::new(),
        })
        .collect()
}

/// Owner 2026-11-21: the feedback card's one button starts the feedback turn in its thread
/// (`saengharness:feedback:ask` -> `llm_feedback::ASK_PROMPT`) and marks itself pressed.
#[tokio::test(start_paused = true)]
async fn a_feedback_click_starts_the_feedback_turn_and_marks_the_button() {
    let mut rig = rig(Some(OWN), Some(OWNER));
    let card = bot::llm_feedback::card();
    let components = card.components.clone();
    let posted = Posted {
        target: msg(PLAIN),
        components: components.clone(),
        v2: false,
    };
    rig.router
        .click(posted.click(bot::llm_feedback::CUSTOM_ID))
        .await;
    assert_eq!(
        rig.turns.try_recv().ok(),
        Some(Turn {
            channel: Id::new(OWN),
            text: bot::llm_feedback::ASK_PROMPT.to_owned(),
            kind: bot::dispatch::TurnKind::FeedbackAsk,
        })
    );
    let state = rig.fake.lock();
    assert_eq!(state.defers, 1);
    assert_eq!(
        state.edits.first().map(|(_, edit)| edit.components.clone()),
        Some(Some(disable_buttons(&components, &[])))
    );
    assert!(
        state.sent.is_empty(),
        "nothing is posted: the card answers itself"
    );
}

/// Only the card's own id starts a turn; a click with no channel or a dropped dispatcher is
/// acked and logged, never a panic.
#[tokio::test(start_paused = true)]
async fn a_foreign_feedback_id_or_a_lost_dispatcher_starts_nothing() {
    // No main channel: every click is this bot's, so the channel guard is what refuses.
    let mut rig = rig(None, None);
    rig.router
        .click(click("saengharness:feedback:other", OWN, None))
        .await;
    assert!(rig.turns.try_recv().is_err(), "a foreign action");
    let mut no_channel = click(bot::llm_feedback::CUSTOM_ID, OWN, None);
    no_channel.channel = None;
    rig.router.click(no_channel).await;
    assert!(rig.turns.try_recv().is_err(), "a click with no channel");
    {
        let state = rig.fake.lock();
        assert_eq!(state.defers, 2, "both are acked");
        assert!(state.edits.is_empty(), "nothing to mark");
    }
    let Rig {
        router,
        turns,
        fake,
        ..
    } = rig;
    drop(turns);
    router
        .click(click(bot::llm_feedback::CUSTOM_ID, OWN, None))
        .await;
    // ROADMAP §4 P3: the turn could not start, so the button stays pressable (acked, not marked).
    let state = fake.lock();
    assert_eq!(state.defers, 3, "the lost-dispatcher click is acked");
    assert!(
        state.edits.is_empty(),
        "the button is not disabled: {:?}",
        state.edits
    );
}

/// The disabled flag of every button in the last edit, by custom id.
fn pressed(rig: &Rig) -> Vec<(String, bool)> {
    let state = rig.fake.lock();
    let Some((_, edit)) = state.edits.last() else {
        return Vec::new();
    };
    edit.components
        .iter()
        .flatten()
        .filter_map(|c| match c {
            Component::ActionRow(row) => Some(&row.components),
            _ => None,
        })
        .flatten()
        .filter_map(|c| match c {
            Component::Button(b) => Some((b.custom_id.clone().unwrap_or_default(), b.disabled)),
            _ => None,
        })
        .collect()
}

/// The turn-end card with both step-3 buttons (design prompt-injections step 3 B).
fn turn_end_components() -> Vec<Component> {
    vec![Component::ActionRow(
        twilight_model::channel::message::component::ActionRow {
            id: None,
            components: vec![
                bot::marker_feedback::button(),
                bot::memory_tool::review_button(true),
            ],
        },
    )]
}

/// Design prompt-injections step 3 (B): "fix markers" starts a Bot turn whose text is the
/// marker-feedback block stored for the clicked notice, and marks only itself pressed; an
/// expired notice starts nothing.
#[tokio::test(start_paused = true)]
async fn marker_feedback_fix_click_sends_the_stored_block_and_disables_itself() {
    let mut rig = rig(Some(OWN), Some(OWNER));
    let block = bot::marker_feedback::block(&[(
        "SAENGHARNESS_GATE {bad".to_owned(),
        "SAENGHARNESS_GATE {\"question\": \"q\"}".to_owned(),
    )])
    .unwrap();
    bot::marker_feedback::store(&rig.cards, Id::new(OWN), Id::new(PLAIN), &block).unwrap();
    let posted = Posted {
        target: msg(PLAIN),
        components: turn_end_components(),
        v2: false,
    };
    rig.router
        .click(posted.click(bot::marker_feedback::CUSTOM_ID))
        .await;
    assert_eq!(
        rig.turns.try_recv().ok(),
        Some(Turn {
            channel: Id::new(OWN),
            text: block,
            kind: bot::dispatch::TurnKind::Bot,
        })
    );
    assert_eq!(
        pressed(&rig),
        [
            (bot::marker_feedback::CUSTOM_ID.to_owned(), true),
            (bot::memory_tool::REVIEW_TOOL_ID.to_owned(), false)
        ]
    );
    // No stored note for this message: acked, nothing started.
    let other = Posted {
        target: msg(PLAIN + 1),
        components: turn_end_components(),
        v2: false,
    };
    rig.router
        .click(other.click(bot::marker_feedback::CUSTOM_ID))
        .await;
    assert!(rig.turns.try_recv().is_err());
}

/// Design prompt-injections step 3 (B): "review memory" starts a Bot turn with the review
/// text (`NUDGE_BODY` on a harness thread, the marker nudge on a CLI thread); a lost dispatcher
/// leaves the button pressable.
#[tokio::test(start_paused = true)]
async fn memory_review_click_sends_the_nudge_body_and_disables_itself() {
    let mut rig = rig(Some(OWN), Some(OWNER));
    let posted = Posted {
        target: msg(PLAIN),
        components: turn_end_components(),
        v2: false,
    };
    rig.router
        .click(posted.click(bot::memory_tool::REVIEW_TOOL_ID))
        .await;
    assert_eq!(
        rig.turns.try_recv().ok(),
        Some(Turn {
            channel: Id::new(OWN),
            text: bot::memory_tool::NUDGE_BODY.to_owned(),
            kind: bot::dispatch::TurnKind::Bot,
        })
    );
    assert_eq!(
        pressed(&rig),
        [
            (bot::marker_feedback::CUSTOM_ID.to_owned(), false),
            (bot::memory_tool::REVIEW_TOOL_ID.to_owned(), true)
        ]
    );
    rig.router
        .click(posted.click(bot::memory_tool::REVIEW_MARKER_ID))
        .await;
    assert_eq!(
        rig.turns.try_recv().ok().map(|t| t.text),
        Some(memory::curated::NUDGE.to_owned())
    );
    let edits = rig.fake.lock().edits.len();
    let Rig {
        router,
        turns,
        fake,
        ..
    } = rig;
    drop(turns);
    router
        .click(posted.click(bot::memory_tool::REVIEW_TOOL_ID))
        .await;
    assert_eq!(fake.lock().edits.len(), edits, "not disabled when dropped");
}

/// Owner 2026-11-01: the ask_user card marks like the follow-up card: ✅ on the answer, ❌ on
/// the other options, the answer goes out as the turn.
#[tokio::test(start_paused = true)]
async fn an_ask_card_answer_ticks_the_pick_and_crosses_the_other_options() {
    let mut rig = rig(Some(OWN), Some(OWNER));
    let ask = bot::cards::ask_card(&[json!({"questions": [
        {"question": "DB?", "options": ["sqlite", "pg", "mysql"]}
    ]})]);
    let message = rig
        .cards
        .send(rig.queue.out(), Id::new(OWN), &ask)
        .await
        .expect("send ask card");
    let sent = rig.fake.lock().sent.last().expect("card sent").1.clone();
    let card = Posted {
        target: MessageRef {
            channel: Id::new(OWN),
            message,
        },
        components: sent.components,
        v2: sent.v2,
    };
    rig.router.click(card.click("saengharness:ask:1")).await;
    assert_eq!(
        rig.turns.try_recv().ok().map(|turn| turn.text),
        Some("pg".to_owned())
    );
    let state = rig.fake.lock();
    let [(_, edit)] = state.edits.as_slice() else {
        panic!("{} edits", state.edits.len());
    };
    let marks = ask_marks(edit.components.as_deref().unwrap_or_default());
    let want = |s: &str| Some(s.to_owned());
    assert_eq!(marks, [want("❌"), want("✅"), want("❌")]);
}
