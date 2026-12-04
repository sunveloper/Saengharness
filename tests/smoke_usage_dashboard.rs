//! Live smoke S8.6 (docs/smoke-checks.md, docs/claude-accounts.md#usage-dashboard):
//! `card_posts_edits_in_place_and_reads_back`: `bot::usage_board::post` sends the usage card
//! to the Discord test channel through the real `Out`; new numbers run one edit cycle
//! (`usage_board::refresh`) on the same message; both are read back from Discord; an unchanged
//! cycle skips the edit; the card is deleted and the next cycle reports `missing` (real 404).
//! With a `turn_usage` ledger (one priced row), the posted card's `Tokens` field reads back
//! equal to `usage_report::dashboard_text` (the `!tokens` totals, docs/token-usage.md).
//! A weekly-only payload (a plan without a 5h window, e.g. Ultra) edits the 5-Hour field to
//! `ไม่มี 5h limit` and keeps the weekly figure.
//!
//! The usage numbers come from a fixed payload (the usage API fetch is covered by
//! `crates/bot/tests/claude_usage.rs`). Unverified: a real client pressing Refresh. Refuses env
//! `DISCORD_CHANNEL_ID` (the hosting bot's). Run:
//! `cargo test --test all -- --ignored --exact smoke_usage_dashboard::card_posts_edits_in_place_and_reads_back`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bot::claude::usage::dashboard::{self, UsageDashboard, load_state};
use bot::claude::usage::{HttpReply, UsageFetcher, UsageHttp};
use bot::dispatch::commands::UsageBoard;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{MessageRef, Out, Twilight};
use bot::usage_board;
use common::config;
use common::redact::SharedRedactor;
use serde_json::json;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

fn dev_file() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml")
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

struct NoHttp;
impl UsageHttp for NoHttp {
    fn get(&self, _url: &str, _headers: &[(&str, String)]) -> HttpReply {
        HttpReply {
            status: 500,
            body: None,
            headers: vec![],
        }
    }
}

async fn read_back(
    client: &twilight_http::Client,
    channel: Id<ChannelMarker>,
    id: Id<MessageMarker>,
) -> (Option<String>, String, usize, Option<String>) {
    let message = client.message(channel, id).await.expect("fetch");
    let message = message.model().await.expect("decode");
    let embed = &message.embeds[0];
    (
        embed.title.clone(),
        embed.fields[0].value.clone(),
        message.components.len(),
        embed
            .fields
            .iter()
            .find(|f| f.name == "Tokens")
            .map(|f| f.value.clone()),
    )
}

const LABEL: &str = "smoke - S8.6";

