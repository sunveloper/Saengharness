//! Live smoke S9.23 (docs/smoke-checks.md, docs/out.md, docs/dashboard.md): an `Out` built
//! `with_owner(DISCORD_OWNER_ID)` opens a thread on a message in the test channel; the thread's
//! member list read back holds the owner. Then the dashboard posted with the explorer wired: the
//! 🖥️ `my_computer` button read back, and `Explorer::open_card(channel, "")` (what the button
//! calls) posts the start-view card with `saengharness:explorer:` buttons. All deleted.
//!
//! Unverified: a real client click on 🖥️ (click routing unit-tested in
//! `crates/bot/tests/dashboard.rs` `my_computer_button_posts_the_ls_card`).
//! Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! S11.77 (`crates/bot/src/out.rs`, the real `Twilight` impl): `the_real_twilight_sender_posts_edits_reacts_lists_and_cleans_up`
//! sends text + embed + the ✖ button, edits it, adds and removes the ⏳ reaction, looks the message up,
//! pages `message_ids`, bulk-deletes two messages, opens a thread and reads its state, parent, guild,
//! listing and rename back, deletes it all and reads the deleted message as dead.
//! Run: `cargo test --test all smoke_thread_owner:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::cards::Cards;
use bot::dashboard::{Dashboard, Panel};
use bot::explorer::Explorer;
use bot::lifecycle::{CHANNEL_KEY, OWNER_KEY, TOKEN_KEY};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{ChannelState, Edit, Message, MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use tokio::sync::mpsc::unbounded_channel;
use twilight_model::channel::message::{Component, Embed};
use twilight_model::id::Id;

const ANCHOR: &str = "smoke S9.23: thread owner";

/// Custom ids of every button, depth first (action rows and V2 containers).
fn button_ids(components: &[Component]) -> Vec<String> {
    components
        .iter()
        .flat_map(|c| match c {
            Component::ActionRow(row) => button_ids(&row.components),
            Component::Container(container) => button_ids(&container.components),
            Component::Button(button) => button.custom_id.clone().into_iter().collect(),
            _ => Vec::new(),
        })
        .collect()
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn new_thread_gets_the_owner_and_the_dashboard_opens_my_computer() {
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
    let owner: u64 = dev
        .str(OWNER_KEY)
        .trim()
        .parse()
        .expect("DISCORD_OWNER_ID in .dev/config.toml");
    let tmp = tempfile::tempdir().unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        )
        .with_owner(Some(Id::new(owner)));
        let client = twilight_http::Client::new(token);
        // Leftovers of an earlier failed run: a thread opened on a message has the message's id.
        let recent = client
            .channel_messages(channel)
            .limit(20)
            .await
            .expect("list messages")
            .models()
            .await
            .expect("decode messages");
        for old in recent
            .iter()
            .filter(|m| m.author.bot && m.content == ANCHOR)
        {
            let _ = out.delete_channel(old.id.cast()).await;
            let _ = out
                .delete(MessageRef {
                    channel,
                    message: old.id,
                })
                .await;
            println!("deleted a leftover {}", old.id);
        }

        let anchor = out
            .send(
                channel,
                &Message {
                    content: ANCHOR.to_owned(),
                    ..Message::default()
                },
            )
            .await
            .expect("post anchor");
        let thread = out
            .create_thread_from_message(
                MessageRef {
                    channel,
                    message: anchor,
                },
                "smoke S9.23 owner",
            )
            .await
            .expect("create thread");
        // One member, not the list: listing thread members needs the privileged GUILD_MEMBERS intent.
        let member = match client.thread_member(thread, Id::new(owner)).await {
            Ok(response) => response.model().await.map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        };
        out.delete_channel(thread).await.expect("delete thread");
        out.delete(MessageRef {
            channel,
            message: anchor,
        })
        .await
        .expect("delete anchor");
        let member = member.expect("owner is a thread member");
        assert_eq!(member.user_id.map(|id| id.get()), Some(owner));
        println!("thread member read back: owner {owner}");

        let queue = EditQueue::new(out.clone(), Timing::default());
        let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
        let cards = Arc::new(Cards::new(
            common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
        ));
        let (tx, _queued) = unbounded_channel();
        let explorer = Arc::new(Explorer::new(
            queue.clone(),
            cards,
            Some(Id::new(owner)),
            None,
            tx,
            Box::new(|_, title| title.to_owned()),
        ));
        let dashboard = Dashboard::new(
            queue.clone(),
            conn,
            channel,
            Panel {
                host: "smoke-s9-23".to_owned(),
                help: String::new(),
                backend: Box::new(|| "claude".to_owned()),
                set_backend: Box::new(|_| false),
                restart: Box::new(|| {}),
                models: None,
            },
        );
        dashboard.set_explorer(explorer.clone());
        dashboard.update().await;
        let id = dashboard.message().expect("dashboard posted");
        let m = client
            .message(channel, id)
            .await
            .expect("fetch dashboard")
            .model()
            .await
            .expect("decode dashboard");
        for component in &m.components {
            if let Component::ActionRow(row) = component {
                assert!(row.components.len() <= 5, "row of {}", row.components.len());
            }
        }
        let ids = button_ids(&m.components);
        assert!(
            ids.iter().any(|id| id.ends_with(":my_computer")),
            "dashboard buttons: {ids:?}"
        );
        println!("dashboard read back: 🖥️ my_computer button");

        explorer.open_card(channel, "").await;
        let mut card = None;
        for _ in 0..20 {
            let recent = client
                .channel_messages(channel)
                .limit(5)
                .await
                .expect("list messages")
                .models()
                .await
                .expect("decode messages");
            card = recent.into_iter().find(|m| {
                m.author.bot
                    && button_ids(&m.components)
                        .iter()
                        .any(|id| id.starts_with("saengharness:explorer:"))
            });
            if card.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        let card = card.expect("explorer card posted");
        println!("explorer start card read back: {}", card.id);
        for message in [id, card.id] {
            out.delete(MessageRef { channel, message })
                .await
                .expect("delete");
        }
    });
    println!("{:.1} s", started.elapsed().as_secs_f64());
}

