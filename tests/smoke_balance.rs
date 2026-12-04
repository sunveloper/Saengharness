//! Live smoke S5.6 (docs/smoke-checks.md, docs/dispatch.md Balance + Peak gate):
//! - `!balance`: `bot::balance::Balance` on the real `ReqwestUsageHttp` GETs
//!   `https://api.deepseek.com/user/balance` with `DEEPSEEK_API_KEY` (env, else
//!   `.dev/config.toml`; presence-checked, never printed) and must render a report (not the
//!   no-key / failed text); a second call inside 60 s is the cached one.
//! - The report, the peak question and the cancel text go to the test channel through the real
//!   delivery path, are read back losslessly and deleted.
//!
//! Unverified: the owner typing `!ok` in a real client (the reply match, swallow and timeout are
//! unit-tested in `crates/bot/tests/peak_gate.rs` and `commands.rs`). Refuses env
//! `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_balance:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use bot::balance::{self, Balance};
use bot::claude::usage::{ReqwestUsageHttp, UsageFetcher};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{MessageRef, Out, Twilight, send_job_result};
use bot::peak;
use bot::profiles;
use chrono::{TimeZone, Utc};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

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

/// Posts each text to the test channel, reads it back, deletes it; asserts a lossless round trip.
fn post_to_discord(dev: &config::Settings, texts: &[String]) {
    let (token, channel) = test_channel(dev);
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let client = twilight_http::Client::new(token);
        for text in texts {
            let delivery = send_job_result(&queue, channel, text, None, None, None).await;
            assert!(
                delivery.error.is_none() && !delivery.ids.is_empty(),
                "{:?}",
                delivery.error
            );
            let mut read = Vec::new();
            for id in &delivery.ids {
                let message = client.message(channel, *id).await.expect("fetch reply");
                read.push(message.model().await.expect("decode reply").content);
            }
            for &message in &delivery.ids {
                out.delete(MessageRef { channel, message })
                    .await
                    .expect("delete reply");
            }
            println!("posted {} chunk(s), read back {read:?}", delivery.ids.len());
            assert_eq!(read, delivery.chunks);
        }
    });
}

#[test]
#[ignore = "live: real DeepSeek balance API + Discord test channel; run with --ignored"]
fn balance_reports_the_real_deepseek_account_and_posts_it() {
    let dev = dev_settings();
    let key = crate::dev_keys::deepseek_key();
    assert!(!key.trim().is_empty(), "DEEPSEEK_API_KEY missing");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let http = Arc::new(ReqwestUsageHttp {
        client: reqwest::Client::new(),
        rt: rt.handle().clone(),
        deadline: bot::claude::usage::HTTP_DEADLINE,
    });
    let source = Balance::new(http, key, UsageFetcher::monotonic());
    let started = Instant::now();
    let report = source.report();
    println!("balance in {} ms: {report}", started.elapsed().as_millis());
    assert_ne!(report, balance::no_key_text());
    assert_ne!(report, balance::failed_text());
    assert!(
        report.contains("Topped-up balance") || report.contains("รวมทั้งหมด"),
        "{report}"
    );
    let started = Instant::now();
    assert_eq!(source.report(), report);
    assert!(started.elapsed().as_millis() < 50, "second call is cached");
    // The peak texts of a provider with the hours boot fills for DeepSeek (M10.7), Monday 09:00 ICT.
    let text = format!(
        "[provider_deepseek]
base_url = \"{}\"
{}",
        profiles::DEEPSEEK_BASE_URL,
        ["mon", "tue", "wed", "thu", "fri"]
            .map(|d| format!(
                "peak_{d} = \"{}\"
",
                profiles::DEEPSEEK_PEAK
            ))
            .concat()
    );
    let deepseek = common::config::profiles::parse(Path::new("config.toml"), &text)
        .unwrap()
        .providers
        .remove(0);
    let monday_9 = Utc.with_ymd_and_hms(2026, 10, 19, 2, 0, 0).unwrap();
    assert!(peak::in_peak(&deepseek, monday_9));
    post_to_discord(
        &dev,
        &[
            report,
            peak::ask_text(&deepseek, monday_9, peak::TIMEOUT),
            peak::cancel_text(&deepseek, monday_9),
        ],
    );
}
