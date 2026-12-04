//! Live smoke S11.100 (docs/smoke-checks.md, docs/out.md): owner 2026-11-01: a `notify` message
//! sent through the real `Out` to the Discord test channel starts with `<@owner>`, and
//! `allowed_mentions` limits pings to that one user. The "owner" is the test bot's own user (so
//! the real owner is never pinged); the text also holds `@everyone` and `<@{other}>`.
//! Read back: content starts with the mention, `mentions` is exactly [owner], `mention_everyone`
//! is false. A second, unflagged message with the same text carries no leading mention.
//!
//! Unverified: the push notification itself (a real client). Refuses env `DISCORD_CHANNEL_ID`.
//! Run: `cargo test --test all smoke_owner_mention:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{Message, MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::id::Id;

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn a_notify_message_mentions_only_the_owner_in_the_real_test_channel() {
    let started = Instant::now();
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
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let client = twilight_http::Client::new(token.clone());
        let me = client
            .current_user()
            .await
            .expect("current user")
            .model()
            .await
            .expect("decode user")
            .id;
        let out = Out::new(Arc::new(Twilight::new(token)), SharedRedactor::default())
            .with_owner(Some(me));
        let other = if me.get() == 1 { 2 } else { 1 };
        let body = format!("S11.100 answer @everyone <@{other}>");
        let flagged = Message {
            content: body.clone(),
            notify: true,
            ..Message::default()
        };
        let plain = Message {
            content: body.clone(),
            ..Message::default()
        };
        let a = out.send(channel, &flagged).await.expect("send flagged");
        let b = out.send(channel, &plain).await.expect("send plain");
        let mut seen = Vec::new();
        for id in [a, b] {
            let m = client
                .message(channel, id)
                .await
                .expect("fetch")
                .model()
                .await
                .expect("decode");
            out.delete(MessageRef {
                channel,
                message: id,
            })
            .await
            .expect("delete");
            seen.push(m);
        }
        let want = format!("<@{me}> {body}");
        assert_eq!(seen[0].content, want);
        let users: Vec<_> = seen[0].mentions.iter().map(|m| m.id).collect();
        assert_eq!(users, vec![me], "only the owner is mentioned");
        assert!(!seen[0].mention_everyone, "@everyone must not ping");
        assert_eq!(seen[1].content, body);
        assert!(seen[1].mentions.is_empty(), "{:?}", seen[1].mentions);
        assert!(!seen[1].mention_everyone);
    });
    println!("S11.100 ok in {:.1} s", started.elapsed().as_secs_f64());
}

/// Live smoke S11.110 (owner 2026-11-02 gate B; 2026-11-03 lone ping): a turn that opens a gate
/// pings once, last. The summary card + answer (`send_job_result`), the gate card
/// (`gate_card::post_or_notice`, real bot.db) and `Out::ping` go to the Discord test channel;
/// read back: the first three mention nobody, the last is a bare `<@owner>` mentioning [owner]. "Owner" = the test bot's own user. Unverified: a real client's
/// notification count.
#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn a_gate_turn_pings_the_owner_once_on_the_answer() {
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
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let tmp = tempfile::tempdir().unwrap();
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let store = bot::gate::GateStore::new(conn);
    let gate = store
        .open(
            "path:smoke-s11-110",
            channel.get(),
            "S11.110 which?",
            &["A".to_owned(), "B".to_owned()],
            "smoke",
            "",
        )
        .unwrap();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let client = twilight_http::Client::new(token.clone());
        let me = client
            .current_user()
            .await
            .expect("current user")
            .model()
            .await
            .expect("decode user")
            .id;
        let out = Out::new(Arc::new(Twilight::new(token)), SharedRedactor::default())
            .with_owner(Some(me));
        let queue = bot::out::edit_queue::EditQueue::new(out.clone(), Default::default());
        // Owner 2026-11-03: the summary card and the answer ping nobody; the job ends with one
        // lone `<@owner>` message after the gate card (`Out::ping`).
        let summary = bot::jobs::summary::summary_embed(&bot::jobs::summary::Summary {
            job_id: "s11-110".into(),
            backend: "anvil".into(),
            ..Default::default()
        });
        let delivery =
            bot::out::send_job_result(&queue, channel, "S11.110 answer", None, None, Some(summary))
                .await;
        assert!(delivery.error.is_none(), "{:?}", delivery.error);
        bot::gate_card::post_or_notice(&out, &store, channel, &gate).await;
        let ping = out.ping(channel).await.expect("ping").expect("owner set");
        let card = store
            .get_open("path:smoke-s11-110", channel.get())
            .and_then(|g| g.message_id)
            .expect("card message id");
        let (summary, answer) = (delivery.ids[0], delivery.ids[1]);
        let mut seen = Vec::new();
        for id in [summary, answer, Id::new(card), ping] {
            let m = client
                .message(channel, id)
                .await
                .expect("fetch")
                .model()
                .await
                .expect("decode");
            out.delete(MessageRef {
                channel,
                message: id,
            })
            .await
            .expect("delete");
            seen.push(m);
        }
        for m in &seen[..3] {
            assert!(m.mentions.is_empty(), "pinged early: {:?}", m.mentions);
            let text = serde_json::to_string(m).unwrap();
            assert!(!text.contains(&format!("<@{me}>")), "{text}");
        }
        let users: Vec<_> = seen[3].mentions.iter().map(|m| m.id).collect();
        assert_eq!(users, vec![me], "the lone last message pings the owner");
        assert_eq!(seen[3].content, format!("<@{me}>"));
        assert!(seen[3].embeds.is_empty() && seen[3].components.is_empty());
    });
    println!("S11.110 ok in {:.1} s", started.elapsed().as_secs_f64());
}
