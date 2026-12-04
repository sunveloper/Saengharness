//! Live smoke S11.97 (docs/smoke-checks.md, docs/router.md): owner 2026-11-01: after a pick the
//! follow-up card marks every letter, ✅ on the picked ones and ❌ on the rest. A 3-chip card is
//! posted through `Cards::send` to the real Discord test channel, the multi-select pick of B is
//! claimed (`Cards::answer_values`), the claim's marked components (`chosen_buttons` +
//! `disable_buttons`, what `Router::answer` builds) are edited onto the card through the real
//! `Out`, read back (A ❌, B ✅, C ❌, all disabled) and deleted.
//!
//! Second test (S11.98): the ask_user card (`ask_card`, 3 options) answered with B the same way:
//! A ❌, B ✅, C ❌, answer `pg` claimed.
//!
//! Unverified: a real client click (the router's own path is unit-tested in
//! `crates/bot/tests/router.rs`). Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_card_marks:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use bot::cards::{Answer, Cards, Chip, ask_card, chosen_buttons, disable_buttons, followups_card};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{DeleteButton, Edit, MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::channel::message::{Component, EmojiReactionType};
use twilight_model::id::Id;

/// `(label, emoji, disabled)` of every lettered button, depth first.
fn marks(components: &[Component]) -> Vec<(String, String, bool)> {
    components
        .iter()
        .flat_map(|c| match c {
            Component::Container(container) => marks(&container.components),
            Component::ActionRow(row) => marks(&row.components),
            Component::Button(b)
                if b.custom_id
                    .as_deref()
                    .is_some_and(|id| id.contains(":followup:") || id.contains(":ask:")) =>
            {
                let emoji = match &b.emoji {
                    Some(EmojiReactionType::Unicode { name }) => name.clone(),
                    _ => String::new(),
                };
                vec![(b.label.clone().unwrap_or_default(), emoji, b.disabled)]
            }
            _ => Vec::new(),
        })
        .collect()
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn a_picked_card_shows_a_tick_on_the_pick_and_a_cross_on_the_rest() {
    let started = Instant::now();
    let dev = config::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml: the owner copies it");
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let chips: Vec<Chip> = ["run suite", "push", "deploy"]
        .iter()
        .enumerate()
        .map(|(i, p)| Chip {
            label: format!("S11.97 {i}"),
            prompt: (*p).to_owned(),
        })
        .collect();
    let card = followups_card(&chips);
    let tmp = tempfile::tempdir().unwrap();
    let shown = tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let cards = Cards::new(
            common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
        );
        let message = cards.send(&out, channel, &card).await.expect("post card");
        let target = MessageRef { channel, message };
        let posted = client
            .message(channel, message)
            .await
            .expect("fetch card")
            .model()
            .await
            .expect("decode card");
        let multi = "saengharness:followup:multi";
        let picked = ["1".to_owned()];
        assert!(matches!(
            cards.answer_values(message, multi, &picked).expect("pick"),
            Answer::Turn(_)
        ));
        let Answer::Already(claim) = cards
            .answer(message, "saengharness:followup:0")
            .expect("claim")
        else {
            panic!("the pick did not claim the card");
        };
        let edit = Edit {
            components: Some(disable_buttons(&posted.components, &chosen_buttons(&claim))),
            v2: true,
            delete_button: DeleteButton::Never,
            ..Edit::default()
        };
        out.edit(target, &edit).await.expect("edit marks");
        let after = client
            .message(channel, message)
            .await
            .expect("fetch marked")
            .model()
            .await
            .expect("decode marked");
        out.delete(target).await.expect("delete card");
        marks(&after.components)
    });
    println!("marks after the pick: {shown:?}");
    assert_eq!(
        shown,
        [
            ("A".to_owned(), "❌".to_owned(), true),
            ("B".to_owned(), "✅".to_owned(), true),
            ("C".to_owned(), "❌".to_owned(), true),
        ]
    );
    println!("S11.97 ok in {:.1} s", started.elapsed().as_secs_f64());
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn an_answered_ask_card_shows_a_tick_on_the_answer_and_a_cross_on_the_rest() {
    let started = Instant::now();
    let dev = config::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml: the owner copies it");
    let token = dev.str(TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let card = ask_card(&[serde_json::json!({"questions": [
        {"question": "S11.98 DB?", "options": ["sqlite", "pg", "mysql"]}
    ]})]);
    let tmp = tempfile::tempdir().unwrap();
    let shown = tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let cards = Cards::new(
            common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
        );
        let message = cards.send(&out, channel, &card).await.expect("post card");
        let target = MessageRef { channel, message };
        let posted = client
            .message(channel, message)
            .await
            .expect("fetch card")
            .model()
            .await
            .expect("decode card");
        let picked = "saengharness:ask:1";
        assert_eq!(
            cards.answer(message, picked).expect("answer"),
            Answer::Turn("pg".to_owned())
        );
        let Answer::Already(claim) = cards.answer(message, "saengharness:ask:0").expect("claim")
        else {
            panic!("the answer did not claim the card");
        };
        let edit = Edit {
            components: Some(disable_buttons(&posted.components, &chosen_buttons(&claim))),
            v2: true,
            delete_button: DeleteButton::Never,
            ..Edit::default()
        };
        out.edit(target, &edit).await.expect("edit marks");
        let after = client
            .message(channel, message)
            .await
            .expect("fetch marked")
            .model()
            .await
            .expect("decode marked");
        out.delete(target).await.expect("delete card");
        marks(&after.components)
    });
    println!("ask marks after the answer: {shown:?}");
    assert_eq!(
        shown,
        [
            ("A".to_owned(), "❌".to_owned(), true),
            ("B".to_owned(), "✅".to_owned(), true),
            ("C".to_owned(), "❌".to_owned(), true),
        ]
    );
    println!("S11.98 ok in {:.1} s", started.elapsed().as_secs_f64());
}
