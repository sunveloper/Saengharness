//! Live smoke S11.24 (docs/smoke-checks.md, docs/progress.md job field): the ⏳ card's meter
//! on a harness cc turn (owner, 2026-10-30). A real `cc_api` endpoint on loopback with the real
//! Claude account and a `UsageFetcher` (`Api::with_usage`, as wiring builds it) answers one turn;
//! its `anthropic-ratelimit-unified-*` headers must land in the usage cache. A `job_renderer` with
//! a `CardMeter` (real price table, a thread total, the 5h/7d read from that cache) renders the
//! card from a harness `usage` tail; the card is posted to the Discord test channel, read back
//! and deleted. Asserts the read-back `⏳ Job` field (owner 2026-11-03: laid out like the job
//! summary card) holds the cache write, the `⚡ <n> tok/s` rate of the turn's own clock (owner
//! 2026-11-21, item 3), `💵 $turn · Σ $thread` and the `⏳ 5h` bar line (`limit_bar`, owner
//! 2026-11-03: 1-14% = 1 cell, +1 per 10% from 15, 95%+ = 10 cells). A second card, from a
//! provider that sends no cache-write counter (owner 2026-11-21, item 7), must read back
//! `⬆️💾 —` instead of hiding that part.
//!
//! Unverified: `Backends::card_meter` picking the thread's cc account inside a live bot (covered by
//! `backends::harness_cc_card_meter_prices_by_model_id_with_thread_total_and_usage`).
//! Spends one real subscription turn (haiku). Needs `.dev/config.toml` with `DISCORD_BOT_TOKEN`
//! and the test channel; refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_card_meter:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::cc_api::{self, Api};
use bot::claude::usage::{UsageFetcher, UsageHttp, oauth_token};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::live_progress::{CardCost, CardMeter, Parser, job_renderer};
use bot::out::{Message, MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use common::usage::cost::{Tokens, cost_usd};
use common::usage::pricing::PricingMap;
use serde_json::json;
use twilight_model::id::Id;

/// The card never fetches usage; only the cc endpoint's headers fill the cache.
struct NoHttp;

impl UsageHttp for NoHttp {
    fn get(&self, url: &str, _: &[(&str, String)]) -> bot::claude::usage::HttpReply {
        panic!("unexpected usage fetch: {url}")
    }
}

#[test]
#[ignore = "live: a real Claude subscription turn + the Discord test channel"]
fn a_cc_turn_card_shows_turn_cost_thread_total_and_account_usage() {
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
    let dir = crate::smoke_cc_api::live_account_dir();
    let fetcher = Arc::new(UsageFetcher::new(
        Arc::new(NoHttp),
        common::store::open(&tmp.path().join("u.db"), &[bot::MIGRATIONS]).unwrap(),
        UsageFetcher::monotonic(),
    ));
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let api = Api::new(
            Arc::new(crate::smoke_cc_api::FixedDir(dir.clone())),
            port,
            reqwest::Client::new(),
        )
        .with_usage(fetcher.clone());
        tokio::spawn(async move {
            // silent-ok: serves until the test process exits
            let _ = axum::serve(listener, cc_api::routes(Arc::new(api))).await;
        });
        let response = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .build()
            .unwrap()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .json(&json!({"model": "claude-haiku-5-5", "max_tokens": 8,
                "messages": [{"role": "user", "content": "Reply OK."}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "cc turn refused");
        response.bytes().await.unwrap();
    });
    let oauth = oauth_token(&dir).expect("account token");
    let cached = fetcher.last_known(&oauth).0.expect("headers recorded");
    println!("usage cache from the headers: {cached}");
    let limits = bot::claude::usage::limits(&cached).expect("a usage window");
    // A plan without a 5h window (Ultra) shows the weekly bar instead.
    let line = match (limits.five_hour, limits.seven_day) {
        (Some(five), _) => format!("⏳ 5h {} {five}%", bot::jobs::summary::limit_bar(five)),
        (None, Some(week)) => format!("📅 7d {} {week}%", bot::jobs::summary::limit_bar(week)),
        (None, None) => unreachable!("limits() is None without both windows"),
    };

    let prices = PricingMap::embedded().price("claude-opus-5-5").unwrap();
    let cost: Arc<CardCost> = Arc::new(move |u| {
        Some(cost_usd(
            &Tokens {
                input: u.input,
                output: u.output,
                cache_read: u.cache_read,
                cache_write_5m: u.cache_write,
                ..Tokens::default()
            },
            &prices,
        ))
    });
    let fetched = fetcher.clone();
    let meter = CardMeter {
        cost,
        thread_before: 2.0,
        usage: Arc::new(move || bot::claude::usage::limits(&fetched.last_known(&oauth).0?)),
    };
    let head = bot::jobs::summary::Summary {
        job_id: "smoke-meter".into(),
        backend: "anvil".into(),
        ..Default::default()
    };
    // Post one card and read its job field back: the only Discord round trip in this smoke.
    let read_back = |card: twilight_model::channel::message::Embed| -> String {
        rt.block_on(async {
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
            let back = twilight_http::Client::new(token.clone())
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
            back.embeds[0]
                .fields
                .last()
                .expect("job field")
                .value
                .clone()
        })
    };
    let stdout = tmp.path().join(".job_j.stdout");
    std::fs::write(
        &stdout,
        "{\"type\":\"usage\",\"input\":300000,\"output\":2000,\"cacheHit\":250000,\"cacheWrite\":40000}\n",
    )
    .unwrap();
    let mut render = job_renderer(
        head.clone(),
        Some(Parser::Harness),
        Some(stdout),
        Vec::new,
        Some(meter),
    );
    // 5 s of the turn's own clock, 2000 output tokens: the `⚡` line divides one by the other,
    // the same clock the `⏱️` head shows (owner 2026-11-21, item 3).
    let field = read_back(render(5.0, ""));
    println!("read back job field: {field:?}");
    // opus-5-5: 10k in x $4 + 2k out x $20 + 250k read x $0.2 + 40k write x $5 per 1M = $0.33.
    // token figures are code spans padded with no-break spaces (owner 2026-11-06 layout)
    let unpadded = field.replace('\u{a0}', "");
    assert!(unpadded.contains("⬆️💾 `40.0k`"), "{field}");
    assert!(field.contains("⚡ 400.0 tok/s"), "{field}");
    assert!(field.contains("💵 $0.3300 · Σ $2.33"), "{field}");
    assert!(field.contains(&line), "{field}");
    // Item 7: a hosted provider (DeepSeek / GLM / Grok / llama.cpp) sends no cache-write counter
    // at all; the card says `—` there, so the missing part never reads as a broken card.
    let hosted = tmp.path().join(".job_j2.stdout");
    std::fs::write(
        &hosted,
        "{\"type\":\"usage\",\"input\":300000,\"output\":2000,\"cacheHit\":250000}\n",
    )
    .unwrap();
    let mut render = job_renderer(head, Some(Parser::Harness), Some(hosted), Vec::new, None);
    let plain = read_back(render(4.0, ""));
    println!("read back hosted job field: {plain:?}");
    assert!(plain.contains("⬆️💾 —"), "{plain}");
    assert!(plain.contains("⚡ 500.0 tok/s"), "{plain}");
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}