/// Deletes this bot's usage cards left in the test channel by an aborted run.
async fn clear_stale_cards(client: &twilight_http::Client, channel: Id<ChannelMarker>) {
    let me = client
        .current_user()
        .await
        .expect("me")
        .model()
        .await
        .expect("me")
        .id;
    let recent = client
        .channel_messages(channel)
        .limit(50)
        .await
        .expect("history");
    for message in recent.models().await.expect("history") {
        let card =
            message.embeds.first().and_then(|e| e.title.as_deref()) == Some("USAGE DASHBOARD");
        if message.author.id == me && card {
            println!("deleting stale card {}", message.id);
            client
                .delete_message(channel, message.id)
                .await
                .expect("delete stale");
        }
    }
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn card_posts_edits_in_place_and_reads_back() {
    let dev = config::load(&dev_file(), |_| None).expect(".dev/config.toml");
    let (token, channel) = test_channel(&dev);
    let dir = tempfile::tempdir().expect("temp dir");
    let db = dir.path().join("saengharness.db");
    let open = || common::store::open(&db, &[bot::MIGRATIONS]).expect("bot store");
    // None = the plan has no 5h window (payload carries weekly only).
    let used = Arc::new(Mutex::new(Some(30_i64)));
    let clock = Arc::new(Mutex::new(1_000.0_f64));
    let (u, c) = (used.clone(), clock.clone());
    let ledger = Arc::new(bot::turn_usage::Ledger::new(open(), Default::default()));
    ledger.record(&bot::turn_usage::Row {
        ts: chrono::Local::now().timestamp(),
        channel_id: 7,
        backend: "claude".into(),
        model: Some("claude-haiku-5-5".into()),
        tokens: common::usage::cost::Tokens {
            input: 1_200,
            output: 300,
            ..Default::default()
        },
        calls: 1,
        cost_usd: Some(0.0125),
        status: "ok".into(),
        ..Default::default()
    });
    let dash = UsageDashboard::new(
        Box::new(move |_force| {
            let mut data = json!({
                "seven_day": {"utilization": 10, "resets_at": "2026-10-27T00:00:00Z"},
            });
            if let Some(used) = *u.lock().unwrap() {
                data["five_hour"] =
                    json!({"utilization": used, "resets_at": "2026-10-23T15:00:00Z"});
            }
            Ok((data, Some("max".into())))
        }),
        Arc::new(move || *c.lock().unwrap()),
    )
    .with_ledger(ledger.clone());
    let board = Arc::new(UsageBoard {
        fetcher: Arc::new(UsageFetcher::new(
            Arc::new(NoHttp),
            open(),
            Arc::new(|| 0.0),
        )),
        dash: Some(Mutex::new(dash)),
        conn: common::store::Db::new(open()),
        channel: Some(channel.get()),
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        clear_stale_cards(&client, channel).await;
        let reply = usage_board::post(&board, &out, Some(LABEL.into())).await;
        println!("post reply: {reply}");
        assert!(reply.starts_with("✅"), "{reply}");
        let state = load_state(&board.conn.conn()).expect("card saved");
        let id = Id::new(state.message_id);
        let (title, five, rows, tokens) = read_back(&client, channel, id).await;
        println!("posted: {title:?} | {five} | {tokens:?}");
        let now = chrono::Local::now();
        let expected = bot::usage_report::dashboard_text(&ledger.rows(0), now);
        assert_eq!(tokens.as_deref(), Some(expected.as_str()));
        assert!(expected.starts_with("Today  1 turns"), "{expected}");
        assert_eq!(title.as_deref(), Some("USAGE DASHBOARD"));
        assert!(five.contains("Used 30%"), "{five}");
        assert_eq!(rows, dashboard::components().len());

        let refresh = || usage_board::refresh(&board, &out, Some(LABEL.into()), false, None, None);
        assert_eq!(refresh().await, "unchanged", "same numbers as the post");
        *used.lock().unwrap() = Some(55);
        *clock.lock().unwrap() += 120.0;
        assert_eq!(refresh().await, "edited");
        let (_, five, _, _) = read_back(&client, channel, id).await;
        println!("edited in place: {five}");
        assert!(five.contains("Used 55%"), "{five}");
        assert_eq!(
            load_state(&board.conn.conn()).unwrap().message_id,
            id.get(),
            "same message"
        );

        *used.lock().unwrap() = None;
        *clock.lock().unwrap() += 120.0;
        assert_eq!(refresh().await, "edited");
        let message = client.message(channel, id).await.expect("fetch");
        let embed = message.model().await.expect("decode").embeds.remove(0);
        let field = |name: &str| {
            embed
                .fields
                .iter()
                .find(|f| f.name == name)
                .map(|f| f.value.clone())
                .unwrap_or_default()
        };
        println!(
            "weekly-only plan: {} | {} | {}",
            field("5-Hour Limit"),
            field("Weekly Limit"),
            field("Usage Limit Resets")
        );
        assert_eq!(field("5-Hour Limit"), "ไม่มี 5h limit");
        assert!(field("Weekly Limit").contains("Used 10%"));
        assert!(field("Usage Limit Resets").contains("5-Hour: ไม่มี 5h limit"));

        out.delete(MessageRef {
            channel,
            message: id,
        })
        .await
        .expect("delete");
        *used.lock().unwrap() = Some(70);
        *clock.lock().unwrap() += 120.0;
        assert_eq!(refresh().await, "missing", "deleted card = real 404");
        assert!(load_state(&board.conn.conn()).unwrap().missing_notified);
    });
}
