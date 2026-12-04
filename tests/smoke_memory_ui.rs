//! Live smoke: the `!memory pending` card through real Discord. Posts the card the bot posts to
//! the test channel, reads it back, applies an approve click through `MemoryUi::click` (the
//! router's path; a bot cannot press its own button), edits the card as the router does, reads it
//! again, then deletes it. Unverified: a real client click. Needs `.dev/config.toml` with `DISCORD_BOT_TOKEN` and the test channel; refuses env
//! `DISCORD_CHANNEL_ID` (the hosting bot's channel).
//! Run: `cargo test --test all smoke_memory_ui:: -- --ignored --nocapture` (docs/dev-scripts.md#smoke).

use std::path::Path;
use std::sync::Arc;

use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::memory_ui::{CardClick, MemoryUi, Reply};
use bot::out::{Edit, MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use memory::curated::{CuratedSettings, MARKER};
use twilight_model::channel::Message;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

const REPO: Option<&str> = Some("git:example.com/owner/smoke");

/// Token and test channel from `.dev/`, the files the test bot reads; process env is ignored
/// so the hosting bot's values never leak in.
fn discord() -> (String, Id<ChannelMarker>) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml");
    let settings = config::load(&file, |_| None).expect(".dev/config.toml: the owner copies it");
    let token = settings.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = settings.str(CHANNEL_KEY);
    let hosting = std::env::var(CHANNEL_KEY.name).unwrap_or_default();
    assert!(
        channel.trim() != hosting.trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let id: u64 = channel
        .trim()
        .parse()
        .expect("test channel id is not a number");
    (token, Id::new(id))
}

/// Stages one curated write (approval on) and returns its pending id.
fn stage(ui: &MemoryUi, fact: &str) -> String {
    ui.command(REPO, "approval on");
    let json = format!(r#"{{"target": "memory", "action": "add", "content": "{fact}"}}"#);
    let reply = ui.after_turn(&format!("ok\n{MARKER} {json}"), 1, REPO, false);
    let notice = reply.lines().last().unwrap_or_default();
    notice
        .rsplit(' ')
        .next()
        .unwrap_or_default()
        .trim_end_matches(')')
        .to_string()
}

fn button_ids(message: &Message) -> Vec<String> {
    message
        .components
        .iter()
        .flat_map(|row| match row {
            Component::ActionRow(row) => row.components.clone(),
            other => vec![other.clone()],
        })
        .filter_map(|c| match c {
            Component::Button(b) => b.custom_id,
            _ => None,
        })
        .collect()
}

fn embed_text(message: &Message) -> String {
    message
        .embeds
        .iter()
        .map(|e| {
            let fields: Vec<&str> = e.fields.iter().map(|f| f.value.as_str()).collect();
            format!(
                "{} {} {}",
                e.title.as_deref().unwrap_or_default(),
                e.description.as_deref().unwrap_or_default(),
                fields.join(" ")
            )
        })
        .collect()
}

async fn fetch(
    client: &twilight_http::Client,
    channel: Id<ChannelMarker>,
    id: Id<MessageMarker>,
) -> Message {
    client
        .message(channel, id)
        .await
        .expect("fetch card")
        .model()
        .await
        .expect("decode card")
}

#[test]
#[ignore = "live: real Discord test channel; run with --ignored"]
fn pending_card_posts_to_discord_and_approve_lands_in_the_list() {
    let (token, channel) = discord();
    let dir = tempfile::tempdir().unwrap();
    let ui = MemoryUi::open(
        &dir.path().join("saengharness.db"),
        CuratedSettings::default(),
    )
    .unwrap();
    let fact = format!("smoke fact {}", std::process::id());
    let id = stage(&ui, &fact);
    let Reply::Card(card) = ui.command(REPO, "pending") else {
        panic!("!memory pending did not answer the card");
    };

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (posted, edited, click) = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let message = out.send(channel, &card).await.expect("post card");
        let target = MessageRef { channel, message };
        let posted = fetch(&client, channel, message).await;
        let click = ui.click(&format!("saengharness:memory:ok:{id}"));
        if let Some(CardClick { card, .. }) = &click {
            let edit = Edit {
                embeds: Some(card.embeds.clone()),
                components: Some(card.components.clone()),
                ..Edit::default()
            };
            out.edit(target, &edit).await.expect("edit card");
        }
        let edited = fetch(&client, channel, message).await;
        out.delete(target).await.expect("delete card");
        (posted, edited, click)
    });

    let report = format!(
        "id {id}\nposted: {:?} {:?}\nedited: {:?} {:?}",
        embed_text(&posted),
        button_ids(&posted),
        embed_text(&edited),
        button_ids(&edited)
    );
    println!("{report}");
    assert!(
        posted.flags.is_none_or(|f| f.bits() & 64 == 0),
        "card is ephemeral"
    );
    assert!(
        embed_text(&posted).contains(&fact),
        "card misses the fact:\n{report}"
    );
    let buttons = button_ids(&posted);
    for want in [
        format!("saengharness:memory:ok:{id}"),
        format!("saengharness:memory:no:{id}"),
    ] {
        assert!(buttons.contains(&want), "card misses {want}:\n{report}");
    }
    let click = click.expect("click id not a memory card id");
    assert!(click.error.is_none(), "approve failed: {:?}", click.error);
    assert!(
        !embed_text(&edited).contains(&fact),
        "edited card still lists the fact:\n{report}"
    );
    assert!(
        !button_ids(&edited).iter().any(|b| b.ends_with(&id)),
        "edited card keeps the buttons:\n{report}"
    );
    assert!(
        ui.list_text(REPO).contains(&fact),
        "approved fact not in !memory"
    );
}
