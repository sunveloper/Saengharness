//! Live smoke S9.48 (docs/smoke-checks.md, docs/out.md#log-lines): owner 2026-11-01 edit-queue
//! metrics on the real Discord test channel. Four cards posted; three get a plain edit (one
//! coalesced twice), one an urgent edit, through `Timing::default()` (real 250 ms spacing);
//! `EditQueue::stats_loop` (period 3 s) logs INFO `edit-queue: stats` with `queued=5`,
//! `coalesced=1`, `urgent=1`, `plain=3` and the per-lane waits, read from a captured subscriber.
//! All cards deleted.
//!
//! Unverified: the installed bot's own 60 s line (`lifecycle::EDIT_STATS_EVERY`) in its log
//! file; check it after the next install with
//! `grep "edit-queue: stats" %LOCALAPPDATA%/Saengharness/logs/saengharness.log`.
//! Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_edit_stats:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{Edit, Message, MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id as SpanId, Record};
use tracing::{Event, Metadata, Subscriber};
use twilight_model::id::Id;

/// Every event, as `message name=value ...`.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<String>>>);

struct Line(String);

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        match field.name() {
            "message" => self.0.insert_str(0, &format!("{value:?}")),
            name => self.0 += &format!(" {name}={value:?}"),
        }
    }
}

impl Subscriber for Logs {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &Attributes<'_>) -> SpanId {
        SpanId::from_u64(1)
    }
    fn record(&self, _: &SpanId, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &SpanId, _: &SpanId) {}
    fn event(&self, event: &Event<'_>) {
        let mut line = Line(String::new());
        event.record(&mut line);
        self.0
            .lock()
            .unwrap()
            .push(format!("{} {}", event.metadata().level(), line.0));
    }
    fn enter(&self, _: &SpanId) {}
    fn exit(&self, _: &SpanId) {}
}

fn text(content: &str) -> Edit {
    Edit {
        content: Some(content.to_owned()),
        ..Edit::default()
    }
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn the_stats_line_counts_real_edits_per_lane() {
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
    let logs = Logs::default();
    // Current-thread runtime: the spawned stats loop logs on this thread, into `logs`.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tracing::subscriber::with_default(logs.clone(), || {
        rt.block_on(async {
            let out = Out::new(Arc::new(Twilight::new(token)), SharedRedactor::default());
            let queue = EditQueue::new(out.clone(), Timing::default());
            let mut cards = Vec::new();
            for n in 0..4 {
                let posted = Message {
                    content: format!("S9.48 card {n}"),
                    ..Message::default()
                };
                let message = out.send(channel, &posted).await.expect("post card");
                cards.push(MessageRef { channel, message });
            }
            tokio::spawn(queue.clone().stats_loop(Duration::from_secs(3)));
            queue.queue_edit(cards[0], text("S9.48 tick a"));
            queue.queue_edit(cards[0], text("S9.48 tick a2"));
            queue.queue_edit(cards[1], text("S9.48 tick b"));
            queue.queue_edit(cards[2], text("S9.48 tick c"));
            queue.queue_edit_urgent(cards[3], text("S9.48 dashboard"));
            assert!(queue.drain(Some(Duration::from_secs(30))).await);
            tokio::time::sleep(Duration::from_secs(4)).await;
            for card in &cards {
                if let Err(error) = out.delete(*card).await {
                    println!("cleanup: {} not deleted: {error}", card.message);
                }
            }
        })
    });
    let all = logs.0.lock().unwrap().clone();
    let line = all
        .iter()
        .find(|l| l.contains("edit-queue: stats"))
        .unwrap_or_else(|| panic!("no stats line in {all:#?}"))
        .clone();
    println!("{line}");
    assert!(line.starts_with("INFO "), "{line}");
    for field in [
        "queued=5",
        "coalesced=1",
        "urgent=1 ",
        "plain=3 ",
        "depth_max=4",
    ] {
        assert!(line.contains(field), "{field} missing: {line}");
    }
    println!("S9.48 ok in {:.1} s", started.elapsed().as_secs_f64());
}
