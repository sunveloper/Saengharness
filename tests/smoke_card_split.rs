//! Live smoke S5.24 (docs/smoke-checks.md, docs/router.md card limits): a follow-up card whose
//! text is past 3800 chars goes through the real `Cards::send` + `Out` to the Discord test
//! channel. Asserts: the head arrives first as plain messages, the card keeps the tail with all
//! 12 buttons (its Thai text in TextDisplays of at most 2000 bytes, twilight's cap), and the read-back text (leads + the card's TextDisplay) is the full text, nothing
//! cut. Every posted message is deleted after.
//!
//! Unverified: a real client click on a button (covered by `crates/bot/tests/router.rs`).
//! Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_card_split:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use bot::cards::{Cards, Chip, followups_card, followups_footer, followups_header};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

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

/// TextDisplay contents in `components`, depth first.
fn texts(components: &[Component]) -> Vec<String> {
    components
        .iter()
        .flat_map(|component| match component {
            Component::Container(container) => texts(&container.components),
            Component::TextDisplay(text) => vec![text.content.clone()],
            _ => Vec::new(),
        })
        .collect()
}

fn buttons(components: &[Component]) -> usize {
    components
        .iter()
        .map(|component| match component {
            Component::Container(container) => buttons(&container.components),
            Component::ActionRow(row) => buttons(&row.components),
            Component::Button(button) => usize::from(
                button
                    .custom_id
                    .as_deref()
                    .is_some_and(|id| id.contains(":followup:")),
            ),
            _ => 0,
        })
        .sum()
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn a_long_card_reaches_discord_in_full() {
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let cards =
        Cards::new(common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap());
    let chips: Vec<Chip> = (0..12)
        .map(|i| Chip {
            label: format!("c{i}"),
            prompt: format!("{i}:{}", "ก".repeat(400)),
        })
        .collect();
    let card = followups_card(&chips);
    let full = std::iter::once(followups_header().to_owned())
        .chain(chips.iter().enumerate().map(|(i, c)| {
            format!(
                "**{}.** **{}** — {}",
                (b'A' + i as u8) as char,
                c.label,
                c.prompt
            )
        }))
        .collect::<Vec<_>>()
        .join("\n");
    println!(
        "full {} chars: lead {:?} chars, card {} chars",
        full.chars().count(),
        card.lead
            .iter()
            .map(|p| p.chars().count())
            .collect::<Vec<_>>(),
        card.text.chars().count()
    );
    assert!(
        !card.lead.is_empty(),
        "the test text must be past the card limit"
    );
    let marker = full.lines().take(2).collect::<Vec<_>>().join(
        "
",
    );
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let latest = |limit: u16| {
            let request = client.channel_messages(channel).limit(limit);
            async move {
                request
                    .await
                    .expect("list messages")
                    .models()
                    .await
                    .expect("decode messages")
            }
        };
        // Leftovers of an earlier failed run of this smoke: the bot's, starting with its text.
        let mine =
            |m: &twilight_model::channel::Message| m.author.bot && m.content.starts_with(&marker);
        for old in latest(10).await.iter().filter(|m| mine(m)) {
            out.delete(MessageRef {
                channel,
                message: old.id,
            })
            .await
            .expect("delete leftover");
            println!("deleted a leftover {}", old.id);
        }
        let before = latest(1).await.first().map(|m| m.id);
        let sent_at = Instant::now();
        let sent = cards.send(&out, channel, &card).await;
        let sent_ms = sent_at.elapsed().as_millis();
        let mut posted: Vec<_> = latest(card.lead.len() as u16 + 1)
            .await
            .into_iter()
            .take_while(|m| Some(m.id) != before)
            .collect();
        posted.reverse(); // oldest first
        // Only the bot's own posts are ever deleted, failed send or not.
        assert!(
            posted.iter().all(|m| m.author.bot),
            "a message is not the bot's"
        );
        for message in &posted {
            out.delete(MessageRef {
                channel,
                message: message.id,
            })
            .await
            .expect("delete");
        }
        let id = sent.expect("send card");
        let last = posted.last().expect("the card was posted");
        assert_eq!(last.id, id, "the card is not the newest message");
        let shown: Vec<String> = posted[..posted.len() - 1]
            .iter()
            .map(|m| m.content.clone())
            .chain(texts(&last.components))
            .collect();
        println!(
            "sent {} messages in {sent_ms} ms, card buttons {}, read back + deleted",
            posted.len(),
            buttons(&last.components)
        );
        // The card ends with its footer line under the select (2026-10-31).
        let full = format!("{full}\n{}", followups_footer());
        assert_eq!(
            shown.join("\n"),
            full,
            "text lost between the bot and Discord"
        );
        assert_eq!(buttons(&last.components), 12);
    });
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}
