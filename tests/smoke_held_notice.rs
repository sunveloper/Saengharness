//! Live smoke S6.3 (docs/smoke-checks.md, docs/held-notice.md): a held notice goes through the
//! real `held_notice::post` + `Out` to the Discord test channel, then is expanded and folded by
//! `held_notice::click`, the call the router makes for a `saengharness:notice:` click. Asserts from
//! the read-back: folded = headline + 📄 button; expanded = headline + ```text box in place,
//! the rest of a long body in more messages, nothing cut, button "ซ่อน"; folded again = the
//! headline, the extra messages deleted. Every posted message is deleted after.
//!
//! Unverified: a real client click (the interaction here is synthetic and already acked, so the
//! edit goes through the message edit path; the click routing is covered by
//! `crates/bot/tests/held_notice.rs`).
//! Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_held_notice:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;

use bot::cards::Cards;
use bot::held_notice::{self, Notice, hide, show_prompt};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{Interaction, MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::Button;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

const HEADLINE: &str = "smoke S6.3 held notice";

fn dev_settings() -> config::Settings {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml");
    config::load(&file, |_| None).expect(".dev/config.toml: the owner copies it")
}

fn test_channel(dev: &config::Settings) -> (String, Id<ChannelMarker>) {
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(
        channel
            .trim()
            .parse()
            .expect("test channel id is not a number"),
    );
    (token, channel)
}

fn notice_button(components: &[Component]) -> Button {
    fn all(components: &[Component]) -> Vec<Button> {
        components
            .iter()
            .flat_map(|component| match component {
                Component::ActionRow(row) => all(&row.components),
                Component::Button(button) => vec![button.clone()],
                _ => Vec::new(),
            })
            .collect()
    }
    all(components)
        .into_iter()
        .find(|b| {
            b.custom_id
                .as_deref()
                .is_some_and(|id| id.starts_with("saengharness:notice:"))
        })
        .expect("a notice button")
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn a_notice_expands_and_folds_in_discord() {
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let tmp = tempfile::tempdir().unwrap();
    let cards =
        Cards::new(common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap());
    let body = (0..120)
        .map(|i| format!("line {i:03} {}", "ก".repeat(30)))
        .collect::<Vec<_>>()
        .join("\n");
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out, Timing::default());
        let client = twilight_http::Client::new(token);
        let read = |id: Id<MessageMarker>| {
            let request = client.message(channel, id);
            async move {
                request
                    .await
                    .expect("read message")
                    .model()
                    .await
                    .expect("decode message")
            }
        };
        // Leftovers of an earlier failed run: the bot's notices with this headline.
        let leftovers = client
            .channel_messages(channel)
            .limit(20)
            .await
            .expect("list messages")
            .models()
            .await
            .expect("decode messages");
        for old in leftovers
            .iter()
            .filter(|m| m.author.bot && m.content.starts_with(HEADLINE))
        {
            let _ = queue
                .out()
                .delete(MessageRef {
                    channel,
                    message: old.id,
                })
                .await;
            println!("deleted a leftover {}", old.id);
        }

        let id = held_notice::post(
            queue.out(),
            &cards,
            channel,
            &Notice::prompt(HEADLINE, &body),
        )
        .await
        .expect("post the notice");
        let target = MessageRef {
            channel,
            message: id,
        };
        let folded = read(id).await;
        assert_eq!(folded.content, HEADLINE);
        let button = notice_button(&folded.components);
        assert!(button.label.as_deref().unwrap().contains(show_prompt()));
        let custom_id = button.custom_id.unwrap();
        let mut interaction = Interaction {
            application_id: Id::new(1),
            id: Id::new(1),
            token: String::new(),
            message: Some(target),
            acknowledged: true,
        };

        held_notice::click(&queue, &cards, &mut interaction, &custom_id).await;
        let shown = read(id).await;
        println!("expanded: {} chars in place", shown.content.chars().count());
        assert!(shown.content.starts_with(&format!("{HEADLINE}\n```text\n")));
        assert!(shown.content.chars().count() <= 2000);
        let label = notice_button(&shown.components).label.unwrap();
        assert!(label.ends_with(hide()), "button reads {label}");
        let after = client
            .channel_messages(channel)
            .after(id)
            .limit(20)
            .await
            .expect("list parts")
            .models()
            .await
            .expect("decode parts");
        let parts: Vec<_> = after.iter().filter(|m| m.author.bot).collect();
        assert!(!parts.is_empty(), "a long body goes past one message");
        let all: String = std::iter::once(&shown)
            .chain(parts.iter().rev().copied())
            .map(|m| m.content.clone())
            .collect();
        for i in 0..120 {
            assert!(all.contains(&format!("line {i:03} ")), "line {i} lost");
        }

        held_notice::click(&queue, &cards, &mut interaction, &custom_id).await;
        let hidden = read(id).await;
        assert_eq!(hidden.content, HEADLINE);
        for part in &parts {
            assert!(
                client.message(channel, part.id).await.is_err(),
                "part {} left after fold",
                part.id
            );
        }
        queue.out().delete(target).await.expect("delete the notice");
        println!(
            "ok: posted, expanded into {} parts, folded",
            parts.len() + 1
        );
    });
}
