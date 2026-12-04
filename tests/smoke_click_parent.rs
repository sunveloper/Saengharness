//! Live smoke S9.26 (docs/smoke-checks.md, docs/router.md): the real test channel object read
//! from Discord (`GET /channels/{id}`) carries its category as `parent_id`; a component click
//! built around that object reads `parent == None`, so the explorer resolves the backend of the
//! clicked channel, not of the category.
//!
//! Unverified: a real client click (the gateway payload is built from the fetched channel).
//! Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_click_parent:: -- --ignored --nocapture`.

use std::path::Path;

use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::router::Click;
use common::config;
use serde_json::json;
use twilight_model::application::interaction::Interaction as Gateway;
use twilight_model::id::Id;

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn a_text_channel_click_ignores_the_category_parent() {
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
    let channel: u64 = channel.trim().parse().expect("test channel id");
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let client = twilight_http::Client::new(token);
        let fetched = client
            .channel(Id::new(channel))
            .await
            .expect("GET /channels/{id}")
            .model()
            .await
            .expect("a channel");
        assert!(
            !fetched.kind.is_thread() && fetched.parent_id.is_some(),
            "test channel must be a text channel inside a category: kind={:?} parent={:?}",
            fetched.kind,
            fetched.parent_id
        );
        let raw: Gateway = serde_json::from_value(json!({
            "application_id": "1",
            "authorizing_integration_owners": {},
            "channel": serde_json::to_value(&fetched).expect("channel json"),
            "channel_id": channel.to_string(),
            "data": {"custom_id": "saengharness:explorer:open", "component_type": 2},
            "id": "2",
            "token": "token",
            "type": 3,
            "version": 1,
        }))
        .expect("a gateway interaction");
        let click = Click::from_interaction(&raw).expect("a component click");
        assert_eq!(
            (click.channel, click.parent),
            (Some(Id::new(channel)), None)
        );
        println!(
            "S9.26 ok: channel={channel} category={:?} parent=None",
            fetched.parent_id.map(Id::get)
        );
    });
}
