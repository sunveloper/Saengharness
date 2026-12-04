//! Live smoke S11.21 (docs/smoke-checks.md, docs/progress.md): a harness turn whose stdout so
//! far holds only a `usage` event (its first event) renders `Thinking…` in the ⏳ card's code
//! block, not two blank lines (owner, 2026-10-29). The tail is parsed with the real
//! `live_progress::activity(Parser::Harness)` from a file, the card is posted to the Discord
//! test channel, read back (description + token field) and deleted.
//!
//! Unverified: the 1 s live edit cycle in a real client (the card renderer is the same call).
//! Needs `.dev/config.toml` with `DISCORD_BOT_TOKEN` + the test channel; refuses env
//! `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_progress_blank:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::live_progress::{Parser, activity, progress_embed};
use bot::out::{Message, MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::id::Id;

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn a_usage_only_harness_tail_posts_thinking_not_a_blank_block() {
    let started = Instant::now();
    let dev = config::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml: the owner copies it");
    let token = dev.str(TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);

    let tmp = tempfile::tempdir().unwrap();
    let stdout = tmp.path().join(".job_j.stdout");
    std::fs::write(
        &stdout,
        "{\"type\":\"usage\",\"input\":1200,\"output\":0,\"cacheHit\":0}\n",
    )
    .unwrap();
    let found = activity(Some(Parser::Harness), Some(&stdout)).expect("usage parses");
    assert!(found.lines.is_empty(), "a usage-only tail has no lines");
    let card = progress_embed(
        &bot::jobs::summary::Summary {
            job_id: "smoke-blank".into(),
            ..Default::default()
        },
        Some(&found),
        None,
        &[],
    );
    let body = card.description.clone().unwrap_or_default();
    assert_eq!(body, "```\nกำลังคิด…\n```");

    let read = tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let sent = out
            .send(
                channel,
                &Message {
                    embeds: vec![card],
                    ..Message::default()
                },
            )
            .await
            .expect("post card");
        let back = twilight_http::Client::new(token)
            .message(channel, sent)
            .await
            .expect("read back")
            .model()
            .await
            .expect("decode");
        out.delete(MessageRef {
            channel,
            message: sent,
        })
        .await
        .expect("delete card");
        back.embeds[0].clone()
    });
    println!(
        "read back: {:?} / fields {:?}",
        read.description, read.fields
    );
    assert_eq!(read.description.as_deref(), Some(body.as_str()));
    assert!(
        read.fields.iter().any(|f| f
            .value
            .contains("⬆️🔥 `1.2k` · ⬆️💾 —\n⬇️🔥 `\u{a0}\u{a0}\u{a0}0`")),
        "{:?}",
        read.fields
    );
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}
