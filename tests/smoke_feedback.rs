//! Live smoke S7.8 (docs/smoke-checks.md, docs/feedback.md): a job answer goes through the real
//! `out::send_job_result` to the Discord test channel; its message ids and the job's experience
//! row land in a temp bot.db (`feedback::record_reply_messages`, `Feed::after_turn`). A real 👍
//! is added through the bot's REST client (`Out::react`); the real gateway REACTION_ADD (a
//! second shard on the test token, `lifecycle::intents()` + `wanted_events()`) is turned into a
//! `feedback::Reaction` and driven through `feedback::handle_reaction` with the bot's own user as
//! owner. Asserts the experience row reads verified = 1, confidence 0.95; then the 👍 is removed,
//! the REACTION_REMOVE clears the verdict and the row is back to the gate's NULL. The answer is
//! deleted after.
//!
//! Unverified: a real owner click in a Discord client (the reacting user here is the bot itself,
//! standing in as owner; the owner filter is covered by `crates/bot/tests/feedback.rs`).
//! Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_feedback:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bot::feedback::{self, Feedback, Outcome, Reaction};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY, intents};
use bot::memory_feed::{Feed, FinishedTurn};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{MessageRef, Out, Twilight, send_job_result};
use common::config;
use common::redact::SharedRedactor;
use twilight_gateway::{Event, EventTypeFlags, Shard, ShardId, StreamExt as _};
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

const HEADLINE: &str = "smoke S7.8 feedback";
const JOB: &str = "s78feedback";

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

/// The job's experience row: (verified, confidence).
fn row(feed: &Feed) -> (Option<bool>, f64) {
    feed.with(|c| {
        c.query_row(
            "SELECT verified, confidence FROM experience WHERE job_id = ?1",
            [JOB],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("experience row")
    })
}

/// Next REACTION_ADD / REACTION_REMOVE on `message` from the gateway, as the bot parses it.
async fn next_reaction(shard: &mut Shard, message: u64) -> Reaction {
    let wait = async {
        while let Some(item) = shard
            .next_event(EventTypeFlags::REACTION_ADD | EventTypeFlags::REACTION_REMOVE)
            .await
        {
            if let Ok(event) = item
                && let Some(reaction) = Reaction::from_event(&event)
                && reaction.message == message
            {
                return reaction;
            }
        }
        panic!("gateway closed");
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .expect("no reaction event from the gateway within 30s")
}

#[test]
#[ignore = "live: Discord test channel + gateway; run with --ignored"]
fn an_owner_thumbs_up_marks_the_job_verified() {
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let tmp = tempfile::tempdir().unwrap();
    let settings = config::load(&tmp.path().join("config.toml"), |_| None).unwrap();
    let feed = Arc::new(
        Feed::open(
            &tmp.path().join("bot.db"),
            &[memory::MIGRATIONS, bot::MIGRATIONS],
            &settings,
            tmp.path().join("traces"),
        )
        .expect("open the feed"),
    );
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out, Timing::default());
        let client = twilight_http::Client::new(token.clone());
        let me = client
            .current_user()
            .await
            .expect("current user")
            .model()
            .await
            .expect("decode user")
            .id;
        // Leftovers of an earlier failed run.
        let leftovers = client
            .channel_messages(channel)
            .limit(20)
            .await
            .expect("list messages")
            .models()
            .await
            .expect("decode messages");
        for old in leftovers
            .iter()
            .filter(|m| m.author.id == me && m.content.starts_with(HEADLINE))
        {
            let _ = queue
                .out()
                .delete(MessageRef {
                    channel,
                    message: old.id,
                })
                .await;
            println!("deleted a leftover {}", old.id);
        }

        let mut shard = Shard::new(ShardId::ONE, token, intents());
        let ready = tokio::time::timeout(Duration::from_secs(30), async {
            while let Some(item) = shard.next_event(EventTypeFlags::READY).await {
                if matches!(item, Ok(Event::Ready(_))) {
                    return;
                }
            }
            panic!("gateway closed before READY");
        });
        ready.await.expect("no READY within 30s");

        let delivery = send_job_result(
            &queue,
            channel,
            &format!("{HEADLINE}: answer of job `{JOB}`"),
            None,
            None,
            None,
        )
        .await;
        let ids: Vec<u64> = delivery.ids.iter().map(|id| id.get()).collect();
        assert_eq!(ids.len(), 1, "one answer message");
        let message = ids[0];
        let recorded =
            feed.with(|c| feedback::record_reply_messages(c, JOB, channel.get(), &ids, 1.0));
        assert_eq!(recorded, 1);
        feed.after_turn(&FinishedTurn {
            job_id: JOB,
            channel: channel.get(),
            backend: "claude",
            prompt: "smoke S7.8",
            result: "done",
            error: false,
            repo: None,
            new_thread: false,
            attempt: 0,
            verified: None,
            state: Default::default(),
            tokens: serde_json::Value::Null,
            obs: memory::obs::Obs::Missing,
        });
        assert_eq!(row(&feed), (None, 0.6), "gate verdict before feedback");

        let target = MessageRef {
            channel,
            message: delivery.ids[0],
        };
        queue.out().react(target, "👍", true).await.expect("add 👍");
        let added = next_reaction(&mut shard, message).await;
        assert!(added.added && added.user == me.get(), "{added:?}");
        let outcome = feedback::handle_reaction(Some(feed.clone()), Some(me.get()), added).await;
        assert_eq!(outcome, Some(Outcome::Set(Feedback::Up)));
        assert_eq!(row(&feed), (Some(true), 0.95), "👍 marks the row verified");

        queue
            .out()
            .react(target, "👍", false)
            .await
            .expect("remove 👍");
        let removed = next_reaction(&mut shard, message).await;
        assert!(!removed.added, "{removed:?}");
        let outcome = feedback::handle_reaction(Some(feed.clone()), Some(me.get()), removed).await;
        assert_eq!(outcome, Some(Outcome::Cleared));
        assert_eq!(row(&feed), (None, 0.6), "removal restores the gate verdict");

        queue.out().delete(target).await.expect("delete the answer");
        println!("ok: 👍 via gateway marked {JOB} verified, removal restored it");
    });
}
