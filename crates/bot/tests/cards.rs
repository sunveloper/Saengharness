//! The `cards` table behind ActionCards: the first click wins and survives a restart, a V2
//! card Discord refuses goes out as a classic embed, old rows expire.

use crate::fake;

use std::path::Path;

use bot::cards::{
    ASK_ACCENT, Answer, Card, Cards, Chip, ask_card, ask_footer, followups_card, multi_prompt,
};
use fake::*;
use rusqlite::Connection;
use serde_json::json;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;

const DAY_S: f64 = 86_400.0;

fn open(path: &Path) -> Cards {
    Cards::new(common::store::open(path, &[bot::MIGRATIONS]).expect("open bot.db"))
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

fn rows(path: &Path) -> i64 {
    Connection::open(path)
        .expect("raw connection")
        .query_row("SELECT COUNT(*) FROM cards", [], |row| row.get(0))
        .expect("count")
}

fn custom_ids(components: &[Component]) -> Vec<String> {
    components
        .iter()
        .flat_map(|component| match component {
            Component::ActionRow(row) => custom_ids(&row.components),
            Component::Button(button) => button.custom_id.clone().into_iter().collect(),
            _ => Vec::new(),
        })
        .collect()
}

#[tokio::test]
async fn the_first_click_wins_and_survives_a_restart() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("bot.db");
    let fake = Fake::new();
    let cards = open(&path);
    let id = cards
        .send(&out(&fake), channel(), &chips())
        .await
        .expect("send");
    assert!(cards.contains(id).expect("contains"));
    assert_eq!(
        cards.answer(id, "saengharness:followup:1").expect("click"),
        Answer::Turn("push".to_owned())
    );
    assert_eq!(
        cards
            .answer(id, "saengharness:followup:0")
            .expect("second click"),
        Answer::Already("saengharness:followup:1".to_owned())
    );
    drop(cards);
    let reopened = open(&path);
    assert!(reopened.contains(id).expect("contains after restart"));
    assert_eq!(
        reopened
            .answer(id, "saengharness:followup:0")
            .expect("click after restart"),
        Answer::Already("saengharness:followup:1".to_owned())
    );
}

#[tokio::test]
async fn a_multi_pick_sends_every_picked_step_in_card_order_as_one_turn() {
    let dir = tempfile::tempdir().expect("temp dir");
    let cards = open(&dir.path().join("bot.db"));
    let fake = Fake::new();
    let three = followups_card(&[
        Chip {
            label: "A".to_owned(),
            prompt: "step a".to_owned(),
        },
        Chip {
            label: "B".to_owned(),
            prompt: "step b".to_owned(),
        },
        Chip {
            label: "C".to_owned(),
            prompt: "step c".to_owned(),
        },
    ]);
    let id = cards
        .send(&out(&fake), channel(), &three)
        .await
        .expect("send");
    let multi = "saengharness:followup:multi";
    let picks = ["2".to_owned(), "0".to_owned(), "2".to_owned()];
    let Answer::Turn(text) = cards.answer_values(id, multi, &picks).expect("pick") else {
        panic!("no turn");
    };
    assert_eq!(
        text,
        multi_prompt(&["step a".into(), "step c".into()], true)
    );
    assert!(
        text.contains("commit as the repo rules require"),
        "the owner's own pick keeps the commit rule: {text}"
    );
    assert!(
        text.starts_with("Do all 2 of these tasks in this turn:\n1. step a\n2. step c\n"),
        "{text}"
    );
    assert!(text.contains("do the easiest first"), "{text}");
    assert!(text.contains("end to end"), "{text}");
    // The pick claims the card like a button; the claim keeps the picked positions (sorted,
    // deduped) for the ✅ / ❌ marks.
    assert_eq!(
        cards.answer(id, "saengharness:followup:1").expect("later"),
        Answer::Already(format!("{multi}=0,2"))
    );

    let other = cards
        .send(&out(&fake), channel(), &three)
        .await
        .expect("send");
    for bad in [vec![], vec!["9".to_owned()], vec!["x".to_owned()]] {
        assert_eq!(
            cards.answer_values(other, multi, &bad).expect("bad"),
            Answer::Missing,
            "{bad:?}"
        );
    }
    assert_eq!(
        cards
            .answer_values(other, multi, &["1".to_owned()])
            .expect("one pick"),
        Answer::Turn("step b".to_owned()),
        "one pick sends its prompt as is"
    );
}

#[tokio::test]
async fn an_unknown_card_or_button_is_missing_and_claims_nothing() {
    let dir = tempfile::tempdir().expect("temp dir");
    let cards = open(&dir.path().join("bot.db"));
    let fake = Fake::new();
    let id = cards
        .send(&out(&fake), channel(), &chips())
        .await
        .expect("send");
    let stranger = Id::new(999);
    assert!(!cards.contains(stranger).expect("contains"));
    assert_eq!(
        cards
            .answer(stranger, "saengharness:followup:0")
            .expect("stranger"),
        Answer::Missing
    );
    for custom_id in [
        "saengharness:followup:2",
        "saengharness:ask:0",
        "saengharness:followup:x",
        "other:followup:0",
        "saengharness:delete",
    ] {
        assert_eq!(
            cards.answer(id, custom_id).expect("answer"),
            Answer::Missing,
            "{custom_id}"
        );
    }
    assert_eq!(
        cards
            .answer(id, "saengharness:followup:0")
            .expect("real click"),
        Answer::Turn("run suite".to_owned())
    );
}