fn plain(content: &str) -> Message {
    Message {
        content: content.to_owned(),
        ..Message::default()
    }
}

/// S11.77: every `Twilight` call `Out` forwards, against the real Discord test channel.
#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn the_real_twilight_sender_posts_edits_reacts_lists_and_cleans_up() {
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
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let fetch = |message| {
            let client = &client;
            async move {
                client
                    .message(channel, message)
                    .await
                    .expect("fetch message")
                    .model()
                    .await
                    .expect("decode message")
            }
        };
        let embed: Embed = serde_json::from_value(serde_json::json!({
            "type": "rich", "description": "smoke S11.77 embed"
        }))
        .expect("embed");

        let first = out
            .send(
                channel,
                &Message {
                    content: "smoke S11.77: send".to_owned(),
                    embeds: vec![embed],
                    ..Message::default()
                },
            )
            .await
            .expect("send");
        let at = MessageRef {
            channel,
            message: first,
        };
        let read = fetch(first).await;
        assert_eq!(read.content, "smoke S11.77: send");
        assert_eq!(
            read.embeds[0].description.as_deref(),
            Some("smoke S11.77 embed")
        );
        assert!(
            button_ids(&read.components)
                .iter()
                .any(|id| id == bot::out::DELETE_CUSTOM_ID),
            "the ✖ button rides on every send: {:?}",
            read.components
        );
        println!("send read back: text, embed and ✖ button");

        out.edit(
            at,
            &Edit {
                content: Some("smoke S11.77: edited".to_owned()),
                embeds: Some(Vec::new()),
                ..Edit::default()
            },
        )
        .await
        .expect("edit");
        let read = fetch(first).await;
        assert_eq!(read.content, "smoke S11.77: edited");
        assert!(read.embeds.is_empty(), "{:?}", read.embeds);
        println!("edit read back: content replaced, embed cleared");

        out.react(at, "⏳", true).await.expect("react on");
        let reacted = fetch(first).await;
        assert!(
            reacted.reactions.iter().any(|r| r.me),
            "own ⏳ missing: {:?}",
            reacted.reactions
        );
        out.react(at, "⏳", false).await.expect("react off");
        assert!(fetch(first).await.reactions.is_empty());
        out.channel_message(at).await.expect("lookup");
        println!("reaction added, read back, removed; message lookup ok");

        let second = out
            .send(channel, &plain("smoke S11.77: bulk"))
            .await
            .expect("send 2");
        let recent = out
            .message_ids(channel, None, 5)
            .await
            .expect("message ids");
        assert!(
            recent.contains(&first) && recent.contains(&second),
            "{recent:?}"
        );
        let older = out
            .message_ids(channel, Some(second), 5)
            .await
            .expect("message ids before");
        assert!(
            older.iter().all(|id| *id < second) && older.contains(&first),
            "{older:?}"
        );
        out.delete_messages(channel, &[first, second])
            .await
            .expect("bulk delete");
        let gone = out.channel_message(at).await.expect_err("deleted message");
        assert!(gone.is_dead(), "{gone:?}");
        println!(
            "message_ids paged ({} recent), bulk delete took both, lookup now dead",
            recent.len()
        );

        let anchor = out
            .send(channel, &plain("smoke S11.77: thread anchor"))
            .await
            .expect("anchor");
        let thread = out
            .create_thread_from_message(
                MessageRef {
                    channel,
                    message: anchor,
                },
                "smoke S11.77 thread",
            )
            .await
            .expect("thread");
        assert_eq!(out.thread_parent(thread).await, Ok(Some(channel)));
        assert_eq!(out.thread_parent(channel).await, Ok(None));
        assert_eq!(out.channel_state(thread).await, Ok(ChannelState::Open));
        let guild = out.guild_of(channel).await.expect("guild");
        assert!(guild.is_some(), "the test channel sits in a guild");
        out.update_channel_name(thread, "smoke S11.77 renamed")
            .await
            .expect("rename");
        let named = client
            .channel(thread)
            .await
            .expect("fetch thread")
            .model()
            .await
            .expect("decode thread");
        assert_eq!(named.name.as_deref(), Some("smoke S11.77 renamed"));
        let listed = out.threads(channel).await.expect("threads");
        assert!(listed.iter().any(|t| t.id == thread), "{listed:?}");
        println!("thread {thread}: parent, state, guild, rename and listing read back");

        out.delete_channel(thread).await.expect("delete thread");
        out.delete(MessageRef {
            channel,
            message: anchor,
        })
        .await
        .expect("delete anchor");
        assert_eq!(out.channel_state(thread).await, Ok(ChannelState::Gone));
        println!("thread and anchor deleted; thread reads as Gone");
    });
    println!("{:.1} s", started.elapsed().as_secs_f64());
}
