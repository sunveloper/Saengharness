//! Live smoke S8.5 (docs/smoke-checks.md, docs/terminal.md): `!ls <dir>` through the real
//! `Explorer::command` + `Out` posts the file browser card in the Discord test channel; then
//! `Explorer::click`, the call the router makes for a `saengharness:explorer:` click, drives
//! next / entry / up / files / close. Asserts from each read-back: page 2/2 after next, the
//! folder path after entering the first folder, the root after up, the file count after files, the card
//! gone after close (state row forgotten); then `open_card(resume_path())` (the dashboard 🖥️
//! call) posts a card at the parent of the last browsed folder.
//!
//! Unverified: a real client click (the interaction here is synthetic and already acked, so the
//! edit goes through the message edit path; routing is covered by `crates/bot/tests/router.rs`).
//! Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_explorer:: -- --ignored --nocapture`.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use bot::cards::Cards;
use bot::dispatch::Incoming;
use bot::explorer::Explorer;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{Interaction, MessageRef, Out, Twilight};
use bot::router::Click;
use common::config;
use common::redact::SharedRedactor;
use tokio::sync::mpsc::unbounded_channel;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

const PREFIX: &str = "saengharness:explorer:";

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

/// TextDisplay text and (custom id, label) of every button, depth first.
fn walk(components: &[Component], text: &mut String, buttons: &mut Vec<(String, String)>) {
    for component in components {
        match component {
            Component::Container(c) => walk(&c.components, text, buttons),
            Component::ActionRow(row) => walk(&row.components, text, buttons),
            Component::TextDisplay(t) => {
                text.push_str(&t.content);
                text.push('\n');
            }
            Component::Button(b) => buttons.push((
                b.custom_id.clone().unwrap_or_default(),
                b.label.clone().unwrap_or_default(),
            )),
            _ => {}
        }
    }
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn explorer_card_navigates_in_discord() {
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("tree");
    fs::create_dir(&tree).unwrap();
    // Every folder gets `deep`: the newest-first order rests on directory mtimes (NTFS updates
    // them lazily), so the smoke enters whichever folder page 1 shows first.
    for i in 0..12 {
        fs::create_dir_all(tree.join(format!("d{i:02}")).join("deep")).unwrap();
    }
    fs::write(tree.join("note.txt"), "x").unwrap();
    let root = tree.display().to_string();
    let cards = Arc::new(Cards::new(
        common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    let owner = Id::new(1);
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out, Timing::default());
        let client = twilight_http::Client::new(token);
        let (tx, _queued) = unbounded_channel();
        let explorer = Explorer::new(
            queue.clone(),
            cards,
            Some(owner),
            None,
            tx,
            Box::new(|_, title| title.to_owned()),
        );
        let list = || async {
            client
                .channel_messages(channel)
                .limit(20)
                .await
                .expect("list messages")
                .models()
                .await
                .expect("decode messages")
        };
        let is_card = |components: &[Component]| {
            let (mut text, mut buttons) = (String::new(), Vec::new());
            walk(components, &mut text, &mut buttons);
            buttons.iter().any(|b| b.0.starts_with(PREFIX))
        };
        // Leftovers of an earlier failed run: explorer cards.
        for old in list()
            .await
            .iter()
            .filter(|m| m.author.bot && is_card(&m.components))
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

        let incoming = Incoming {
            id: Id::new(1),
            channel,
            parent: None,
            author: owner,
            own: false,
            content: format!("!ls {root}"),
            material: false,
            title: None,
        };
        assert!(explorer.command(&incoming).await);
        let card: Id<MessageMarker> = list()
            .await
            .iter()
            .find(|m| m.author.bot && is_card(&m.components))
            .expect("the explorer card was posted")
            .id;
        assert!(
            explorer.has_card(card.get()),
            "state row in the cards table"
        );
        let target = MessageRef {
            channel,
            message: card,
        };
        // Reads the card until `ok` holds (an acked click's edit lands a moment later); ~10 s max.
        type Check<'a> = dyn Fn(&str, &[(String, String)]) -> bool + 'a;
        let read = async |ok: &Check<'_>| {
            let mut shown = (String::new(), Vec::new());
            for _ in 0..20 {
                let message = client
                    .message(channel, card)
                    .await
                    .expect("read card")
                    .model()
                    .await
                    .expect("decode card");
                shown = (String::new(), Vec::new());
                walk(&message.components, &mut shown.0, &mut shown.1);
                if ok(&shown.0, &shown.1) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            shown
        };
        let click = |action: &str| Click {
            custom_id: format!("{PREFIX}{action}"),
            user: Some(owner),
            channel: Some(channel),
            parent: None,
            interaction: Interaction {
                application_id: Id::new(1),
                id: Id::new(1),
                token: String::new(),
                message: Some(target),
                acknowledged: true,
            },
            components: Vec::new(),
            v2: true,
            values: Vec::new(),
        };

        let root_shown = format!("`{root}`");
        let (text, _) = read(&|t, _| t.contains(&root_shown)).await;
        assert!(
            text.contains(&format!("`{root}`")),
            "card shows the root:\n{text}"
        );

        explorer.click(click("next")).await;
        let (text, _) = read(&|t, _| t.contains("หน้า 2/2")).await;
        assert!(text.contains("หน้า 2/2"), "next turns the page:\n{text}");
        explorer.click(click("prev")).await;

        let entry = |b: &(String, String)| b.0.starts_with(&format!("{PREFIX}entry:"));
        let (text, buttons) = read(&|t, b| t.contains("หน้า 1/2") && b.iter().any(entry)).await;
        assert!(text.contains("หน้า 1/2"), "prev turns back:\n{text}");
        let first = buttons.iter().find(|b| entry(b)).expect("a folder listed");
        explorer
            .click(click(first.0.strip_prefix(PREFIX).unwrap()))
            .await;
        let inner = tree.join(&first.1).display().to_string();
        let inner_shown = format!("`{inner}`");
        let (text, buttons) = read(&|t, _| t.contains(&inner_shown)).await;
        assert!(
            text.contains(&format!("`{inner}`")),
            "entry opens the folder:\n{text}"
        );
        assert!(
            buttons.iter().any(|b| b.1 == "deep"),
            "the folder lists deep"
        );

        explorer.click(click("up")).await;
        let (text, _) = read(&|t, _| t.contains(&root_shown)).await;
        assert!(
            text.contains(&format!("`{root}`")),
            "up returns to the root:\n{text}"
        );

        explorer.click(click("files")).await;
        let (text, _) = read(&|t, _| t.contains("ทั้งหมด 13 รายการ")).await;
        assert!(
            text.contains("ทั้งหมด 13 รายการ"),
            "files shows the file too:\n{text}"
        );
        println!("card navigated: next, entry, up, files");

        explorer.click(click("close")).await;
        assert!(!explorer.has_card(card.get()), "close forgets the card");
        assert!(
            client.message(channel, card).await.is_err(),
            "close deletes the card"
        );

        // The dashboard 🖥️ button's call: reopens one folder above the last browsed (`root`).
        let resume = explorer.resume_path();
        let above = tmp.path().display().to_string();
        assert_eq!(resume, above, "resume is the parent of the last folder");
        explorer.open_card(channel, &resume).await;
        let reopened = list()
            .await
            .into_iter()
            .find(|m| m.author.bot && is_card(&m.components))
            .expect("the reopened card was posted");
        let (mut text, mut buttons) = (String::new(), Vec::new());
        walk(&reopened.components, &mut text, &mut buttons);
        assert!(
            text.contains(&format!("`{above}`")),
            "reopened card shows the parent:\n{text}"
        );
        println!("resume reopened {above}");
        let _ = queue
            .out()
            .delete(MessageRef {
                channel,
                message: reopened.id,
            })
            .await;
    });
}