#[tokio::test]
async fn a_v2_card_refused_with_400_goes_out_as_a_classic_embed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let cards = open(&dir.path().join("bot.db"));
    let fake = Fake::new();
    fake.lock().send_fail_v2 = Some(http(400));
    let card =
        ask_card(&[json!({"questions": [{"question": "Which?", "options": ["sqlite", "pg"]}]})]);
    let id = cards
        .send(&out(&fake), channel(), &card)
        .await
        .expect("send");
    {
        let state = fake.lock();
        let [(_, message)] = state.sent.as_slice() else {
            panic!("{} messages sent", state.sent.len());
        };
        assert!(!message.v2);
        assert_eq!(message.embeds.len(), 1);
        assert_eq!(message.embeds[0].color, Some(ASK_ACCENT));
        assert_eq!(
            message.embeds[0].description,
            Some(format!("{}\n{}", card.text, ask_footer()))
        );
        assert_eq!(
            custom_ids(&message.components),
            ["saengharness:ask:0", "saengharness:ask:1"]
        );
    }
    assert_eq!(
        cards.answer(id, "saengharness:ask:1").expect("click"),
        Answer::Turn("pg".to_owned())
    );
}

#[tokio::test]
async fn the_lead_of_a_long_card_goes_out_first_as_plain_messages() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("bot.db");
    let cards = open(&path);
    let fake = Fake::new();
    let card = Card {
        lead: vec!["head one".to_owned(), "head two".to_owned()],
        ..chips()
    };
    let id = cards
        .send(&out(&fake), channel(), &card)
        .await
        .expect("send");
    let sent = fake.lock().sent.clone();
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert_eq!(sent[0].1.content, "head one");
    assert_eq!(sent[1].1.content, "head two");
    assert!(
        sent[..2]
            .iter()
            .all(|(_, m)| !m.v2 && m.components.is_empty())
    );
    assert!(sent[2].1.v2, "the card goes last");
    // Only the card is recorded: its buttons answer.
    assert!(cards.contains(id).expect("contains"));
    assert_eq!(rows(&path), 1);
}

#[tokio::test]
async fn any_other_send_failure_posts_and_stores_nothing() {
    for error in [http(403), transport("connection reset")] {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("bot.db");
        let cards = open(&path);
        let fake = Fake::new();
        fake.lock().send_fail_v2 = Some(error.clone());
        let result = cards.send(&out(&fake), channel(), &chips()).await;
        assert_eq!(result.err(), Some(error));
        assert!(fake.lock().sent.is_empty());
        assert_eq!(rows(&path), 0);
    }
}

#[tokio::test]
async fn expired_rows_go_at_the_next_send_but_open_ended_rows_stay() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("bot.db");
    let cards = open(&path);
    let fake = Fake::new();
    let old = cards
        .send(&out(&fake), channel(), &chips())
        .await
        .expect("first");
    let raw = Connection::open(&path).expect("raw connection");
    let (created, expires): (f64, f64) = raw
        .query_row("SELECT created_at, expires_at FROM cards", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .expect("times");
    assert!(
        (expires - created - 14.0 * DAY_S).abs() < 1e-3,
        "{created} {expires}"
    );
    raw.execute("UPDATE cards SET expires_at = 1", [])
        .expect("age the row");
    raw.execute(
        "INSERT INTO cards (kind, channel_id, message_id, state, created_at)
         VALUES ('gate', 7, 5, '{}', 1)",
        [],
    )
    .expect("open-ended row");
    let new = cards
        .send(&out(&fake), channel(), &chips())
        .await
        .expect("second");
    assert!(!cards.contains(old).expect("old"));
    assert!(cards.contains(Id::new(5)).expect("open-ended"));
    assert!(cards.contains(new).expect("new"));
}

/// S5.24 regression (2026-11-01): the multi-select's option labels (up to 100 chars each) count
/// against Discord's ~10,000-byte component budget too; 12 long Thai chips posted 13044 bytes
/// (413 / 40005). The card text shrinks by what the labels cost.
#[test]
fn a_long_thai_followup_card_fits_discords_component_budget_with_the_select() {
    let chips: Vec<Chip> = (0..12)
        .map(|i| Chip {
            label: format!("c{i}"),
            prompt: format!("{i}:{}", "ก".repeat(400)),
        })
        .collect();
    let card = followups_card(&chips);
    let bytes = serde_json::to_vec(&card.v2()).unwrap().len();
    assert!(bytes <= 9_900, "v2 components {bytes} bytes");
    assert!(!card.lead.is_empty(), "the head goes out as plain messages");
}
