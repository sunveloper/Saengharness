//! Live smoke S9.47 (docs/smoke-checks.md, docs/out.md#edit-queue-outedit_queuers): owner
//! 2026-11-01 gate A+B+C on the real Discord test channel.
//! 1. Five progress cards get a queued tick each, then a dashboard-style `queue_edit_urgent`:
//!    the urgent message's `edited_timestamp` is earlier than every tick's (A).
//! 2. The dashboard posted, then its 🤖 select clicked (synthetic click, the gateway's shape):
//!    the backend message reads back the picked backend (C, no `channel_message` lookups).
//!
//! All messages deleted.
//!
//! Unverified: a real client click (the interaction token is fake, so the defer fails with a
//! warning); B (tick stretch) is a pure function, unit-tested in `live_progress_cards.rs`.
//! Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_edit_priority:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bot::dashboard::{Dashboard, KIND, Panel};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{Edit, Interaction, Message, MessageRef, Out, Twilight};
use bot::router::Click;
use common::config;
use common::redact::SharedRedactor;
use twilight_model::id::Id;

fn text(content: &str) -> Edit {
    Edit {
        content: Some(content.to_owned()),
        ..Edit::default()
    }
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn urgent_edits_land_first_and_a_select_repaints_without_lookups() {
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
    let tmp = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let client = twilight_http::Client::new(token);

        // 1. Priority: five ticks queued first, the urgent edit last.
        let mut cards = Vec::new();
        for n in 0..6 {
            let posted = Message {
                content: format!("S9.47 card {n}"),
                ..Message::default()
            };
            let message = out.send(channel, &posted).await.expect("post card");
            cards.push(MessageRef { channel, message });
        }
        for (n, card) in cards[..5].iter().enumerate() {
            queue.queue_edit(*card, text(&format!("S9.47 tick {n}")));
        }
        queue.queue_edit_urgent(cards[5], text("S9.47 dashboard"));
        assert!(queue.drain(Some(std::time::Duration::from_secs(30))).await);
        let mut edited = Vec::new();
        for card in &cards {
            let m = client
                .message(channel, card.message)
                .await
                .expect("fetch card")
                .model()
                .await
                .expect("decode card");
            let at = m.edited_timestamp.expect("card edited").as_micros();
            edited.push((m.content, at));
        }
        println!("edited (content, micros): {edited:?}");
        let urgent = edited[5].1;
        assert_eq!(edited[5].0, "S9.47 dashboard");
        for (content, at) in &edited[..5] {
            assert!(urgent < *at, "the urgent edit landed after `{content}`");
        }

        // 2. The 🤖 select repaints the backend message without lookups.
        let backend = Arc::new(Mutex::new("agy".to_owned()));
        let (read, write) = (backend.clone(), backend.clone());
        let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
        let dashboard = Dashboard::new(
            queue.clone(),
            conn,
            channel,
            Panel {
                host: "smoke-s9-47".to_owned(),
                help: String::new(),
                backend: Box::new(move || read.lock().unwrap().clone()),
                set_backend: Box::new(move |value| {
                    *write.lock().unwrap() = value.to_owned();
                    true
                }),
                restart: Box::new(|| {}),
                models: None,
            },
        );
        dashboard.update().await;
        let id = dashboard.backend_message().expect("backend message posted");
        let picked = Click {
            custom_id: format!("saengharness:{KIND}:backend"),
            user: None,
            channel: Some(channel),
            parent: None,
            interaction: Interaction {
                application_id: Id::new(1),
                id: Id::new(2),
                token: "smoke-token-no-such-interaction".to_owned(),
                message: Some(MessageRef {
                    channel,
                    message: id,
                }),
                acknowledged: false,
            },
            components: Vec::new(),
            v2: false,
            values: vec!["claude".to_owned()],
        };
        let clicked = Instant::now();
        dashboard.click(picked).await;
        assert!(queue.drain(Some(std::time::Duration::from_secs(30))).await);
        let shown = bot::thread_naming::label("claude").to_owned();
        let m = client
            .message(channel, id)
            .await
            .expect("fetch backend message")
            .model()
            .await
            .expect("decode backend message");
        let status = m
            .embeds
            .first()
            .and_then(|e| e.description.clone())
            .unwrap_or_default();
        println!(
            "backend message after the pick ({} ms): {status}",
            clicked.elapsed().as_millis()
        );
        assert!(status.contains(&format!("`{shown}`")), "{status}");

        for message in [dashboard.message(), dashboard.backend_message()]
            .into_iter()
            .flatten()
            .chain(cards.iter().map(|c| c.message))
        {
            if let Err(error) = out.delete(MessageRef { channel, message }).await {
                println!("cleanup: {message} not deleted: {error}");
            }
        }
    });
    println!("S9.47 ok in {:.1} s", started.elapsed().as_secs_f64());
}
