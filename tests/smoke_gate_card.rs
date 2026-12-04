//! Live smoke S6.1 (docs/smoke-checks.md, docs/gate.md): a gate card goes through the real
//! `gate_card::post` + `Out` to the Discord test channel and is read back (open head, every
//! option, one `saengharness:gate:` button per option, not ephemeral). A button press
//! (`gate_card::press`, what the router runs for the click) resolves it into the resume prompt
//! and the repaint shows the answer; a second gate is answered by a typed reply
//! (`Replies::answer`, what the dispatcher runs) and repainted too; `remind_once` posts the
//! stale-gate ping. Every posted message is deleted after.
//!
//! Unverified: a real client click (the press is synthetic; the click routing and the resumed
//! turn are covered by `crates/bot/tests/gate_card.rs`).
//! Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_gate_card:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;

use bot::gate::{GateStore, Status};
use bot::gate_card::{self, Pressed, Replies};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{Message, MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

const REPO: &str = "git:github.com/sunveloper/gate-card-smoke";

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

/// Every text and every button custom id of a read-back card (S11.279 reuses it).
pub(crate) fn walk(components: &[Component], text: &mut String, ids: &mut Vec<String>) {
    for component in components {
        match component {
            Component::Container(c) => walk(&c.components, text, ids),
            Component::ActionRow(row) => walk(&row.components, text, ids),
            Component::TextDisplay(t) => {
                text.push_str(&t.content);
                text.push('\n');
            }
            Component::Button(b) => ids.extend(b.custom_id.clone()),
            _ => {}
        }
    }
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn a_gate_card_posts_answers_and_repaints_in_discord() {
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(GateStore::new(
        common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    let options = vec![
        "ใช้ทางเลือกแรก".to_owned(),
        "ทำแบบที่สอง".to_owned(),
        "หยุดไว้ก่อน".to_owned(),
    ];
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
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
        let mut posted: Vec<Id<MessageMarker>> = Vec::new();

        // Button press.
        let first = store
            .open(
                REPO,
                channel.get(),
                "smoke S6.1: เลือกทางไหน?",
                &options,
                "ทำต่อตามทางที่เลือก",
                "",
            )
            .expect("open gate");
        let id = gate_card::post(&out, &store, channel, &first)
            .await
            .expect("post the card");
        posted.push(id);
        let card = read(id).await;
        assert!(card.flags.is_none_or(|f| {
            !f.contains(twilight_model::channel::message::MessageFlags::EPHEMERAL)
        }));
        let (mut text, mut ids) = (String::new(), Vec::new());
        walk(&card.components, &mut text, &mut ids);
        assert!(text.contains("smoke S6.1"), "question missing: {text}");
        for option in &options {
            assert!(text.contains(option.as_str()), "option {option} missing");
        }
        assert_eq!(ids.len(), options.len(), "buttons {ids:?}");
        assert!(ids.iter().all(|i| i.starts_with("saengharness:gate:g1:")));
        let Pressed::Turn { gate, prompt } = gate_card::press(&store, &ids[1]) else {
            panic!("press did not resolve");
        };
        assert_eq!(gate.status, Status::Resolved);
        assert!(prompt.contains(&options[1]), "prompt {prompt}");
        assert_eq!(gate_card::press(&store, &ids[1]), Pressed::Already);
        gate_card::repaint(&out, &gate).await;
        let (mut after, mut _ids) = (String::new(), Vec::new());
        walk(&read(id).await.components, &mut after, &mut _ids);
        assert!(after.contains("ตอบแล้ว"), "repaint: {after}");
        assert!(after.contains(&options[1]));

        // Typed reply.
        let second = store
            .open(
                REPO,
                channel.get(),
                "smoke S6.1: ตอบด้วยข้อความ",
                &options[..2],
                "ทำต่อ",
                "",
            )
            .expect("open second gate");
        let id2 = gate_card::post(&out, &store, channel, &second)
            .await
            .expect("post the second card");
        posted.push(id2);
        let repo_of: gate_card::RepoOf = Arc::new(|_| REPO.to_owned());
        let replies = Replies::new(store.clone(), repo_of);
        let prompt = replies
            .answer(&out, channel.get(), "ทำแบบอื่นแทน".to_owned())
            .await;
        assert!(prompt.contains("ทำแบบอื่นแทน") && prompt.len() > "ทำแบบอื่นแทน".len());
        let (mut typed, mut _ids) = (String::new(), Vec::new());
        walk(&read(id2).await.components, &mut typed, &mut _ids);
        assert!(typed.contains("ตอบแล้ว"), "reply repaint: {typed}");

        // Stale-gate ping.
        store
            .open(
                REPO,
                channel.get(),
                "smoke S6.1: ค้างนาน",
                &options[..2],
                "",
                "",
            )
            .expect("open third gate");
        let later = i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
        )
        .unwrap()
            + 25 * 3600;
        let sent = std::sync::Mutex::new(Vec::new());
        let marked = gate_card::remind_once(&store, 24, later, |text| {
            let (out, sent) = (&out, &sent);
            async move {
                let message = Message {
                    content: text,
                    ..Message::default()
                };
                match out.send(channel, &message).await {
                    Ok(id) => {
                        sent.lock().unwrap().push(id);
                        true
                    }
                    Err(_) => false,
                }
            }
        })
        .await;
        assert_eq!(marked, 1, "only the open gate is due");
        assert_eq!(
            gate_card::remind_once(&store, 24, later, |_| async { true }).await,
            0
        );
        posted.extend(sent.into_inner().unwrap());

        for message in &posted {
            out.delete(MessageRef {
                channel,
                message: *message,
            })
            .await
            .expect("delete");
        }
        println!(
            "ok: card posted, pressed, replied, repainted, reminded; {} deleted",
            posted.len()
        );
    });
}

/// Owner report 2026-11-11 (a card showed bare `A`/`B`/`C`): a gate opened from real `ask_user`
/// events posts each option's `description` next to its letter, read back from Discord. An option
/// without one stays the bare label.
#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn ask_option_descriptions_reach_the_card_in_discord() {
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(GateStore::new(
        common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    let events = [serde_json::json!({"questions": [{
        "question": "smoke S6.7: เพิ่ม provider ใหม่แบบไหน?",
        "options": [
            {"label": "A", "description": "name key ใน config"},
            {"label": "B", "description": "แก้ backend_taxonomy"},
            {"label": "C"}
        ]
    }]})];
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let gate = store
            .from_ask_events(REPO, channel.get(), &events)
            .expect("the ask_user question became a gate");
        let id = gate_card::post(&out, &store, channel, &gate)
            .await
            .expect("post the card");
        let card = client
            .message(channel, id)
            .await
            .expect("read message")
            .model()
            .await
            .expect("decode message");
        let (mut text, mut ids) = (String::new(), Vec::new());
        walk(&card.components, &mut text, &mut ids);
        println!("read back: {text}");
        assert!(
            text.contains("A (name key ใน config)"),
            "option A lost its description: {text}"
        );
        assert!(
            text.contains("B (แก้ backend_taxonomy)"),
            "option B lost its description: {text}"
        );
        assert!(text.contains("**C.** C"), "option C: {text}");
        assert_eq!(ids.len(), 3, "buttons {ids:?}");
        out.delete(MessageRef {
            channel,
            message: id,
        })
        .await
        .expect("delete");
    });
}
