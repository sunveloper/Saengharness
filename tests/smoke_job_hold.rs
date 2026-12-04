//! Live smoke (owner 2026-11-11): a prompt naming a job id of another repo (or one no record
//! knows) is held behind a ✅ card instead of reaching the LLM. Real `.dev/config.toml`, real
//! Discord token, real test channel: the card is posted through the real API, read back, its ✅
//! is parsed with the same parser the click uses (the ✖ next to it is the delete every bot
//! message carries), and the store's one-shot ✅ is spent.
//! Run: `cargo test --test all smoke_job_hold:: -- --ignored --nocapture`
//! ([job-hold](../docs/job-hold.md), S11.157).

use std::path::Path;
use std::sync::Arc;

use bot::job_hold;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{Out, Twilight};
use bot::session::SessionStore;
use common::config;
use common::redact::SharedRedactor;
use twilight_model::channel::message::component::Component;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

/// The job id the smoke holds (never a real job of this bot).
const HELD: &str = "269c5140";

fn snowflake(raw: &str) -> u64 {
    raw.trim().parse().expect("a snowflake in .dev/config.toml")
}

#[tokio::test]
#[ignore = "live: posts the real hold card into the Discord test channel and reads it back; run with --ignored"]
async fn the_hold_card_posts_and_its_send_button_replays_the_prompt() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let settings =
        config::load(&root.join(".dev").join("config.toml"), |_| None).expect(".dev/config.toml");
    let token = settings.str(TOKEN_KEY);
    let channel = Id::<ChannelMarker>::new(snowflake(&settings.str(CHANNEL_KEY)));
    let client = twilight_http::Client::new(token.clone());
    let out = Out::new(Arc::new(Twilight::new(token)), SharedRedactor::default());

    let prompt = format!("continue from job {HELD}");
    let message = job_hold::post(&out, channel, channel.get(), HELD, &prompt)
        .await
        .expect("post the real card");

    let posted = client
        .message(channel, message)
        .await
        .expect("read the card back")
        .model()
        .await
        .expect("decode the card");
    assert!(
        posted.content.contains(HELD),
        "the card does not name the held id: {}",
        posted.content
    );
    let ids: Vec<String> = posted
        .components
        .iter()
        .filter_map(|component| match component {
            Component::ActionRow(row) => Some(row.components.as_slice()),
            _ => None,
        })
        .flatten()
        .filter_map(|component| match component {
            Component::Button(button) => button.custom_id.clone(),
            _ => None,
        })
        .collect();
    // The card's own row is the ✅ alone; `Out` appends the ✖ every bot message carries, which
    // is the card's cancel (owner 2026-11-12, `job_hold::components`).
    assert_eq!(
        ids,
        [
            job_hold::custom_id("send", channel.get(), HELD),
            bot::out::DELETE_CUSTOM_ID.to_owned()
        ],
        "the card holds the ✅ and the ✖: {ids:?}"
    );
    for id in &ids[..1] {
        // The router's prefix is what makes the click this bot's (owner 2026-11-11, bug: the ✅
        // was acked and dropped without it).
        assert!(
            id.starts_with(bot::cards::PREFIX),
            "the card's id {id} carries no router prefix"
        );
        assert!(
            job_hold::parse(id).is_some_and(|(_, cid, job)| cid == channel.get() && job == HELD),
            "the click parser does not read {id} back"
        );
    }

    // The ✅ this click would set: one pass, then the id holds again.
    let dir = tempfile::tempdir().expect("temp dir");
    let db = common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).expect("bot.db");
    let store = SessionStore::new(dir.path(), "claude", db);
    store.hold_job(channel.get(), HELD, &prompt).expect("hold");
    assert_eq!(
        store.held_prompt(channel.get(), HELD).as_deref(),
        Some(prompt.as_str())
    );
    assert!(
        !store.take_approval(channel.get(), HELD),
        "held, not approved"
    );
    assert!(store.approve_held_job(channel.get(), HELD));
    assert!(
        store.take_approval(channel.get(), HELD),
        "the ✅ lets one run through"
    );
    assert!(!store.take_approval(channel.get(), HELD), "and only one");

    client
        .delete_message(channel, message)
        .await
        .expect("delete the smoke card");
    println!("ok: the hold card posted, the ✅ parsed back next to the ✖, the ✅ spent once");
}
