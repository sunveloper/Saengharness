//! Progress cards against final answers and button clicks: no stale edit lands after the
//! last write.

use crate::fake;

use std::sync::Arc;
use std::time::Duration;

use bot::cards::{Cards, ask_card, disable_buttons};
use bot::out::edit_queue::EditQueue;
use bot::out::{DELETE_CUSTOM_ID, Edit, send_job_result};
use bot::router::{Click, Router};
use fake::*;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::time::sleep;

/// Lets any worker still holding a payload land it.
async fn settle(queue: &EditQueue) {
    assert!(queue.drain(Some(Duration::from_millis(300))).await);
    sleep(Duration::from_millis(300)).await;
}

#[tokio::test(start_paused = true)]
async fn final_answer_closes_the_card_before_a_queued_progress_edit_lands() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    let card = msg(901);
    queue.queue_edit(
        card,
        Edit {
            embeds: Some(vec![embed("working...")]),
            ..Edit::default()
        },
    );
    let delivery = send_job_result(&queue, channel(), "final answer", Some(card), None, None).await;
    settle(&queue).await;
    let state = fake.lock();
    assert!(delivery.error.is_none());
    assert_eq!(state.sent_contents(), ["final answer"]);
    assert_eq!(state.deletes, [901]);
    assert!(state.edits.is_empty());
}

#[tokio::test(start_paused = true)]
async fn click_defers_once_and_lands_over_a_queued_edit() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    let card = msg(905);
    queue.queue_edit(card, text("stale page"));
    let mut click = interaction(Some(card));
    queue.respond_edit(&mut click, text("clicked page")).await;
    settle(&queue).await;
    assert!(click.acknowledged);
    assert_eq!(fake.lock().defers, 1);
    assert_eq!(fake.lock().contents(), ["clicked page"]);
    queue.respond_edit(&mut click, text("clicked again")).await;
    assert_eq!(fake.lock().defers, 1);
    assert_eq!(fake.lock().contents(), ["clicked page", "clicked again"]);
}

#[tokio::test(start_paused = true)]
async fn click_without_a_message_edits_the_original_response() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    let mut click = interaction(None);
    queue.respond_edit(&mut click, text("page 2")).await;
    let state = fake.lock();
    assert_eq!(state.original_edits, [text("page 2")]);
    assert!(state.edits.is_empty());
}

#[tokio::test(start_paused = true)]
async fn answer_is_sent_before_the_card_is_deleted() {
    let fake = Fake::new();
    let queue = new_queue(&fake);
    send_job_result(&queue, channel(), "answer", Some(msg(906)), None, None).await;
    assert_eq!(fake.lock().order, ["send", "delete"]);
}

#[tokio::test(start_paused = true)]
async fn failed_send_still_deletes_the_card_and_keeps_the_answer() {
    let fake = Fake::new();
    fake.lock().send_fail_after = Some((0, transport("connection reset by peer")));
    let queue = new_queue(&fake);
    let delivery = send_job_result(&queue, channel(), "answer", Some(msg(907)), None, None).await;
    assert!(delivery.error.is_some());
    assert_eq!(delivery.sent, 0);
    assert_eq!(delivery.unsent(), ["answer"]);
    assert_eq!(fake.lock().deletes, [907]);
}

#[tokio::test(start_paused = true)]
async fn ask_card_click_disable_lands_after_a_queued_tick() {
    let dir = tempfile::tempdir().expect("temp dir");
    let cards = Arc::new(Cards::new(
        common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).expect("open bot.db"),
    ));
    let fake = Fake::new();
    let queue = new_queue(&fake);
    let card = ask_card(&[json!({"questions": [{"question": "q", "options": ["a", "b"]}]})]);
    let id = cards
        .send(queue.out(), channel(), &card)
        .await
        .expect("send card");
    let components = fake.lock().sent[0].1.components.clone();
    let (turns, _dispatcher) = mpsc::unbounded_channel();
    let router = Router::new(queue.clone(), cards, Some(channel()), None, turns);
    queue.queue_edit(msg(id.get()), text("stale tick"));
    router
        .click(Click {
            custom_id: "saengharness:ask:0".to_owned(),
            user: None,
            channel: Some(channel()),
            parent: None,
            interaction: interaction(Some(msg(id.get()))),
            components: components.clone(),
            v2: true,
            values: Vec::new(),
        })
        .await;
    settle(&queue).await;
    let state = fake.lock();
    assert_eq!(
        state.edits.last().map(|(_, edit)| edit.components.clone()),
        Some(Some(disable_buttons(
            &components,
            &["saengharness:ask:0".to_owned()]
        ))),
        "{:?}",
        state.contents()
    );
}

#[tokio::test(start_paused = true)]
async fn closable_close_drops_pending_edit() {
    let dir = tempfile::tempdir().expect("temp dir");
    let cards = Arc::new(Cards::new(
        common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).expect("open bot.db"),
    ));
    let fake = Fake::new();
    let queue = new_queue(&fake);
    let (turns, _dispatcher) = mpsc::unbounded_channel();
    let router = Router::new(queue.clone(), cards, Some(channel()), None, turns);
    queue.queue_edit(msg(904), text("stale tick"));
    router
        .click(Click {
            custom_id: DELETE_CUSTOM_ID.to_owned(),
            user: None,
            channel: Some(channel()),
            parent: None,
            interaction: interaction(Some(msg(904))),
            components: Vec::new(),
            v2: false,
            values: Vec::new(),
        })
        .await;
    settle(&queue).await;
    let state = fake.lock();
    assert_eq!(state.deletes, [904]);
    assert!(state.edits.is_empty(), "{:?}", state.contents());
}
