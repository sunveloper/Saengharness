//! Live smoke S11.193 (owner 2026-11-19, [grok](../docs/grok.md#usage-bar-owner-2026-11-19)):
//! the Grok (Subscription) `📅 7d` bar with its reset. The real `/grok/v1/usage` route on the
//! owner's Grok CLI login (`~/.grok/auth.json`, refreshed and written back if near expiry) asks
//! the real proxy's `GET /v1/billing?format=credits`; `grok_api::fetch_weekly` must read a weekly
//! percent and a future reset. The summary card built from those `Limits` draws `📅 7d … · ↻ <left>`
//! and no `⏳ 5h` / `🗓 1m`; it is posted to the Discord test channel, read back and deleted.
//! Spends nothing (a billing read, no turn). Unverified: a live bot job's card (the same
//! `grok_limits` -> `meter_lines` path, unit-tested in `backends::a_grok_thread_draws_...`).
//! Run: `cargo test --test all smoke_grok_usage:: -- --ignored --nocapture`.

use std::sync::Arc;

use bot::grok_api::{self, Api};
use bot::jobs::summary::{Summary, summary_embed};
use bot::out::{Message, MessageRef, Out, Twilight};
use common::redact::SharedRedactor;

#[tokio::test]
#[ignore = "live: the real Grok billing read + Discord test channel; run with --ignored"]
async fn the_grok_weekly_bar_reads_the_real_billing_and_posts_with_its_reset() {
    let home = std::env::home_dir().expect("a home dir");
    let auth = grok_api::auth_path(&home);
    assert!(auth.exists(), "no Grok CLI login at {}", auth.display());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = grok_api::routes(Arc::new(Api::new(
        port,
        reqwest::Client::new(),
        auth,
        "1.0.88",
    )));
    tokio::spawn(async move {
        // silent-ok: the smoke server dies with the test runtime
        let _ = axum::serve(listener, app).await;
    });

    let started = std::time::Instant::now();
    let weekly = grok_api::fetch_weekly(&format!("http://127.0.0.1:{port}/grok/v1"))
        .await
        .expect("the billing answer has a weekly window");
    println!("weekly: {weekly:?} in {:?}", started.elapsed());
    let now = chrono::Utc::now().timestamp();
    assert!((0..=100).contains(&weekly.percent));
    let reset = weekly.reset.expect("a reset time");
    assert!(
        reset > now && reset <= now + 7 * 86_400 + 60,
        "reset within the week: {reset}"
    );

    let summary = Summary {
        job_id: "smoke-s11-193".into(),
        backend: "anvil".into(),
        model: Some("Grok (Subscription) · Grok 4.7".into()),
        limits: Some(bot::claude::usage::Limits {
            seven_day: Some(weekly.percent),
            resets: bot::claude::usage::Resets {
                seven_day: weekly.reset,
                ..Default::default()
            },
            ..Default::default()
        }),
        ..Default::default()
    };
    let card = summary_embed(&summary);
    let body = card.description.clone().unwrap_or_default();
    let line = body
        .lines()
        .find(|l| l.starts_with("📅 7d "))
        .unwrap_or_else(|| panic!("no 7d bar:\n{body}"));
    assert!(line.contains(" · ↻ "), "no reset on {line:?}");
    assert!(!body.contains("⏳ 5h") && !body.contains("🗓 1m"), "{body}");
    println!("bar: {line}");

    let dev = crate::smoke_harness_providers::dev_settings();
    let (token, channel) = crate::smoke_harness_providers::test_channel(&dev);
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
    let read = back.embeds[0].description.clone().unwrap_or_default();
    assert!(read.contains(line), "read back lacks {line:?}:\n{read}");
    println!("read back ok");
}
