//! Live smoke (held message cards, [held-message](../docs/held-message.md), S11.290): one held
//! card per state is posted into the Discord test channel through the real REST client, read
//! back, and its 3 buttons checked against the design's state table: label, enabled/disabled,
//! the custom id the click parser reads back, and no ✖ (`DeleteButton::Never`). Every card is
//! deleted at the end. Real `.dev/config.toml`, real token, real test channel.
//! Run: `cargo test --test all smoke_held_message:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;

use bot::held_message::{self, Action, Held, Status, View};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::channel::message::component::{ButtonStyle, Component};
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

fn snowflake(raw: &str) -> u64 {
    raw.trim().parse().expect("a snowflake in .dev/config.toml")
}

/// One expected button: action, label, enabled.
type Want = (Action, String, bool);

#[tokio::test]
#[ignore = "live: posts held message cards into the Discord test channel and reads them back; run with --ignored"]
async fn every_held_card_state_posts_with_its_buttons_and_no_delete() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let settings =
        config::load(&root.join(".dev").join("config.toml"), |_| None).expect(".dev/config.toml");
    let token = settings.str(TOKEN_KEY);
    let channel = Id::<ChannelMarker>::new(snowflake(&settings.str(CHANNEL_KEY)));
    let client = twilight_http::Client::new(token.clone());
    let out = Out::new(Arc::new(Twilight::new(token)), SharedRedactor::default());

    let held = |no: u32, status: Status| {
        let mut held = Held::new(channel, no, "smoke: held message card", None, "smoke-job");
        held.status = status;
        held
    };
    let now = || held_message::now_label().to_owned();
    let next = || held_message::next_label().to_owned();
    let cancel = || held_message::cancel_label().to_owned();
    let cases: Vec<(&str, Held, Option<usize>, View, [Want; 3])> = vec![
        (
            "waiting+running",
            held(1, Status::Waiting),
            None,
            View::TurnRunning,
            [
                (Action::Now, now(), false),
                (Action::Next, next(), true),
                (Action::Cancel, cancel(), false),
            ],
        ),
        (
            "queued#2+running",
            held(2, Status::Queued),
            Some(2),
            View::TurnRunning,
            [
                (Action::Now, now(), false),
                (Action::Next, held_message::queue_label(2), false),
                (Action::Cancel, cancel(), true),
            ],
        ),
        (
            "waiting+ended",
            held(3, Status::Waiting),
            None,
            View::TurnEnded,
            [
                (Action::Now, now(), true),
                (Action::Next, next(), false),
                (Action::Cancel, cancel(), false),
            ],
        ),
        (
            "waiting+restarted",
            held(4, Status::Waiting),
            None,
            View::Restarted,
            [
                (Action::Now, now(), true),
                (Action::Next, next(), false),
                (Action::Cancel, cancel(), false),
            ],
        ),
        (
            "sent",
            held(5, Status::Sent),
            None,
            View::TurnEnded,
            [
                (Action::Now, now(), false),
                (Action::Next, next(), false),
                (Action::Cancel, cancel(), false),
            ],
        ),
    ];

    let mut posted_ids = Vec::new();
    for (name, card, rank, view, want) in &cases {
        let message = out
            .send(channel, &held_message::message(card, *rank, *view))
            .await
            .unwrap_or_else(|error| panic!("op=post case={name} error={error}"));
        posted_ids.push(message);
        let posted = client
            .message(channel, message)
            .await
            .expect("read the card back")
            .model()
            .await
            .expect("decode the card");
        assert!(
            posted.content.contains(&format!("No. {}", card.no)),
            "case={name} the card does not show its No.: {}",
            posted.content
        );
        let buttons: Vec<_> = posted
            .components
            .iter()
            .filter_map(|component| match component {
                Component::ActionRow(row) => Some(row.components.as_slice()),
                _ => None,
            })
            .flatten()
            .filter_map(|component| match component {
                Component::Button(button) => Some(button.clone()),
                _ => None,
            })
            .collect();
        assert!(
            buttons
                .iter()
                .all(|b| b.custom_id.as_deref() != Some(bot::out::DELETE_CUSTOM_ID)),
            "case={name} the held card carries a ✖: {buttons:?}"
        );
        assert_eq!(buttons.len(), 3, "case={name} buttons={buttons:?}");
        for (button, (action, label, enabled)) in buttons.iter().zip(want) {
            let id = button.custom_id.as_deref().expect("a custom id");
            assert_eq!(
                held_message::parse(id),
                Some((*action, card.id.as_str())),
                "case={name} the click parser does not read {id} back"
            );
            assert_eq!(
                button.label.as_deref(),
                Some(label.as_str()),
                "case={name} id={id}"
            );
            assert_eq!(
                !button.disabled, *enabled,
                "case={name} id={id} enabled state"
            );
        }
        if *view != View::TurnRunning && card.status != Status::Sent {
            assert_eq!(
                buttons[0].style,
                ButtonStyle::Success,
                "case={name} button 1 is the green send"
            );
        }
        println!("ok: case={name} message={message}");
    }

    for message in posted_ids {
        client
            .delete_message(channel, message)
            .await
            .expect("delete the smoke card");
    }
    println!("ok: 5 held cards posted, read back, parsed, no ✖, deleted");
}
