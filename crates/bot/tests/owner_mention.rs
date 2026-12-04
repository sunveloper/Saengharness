//! `<@owner>` on the messages that need the owner (DISCORD_OWNER_ID, no new key): one per
//! event, never on progress or cards; empty owner id = no mention. A finished job's one ping is
//! the lone `Out::ping` message after every card (owner 2026-11-03).

use crate::fake;

use bot::cards::{Cards, Chip, ask_card, followups_card};
use bot::out::edit_queue::EditQueue;
use bot::out::outbox::Outbox;
use bot::out::{Message, Out, send_job_result};
use fake::*;
use serde_json::json;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;

const OWNER: u64 = 4242;
const MENTION: &str = "<@4242>";

fn owner_out(fake: &std::sync::Arc<Fake>, owner: Option<u64>) -> Out {
    out(fake).with_owner(owner.map(Id::new))
}

fn text_of(message: &Message) -> String {
    let mut text = message.content.clone();
    for component in &message.components {
        if let Component::TextDisplay(display) = component {
            text.push_str(&display.content);
        }
    }
    text
}

fn mentions(fake: &std::sync::Arc<Fake>) -> Vec<bool> {
    let state = fake.lock();
    state
        .sent
        .iter()
        .map(|(_, m)| text_of(m).contains(MENTION))
        .collect()
}

#[tokio::test]
async fn a_long_answer_pings_the_owner_on_chunk_zero_only() {
    let fake = Fake::new();
    let out = owner_out(&fake, Some(OWNER));
    let queue = EditQueue::new(out, timing());
    let text = "word ".repeat(1000);
    let delivery = send_job_result(&queue, channel(), &text, None, None, None).await;
    assert!(delivery.error.is_none());
    let flags = mentions(&fake);
    assert!(flags.len() >= 3, "{flags:?}");
    assert!(flags[0]);
    assert!(flags[1..].iter().all(|f| !f), "{flags:?}");
}

#[tokio::test]
async fn an_empty_owner_id_pings_nobody() {
    let fake = Fake::new();
    let queue = EditQueue::new(owner_out(&fake, None), timing());
    send_job_result(&queue, channel(), "answer", None, None, None).await;
    assert_eq!(mentions(&fake), vec![false]);
}

/// Owner 2026-11-03: a job with a summary card pings nobody on delivery; `Out::ping` then
/// sends one lone `<@owner>` message (none without an owner id).
#[tokio::test]
async fn a_summarised_answer_pings_nobody_and_the_lone_ping_carries_the_mention() {
    let fake = Fake::new();
    let out = owner_out(&fake, Some(OWNER));
    let queue = EditQueue::new(out.clone(), timing());
    let card = bot::jobs::summary::summary_embed(&bot::jobs::summary::Summary {
        job_id: "j1".into(),
        backend: "claude".into(),
        ..Default::default()
    });
    send_job_result(&queue, channel(), "answer", None, None, Some(card)).await;
    assert_eq!(mentions(&fake), vec![false, false]);
    out.ping(channel()).await.expect("ping").expect("owner set");
    assert_eq!(mentions(&fake), vec![false, false, true]);
    assert_eq!(fake.lock().sent[2].1.content, MENTION);
    let fake = Fake::new();
    let none = owner_out(&fake, None);
    assert_eq!(none.ping(channel()).await.expect("no-op"), None);
    assert!(fake.lock().sent.is_empty());
}

#[tokio::test]
async fn the_ask_card_and_the_followup_card_never_ping() {
    let dir = tempfile::tempdir().expect("temp dir");
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).expect("open");
    let cards = Cards::new(conn);
    let fake = Fake::new();
    let out = owner_out(&fake, Some(OWNER));
    let ask = ask_card(&[json!({"questions": [{"question": "Which?", "options": ["a"]}]})]);
    cards.send(&out, channel(), &ask).await.expect("ask");
    assert_eq!(mentions(&fake), vec![false]);
    let chips = followups_card(&[Chip {
        label: "Push".to_owned(),
        prompt: "push".to_owned(),
    }]);
    cards.send(&out, channel(), &chips).await.expect("followup");
    assert_eq!(mentions(&fake), vec![false, false]);
}

#[tokio::test]
async fn a_long_ask_card_pings_on_none_of_its_messages() {
    let dir = tempfile::tempdir().expect("temp dir");
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).expect("open");
    let cards = Cards::new(conn);
    let fake = Fake::new();
    let out = owner_out(&fake, Some(OWNER));
    let mut ask = ask_card(&[json!({"questions": [{"question": "Which?", "options": ["a"]}]})]);
    ask.lead = vec!["head one".to_owned(), "head two".to_owned()];
    cards.send(&out, channel(), &ask).await.expect("ask");
    assert_eq!(mentions(&fake), vec![false, false, false]);
}

#[tokio::test]
async fn a_late_redelivered_answer_pings_the_owner_on_its_first_chunk() {
    let fake = Fake::new();
    let out = owner_out(&fake, Some(OWNER));
    let dir = tempfile::tempdir().expect("temp dir");
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).expect("open");
    let outbox = Outbox::new(conn);
    outbox
        .enqueue("j1", channel(), &["one".to_owned(), "two".to_owned()])
        .expect("enqueue");
    assert_eq!(outbox.drain(&out).await, 1);
    assert_eq!(mentions(&fake), vec![true, false]);
}

/// Owner 2026-11-02 (gate B): the turn's answer chunk 0 is the one ping; the gate card that
/// follows it (lead parts, card, classic fallback) and its plain-notice fallback ping nobody.
#[tokio::test]
async fn the_gate_card_never_pings() {
    let dir = tempfile::tempdir().expect("temp dir");
    let conn = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).expect("open");
    let store = bot::gate::GateStore::new(conn);
    let short = store
        .open(
            "k",
            70,
            "Which?",
            &["A".to_owned(), "B".to_owned()],
            "r",
            "",
        )
        .expect("gate");
    let fake = Fake::new();
    let out = owner_out(&fake, Some(OWNER));
    bot::gate_card::post_or_notice(&out, &store, channel(), &short).await;
    let long: Vec<String> = (0..20)
        .map(|i| format!("{i:02}{}", "o".repeat(298)))
        .collect();
    let long = store.open("k", 71, "Which?", &long, "r", "").expect("gate");
    bot::gate_card::post_or_notice(&out, &store, channel(), &long).await;
    let flags = mentions(&fake);
    assert!(flags.len() >= 3, "{flags:?}");
    assert!(flags.iter().all(|f| !f), "{flags:?}");
}
