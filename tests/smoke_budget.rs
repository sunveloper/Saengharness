//! Live smoke S7.6 (docs/smoke-checks.md, docs/budget.md): a per-thread token cap trips on the
//! billed tokens of a recorded real claude turn (`tests/fixtures/claude/stream_tool_use.jsonl`,
//! 20,486 billed: input + output + cache writes, cache reads free) and the budget gate notice
//! reaches the Discord test channel: the refusal text through `Out::send` and the
//! `kind: "budget"` gate card through `gate_card::post`, both read back (cap tag, spent / cap,
//! both options, one button each, not ephemeral). Pressing the raise button
//! (`gate_card::press`, what the router runs for the click) lifts the cap through the gate
//! answer hook and the next check lets the turn run. Every posted message is deleted after.
//!
//! Unverified: a real client click (the press is synthetic) and a live CLI turn (the usage is the
//! recorded one; `Backends::run` refusing without a spawn is covered by `crates/bot/tests/backends.rs`).
//! Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all -- --ignored --exact smoke_budget::a_capped_thread_posts_its_budget_gate_in_discord`.

use std::path::Path;
use std::sync::Arc;

use bot::budget::{self, Budget, KIND, raise_option, stop_option};
use bot::gate::{GateStore, MARKER};
use bot::gate_card::{self, Pressed};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{Message, MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::channel::message::{Component, MessageFlags};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

const REPO: &str = "git:github.com/sunveloper/budget-smoke";
const CAP: i64 = 20_000;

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
fn a_capped_thread_posts_its_budget_gate_in_discord() {
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let tmp = tempfile::tempdir().unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let gates = GateStore::new(db());
    let budget = Arc::new(Budget::new(db(), CAP));
    budget.attach(&gates);
    let thread = channel.get();

    // The recorded real turn's usage, billed the way `Backends::run` bills a claude turn.
    let stdout = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude/stream_tool_use.jsonl"),
    )
    .unwrap();
    let usage = bot::claude::stream::parse_claude_result(&stdout, "")
        .usage
        .expect("fixture result carries usage");
    let billed = budget::billed_tokens(&usage);
    assert_eq!(billed, 20_486);
    assert_eq!(budget.check(thread), None, "under the cap the turn runs");
    budget.account(thread, billed);
    let refusal = budget.check(thread).expect("the cap trips");
    assert!(budget::is_budget_refusal(&refusal) && refusal.contains(MARKER));
    let (notice, gate) = gates.apply_markers(&refusal, REPO, thread);
    let gate = gate.expect("budget gate opened");
    assert_eq!(gate.kind, KIND);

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
            .expect("post the budget gate card");

        let posted = read(notice_id).await;
        assert!(not_ephemeral(posted.flags));
        assert!(
            posted.content.contains(budget::REFUSAL_TAG),
            "{}",
            posted.content
        );
        assert!(
            posted.content.contains("20,486 / 20,000"),
            "{}",
            posted.content
        );
        assert!(!posted.content.contains(MARKER), "{}", posted.content);
        let card = read(card_id).await;
        assert!(not_ephemeral(card.flags));
        let (mut text, mut ids) = (String::new(), Vec::new());
        walk(&card.components, &mut text, &mut ids);
        assert!(text.contains("20,486") && text.contains("20,000"), "{text}");
        assert!(
            text.contains(raise_option()) && text.contains(stop_option()),
            "{text}"
        );
        assert_eq!(ids.len(), 2, "buttons {ids:?}");

        let Pressed::Turn { gate, .. } = gate_card::press(&gates, &ids[0]) else {
            panic!("press did not resolve");
        };
        assert_eq!(gate.answer.as_deref(), Some(raise_option()));
        assert_eq!(budget.cap_for(thread), 2 * CAP, "raise lifts the cap");
        assert_eq!(budget.check(thread), None, "the next turn runs");
        gate_card::repaint(&out, &gate).await;

        for message in [notice_id, card_id] {
            out.delete(MessageRef { channel, message })
                .await
                .expect("delete");
        }
        println!(
            "ok: cap {CAP} tripped at {billed}, notice + card read back, raised to {}; 2 deleted",
            2 * CAP
        );
    });
}
