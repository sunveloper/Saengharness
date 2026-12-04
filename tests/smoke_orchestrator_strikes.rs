//! Live smoke S11.275 (docs/smoke-checks.md, docs/orchestrator.md#kill-switch, TODO.md O.M4):
//! the violation notice
//! and the strike-limit gate card posted to the Discord test channel and read back. The
//! `policy_violation` event is the harness's own JSON shape (`events::Event::PolicyViolation`),
//! parsed by `orchestrator::Violation::from_stdout`; the notice goes through `Out::send`, the card
//! through `orchestrator::open_gate` + `gate_card::post`; both are read back (⛔, paths, class,
//! strike 3/3, both options, one button each, not ephemeral) and deleted. A synthetic press of the
//! resume button resolves the gate through `gate_card::press` (what the router runs).
//!
//! Unverified: a real client click (the press is synthetic); the resume turn the click starts.
//! Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_orchestrator_strikes:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;

use bot::gate::GateStore;
use bot::gate_card::{self, Pressed};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::orchestrator::{self, GATE_KIND, Next, Violation};
use bot::out::{Message, MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::channel::message::{Component, MessageFlags};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

const REPO: &str = "git:github.com/sunveloper/strikes-smoke";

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

fn walk(components: &[Component], text: &mut String, ids: &mut Vec<String>) {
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
fn the_violation_notice_and_the_strike_gate_reach_discord() {
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let tmp = tempfile::tempdir().unwrap();
    let gates = GateStore::new(
        common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    );
    let stdout = serde_json::json!({"type": "policy_violation", "role": "orchestrator",
        "tool": "str_replace", "paths": ["crates/bot/src/jobs.rs"], "classes": ["source"],
        "layer": 2, "strike": 3, "restored": false, "quarantined": false})
    .to_string();
    let v = Violation::from_stdout(&stdout, 3).expect("the event parses");
    assert_eq!(v.next(), Next::Owner);
    let notice = orchestrator::notice(&v);
    let gate = orchestrator::open_gate(&gates, REPO, channel.get(), &v).expect("gate opens");
    assert_eq!(gate.kind, GATE_KIND);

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
        let not_ephemeral = |flags: Option<MessageFlags>| {
            flags.is_none_or(|f| !f.contains(MessageFlags::EPHEMERAL))
        };

        let message = Message {
            content: notice.clone(),
            ..Message::default()
        };
        let notice_id = out.send(channel, &message).await.expect("post the notice");
        let card_id = gate_card::post(&out, &gates, channel, &gate)
            .await
            .expect("post the strike gate card");

        let posted = read(notice_id).await;
        assert!(not_ephemeral(posted.flags));
        for part in ["⛔", "crates/bot/src/jobs.rs", "source", "layer 2", "3/3"] {
            assert!(posted.content.contains(part), "{part}: {}", posted.content);
        }
        let card = read(card_id).await;
        assert!(not_ephemeral(card.flags));
        let (mut text, mut ids) = (String::new(), Vec::new());
        walk(&card.components, &mut text, &mut ids);
        assert!(
            text.contains("3/3") && text.contains("crates/bot/src/jobs.rs"),
            "{text}"
        );
        assert!(
            text.contains(orchestrator::resume_option())
                && text.contains(orchestrator::stop_option()),
            "{text}"
        );
        assert_eq!(ids.len(), 2, "buttons {ids:?}");

        let Pressed::Turn { gate, .. } = gate_card::press(&gates, &ids[0]) else {
            panic!("press did not resolve");
        };
        assert_eq!(
            orchestrator::answer(gate.answer.as_deref().unwrap_or_default()),
            Some(true)
        );
        gate_card::repaint(&out, &gate).await;

        // A quarantined restore asks the owner at strike 1 with its own wording.
        let q = Violation::from_stdout(&stdout.replace("\"quarantined\":false", "\"quarantined\":true"), 3)
            .expect("the quarantine event parses");
        assert!(q.quarantined && q.next() != Next::Resume);
        let q_gate = orchestrator::open_gate(&gates, "repo-q", channel.get(), &q).expect("gate opens");
        let q_id = gate_card::post(&out, &gates, channel, &q_gate)
            .await
            .expect("post the quarantine card");
        let (mut q_text, mut q_ids) = (String::new(), Vec::new());
        walk(&read(q_id).await.components, &mut q_text, &mut q_ids);
        assert!(q_text.contains("restor"), "{q_text}");

        for message in [notice_id, card_id, q_id] {
            out.delete(MessageRef { channel, message })
                .await
                .expect("delete");
        }
        println!("ok: notice + strike gate card + quarantine card read back, resume press resolved; 3 deleted");
    });
}
