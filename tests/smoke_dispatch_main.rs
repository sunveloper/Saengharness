//! Live smoke (owner 2026-11-11, gate C): the main channel opens threads from a folder path or a
//! dropped file only, so a plain owner message there must do nothing. Real `.dev/config.toml`,
//! real Discord token, real dispatcher: the channel's recent messages are read back through the
//! real API, every plain owner message among them is replayed into the real [`Dispatcher`], and
//! the channel is read again to prove no write landed. The owner's own typing cannot be injected,
//! so only history that already exists is replayed — a channel with no plain owner message skips.
//! Run: `cargo test --test all smoke_dispatch_main:: -- --ignored --nocapture`
//! ([dispatch](../docs/dispatch.md), S11.156).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bot::dispatch::{Dispatcher, Incoming, Input, TRIGGER, bare_path};
use bot::lifecycle::{CHANNEL_KEY, OWNER_KEY, TOKEN_KEY};
use bot::out::{Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use tokio::sync::mpsc;
use twilight_http::Client;
use twilight_model::channel::Message;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, UserMarker};

const HISTORY: u16 = 50;

/// A plain owner message: text only, no command, no trigger, no folder path.
fn plain_owner_message(message: &Message, owner: u64) -> Option<&str> {
    let content = message.content.trim();
    (message.author.id.get() == owner
        && message.attachments.is_empty()
        && !content.is_empty()
        && !content.starts_with('!')
        && !content.starts_with(TRIGGER)
        && bare_path(content).is_none())
    .then_some(content)
}

async fn recent(client: &Client, channel: Id<ChannelMarker>) -> Vec<Message> {
    client
        .channel_messages(channel)
        .limit(HISTORY)
        .await
        .expect("read the real channel")
        .models()
        .await
        .expect("decode the real messages")
}

fn snowflake(raw: &str) -> u64 {
    raw.trim().parse().expect("a snowflake in .dev/config.toml")
}

#[tokio::test]
#[ignore = "live: reads the real test channel through the real gateway and replays its owner messages; run with --ignored"]
async fn a_plain_owner_message_in_the_main_channel_writes_nothing() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let settings =
        config::load(&root.join(".dev").join("config.toml"), |_| None).expect(".dev/config.toml");
    let token = settings.str(TOKEN_KEY);
    let (main, owner) = (
        snowflake(&settings.str(CHANNEL_KEY)),
        snowflake(&settings.str(OWNER_KEY)),
    );
    let channel = Id::<ChannelMarker>::new(main);
    let client = Client::new(token.clone());
    let redactor = SharedRedactor::default();
    let (sender, mut jobs) = mpsc::unbounded_channel();
    let dispatcher = Dispatcher::new(
        Out::new(Arc::new(Twilight::new(token)), redactor),
        Some(channel),
        Some(Id::<UserMarker>::new(owner)),
        Box::new(|_, title: &str| title.to_owned()),
        sender,
    );
    let before = recent(&client, channel).await;
    let plain: Vec<Incoming> = before
        .iter()
        .filter_map(|message| plain_owner_message(message, owner).map(|content| (message, content)))
        .map(|(message, content)| Incoming {
            id: message.id,
            channel,
            parent: None,
            author: message.author.id,
            own: false,
            content: content.to_owned(),
            material: false,
            title: None,
        })
        .collect();
    assert!(
        !plain.is_empty(),
        "no plain owner message in the last {HISTORY} messages of the real channel: nothing to replay"
    );
    let replayed = plain.len();
    for message in plain {
        dispatcher.handle(Input::Message(message)).await;
    }
    assert!(
        jobs.try_recv().is_err(),
        "a plain main-channel message queued a job"
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    let after = recent(&client, channel).await;
    assert_eq!(
        after.len(),
        before.len(),
        "a plain main-channel message wrote into the real channel"
    );
    println!("ok: {replayed} plain owner message(s) replayed, nothing written, no job queued");
}

/// Live S11.200 (owner 2026-11-20): a folder-path message in the main channel opens its thread and
/// is then deleted from the channel, so the main channel keeps the thread and no leftover line. The
/// real API posts the path as the bot, a real [`Dispatcher`] without commands (no pre-open ping, no
/// peak gate) replays it, the job names the new thread, the message answers 404 and the thread is
/// still alive; the smoke deletes the thread at the end.
#[tokio::test]
#[ignore = "live: Discord test channel; run with --ignored"]
async fn a_folder_path_message_opens_its_thread_then_leaves_the_channel() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let settings =
        config::load(&root.join(".dev").join("config.toml"), |_| None).expect(".dev/config.toml");
    let token = settings.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = Id::new(snowflake(&settings.str(CHANNEL_KEY)));
    let owner = snowflake(&settings.str(OWNER_KEY));
    let folder = tempfile::tempdir().expect("temp dir");
    let repo = folder.path().join("s11-200");
    std::fs::create_dir(&repo).expect("folder");
    let path = repo.to_string_lossy().into_owned();
    let started = std::time::Instant::now();
    let out = Out::new(
        Arc::new(Twilight::new(token.clone())),
        SharedRedactor::default(),
    );
    let client = Client::new(token);
    let message = out
        .send(
            channel,
            &bot::out::Message {
                content: path.clone(),
                ..Default::default()
            },
        )
        .await
        .expect("send the path");
    let (sender, mut jobs) = mpsc::unbounded_channel();
    let dispatcher = Dispatcher::new(
        out.clone(),
        Some(channel),
        Some(Id::new(owner)),
        Box::new(|_, title: &str| format!("🤖 {title}")),
        sender,
    );
    dispatcher
        .handle(Input::Message(Incoming {
            id: message,
            channel,
            parent: None,
            author: Id::new(owner),
            own: false,
            content: path,
            material: false,
            title: None,
        }))
        .await;
    let job = jobs.try_recv().expect("the folder path queued a job");
    let thread = job.channel;
    println!(
        "thread opened: {} after {} ms",
        thread.get(),
        started.elapsed().as_millis()
    );
    assert_eq!(
        job.message.map(|asked| asked.message),
        Some(message),
        "the job names the asking message"
    );
    assert_eq!(
        job.repo.as_deref(),
        Some(repo.as_path()),
        "bound the folder"
    );
    let gone = match client.message(channel, message).await {
        Err(error) => error.to_string(),
        Ok(_) => String::new(),
    };
    println!("path message after the thread opened: {gone:?}");
    assert!(
        gone.contains("404"),
        "the path message is still in the channel: {gone:?}"
    );
    assert!(
        client.channel(thread).await.is_ok(),
        "the thread went away with its starter message"
    );
    // silent-ok: cleanup of the thread this smoke opened
    let _ = client.delete_channel(thread).await;
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}
