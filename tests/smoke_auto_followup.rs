//! Live smoke S5.41 (docs/smoke-checks.md, docs/jobs.md auto follow-up): `AUTO_FOLLOWUP`.
//! Two real Discord threads in the test channel; `Jobs` with the real `Out`; the backend answers
//! a fixed waiting reply (no LLM) and takes `auto_followup` from the real `Backends` built with
//! `AUTO_FOLLOWUP` = `true` / `false`. Asserts: on posts the "Auto follow-up" card, off posts the
//! answer and no card. Deletes both threads and starters. Unverified: the 120 s timer firing.
//! Needs `DISCORD_BOT_TOKEN` and the test channel in `.dev/config.toml`; refuses env
//! `DISCORD_CHANNEL_ID` (the hosting bot's channel).
//! Run: `cargo test --test all smoke_auto_followup:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::attachments::{Attachment, Download};
use bot::backends::{ANVIL, AccountEnv, Backends, Deps};
use bot::cards::Cards;
use bot::dispatch::Job;
use bot::job_phase::JobPhases;
use bot::jobs::{Jobs, Parts, RunBackend, Shared};
use bot::kill_job::JobProcs;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::live_progress::{LiveProgress, Settings};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::outbox::Outbox;
use bot::out::{Message, MessageRef, Out, Twilight};
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::{Limits, Snapshots};
use common::config;
use common::config::keys;
use common::redact::SharedRedactor;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

const REPLY: &str = "smoke S5.41: tests are still running";
const CARD: &str = "Auto follow-up";

struct NoAccounts;

impl AccountEnv for NoAccounts {
    fn env_for(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn account_label(&self, _dir: &str) -> String {
        String::new()
    }
}

struct NoDownload;

impl Download for NoDownload {
    fn fetch<'a>(
        &'a self,
        _: &'a Attachment,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + 'a>> {
        Box::pin(async { Err("offline".to_owned()) })
    }
}

/// A fixed waiting reply; the follow-up switch comes from the real `Backends`.
struct Waiting(Arc<Backends>);

impl RunBackend for Waiting {
    fn run(&self, _backend: &str, _prompt: &str, _channel_id: u64, _job_id: &str) -> String {
        REPLY.into()
    }
    fn auto_followup(&self) -> bool {
        self.0.auto_followup()
    }
}

/// One job in a new thread with `AUTO_FOLLOWUP` = `value`; returns the thread's messages as
/// JSON (content + components).
async fn run_once(token: &str, channel: Id<ChannelMarker>, value: &str) -> Vec<String> {
    let tmp = tempfile::tempdir().unwrap();
    let map: HashMap<String, String> =
        [(keys::AUTO_FOLLOWUP.name.to_owned(), value.to_owned())].into();
    let settings = config::load(&tmp.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), ANVIL, db()));
    let procs = Arc::new(JobProcs::default());
    let phases = Arc::new(JobPhases::new());
    let snapshots = Arc::new(Snapshots::default());
    let e = models_fake::blank();
    let inner = Arc::new(Backends::new(Deps {
        settings: Arc::new(settings),
        sessions: sessions.clone(),
        models: Arc::new(e.models),
        accounts: Arc::new(NoAccounts),
        rules: Arc::new(Rules::new(
            tmp.path().into(),
            tmp.path().join("home"),
            false,
            "",
            "",
        )),
        procs: procs.clone(),
        phases: phases.clone(),
        snapshots: snapshots.clone(),
        pending: Arc::new(Pending::new(db())),
        exe: env!("CARGO_BIN_EXE_saengharness").into(),
        home: tmp.path().join("home"),
        ctx_db: tmp.path().join("ctx.db"),
        lounge_url: String::new(),
        spawn: Arc::new(run_cli),
        memory: None,
        inject: None,
        feed: None,
    }));

    let out = Out::new(
        Arc::new(Twilight::new(token.to_owned())),
        SharedRedactor::default(),
    );
    let starter = out
        .send(
            channel,
            &Message {
                content: format!("smoke S5.41: AUTO_FOLLOWUP={value}"),
                ..Message::default()
            },
        )
        .await
        .expect("starter message");
    let starter = MessageRef {
        channel,
        message: starter,
    };
    let thread = out
        .create_thread_from_message(starter, "smoke S5.41")
        .await
        .expect("create thread");
    let queue = EditQueue::new(out.clone(), Timing::default());
    let jobs = Jobs::new(Parts {
        shared: Shared {
            procs,
            phases,
            sessions,
            live: LiveProgress::new(db(), Settings::default(), queue.clone()),
            snapshots,
            pending: Arc::new(Pending::new(db())),
        },
        backend: Arc::new(Waiting(inner)),
        queue,
        outbox: Arc::new(Outbox::new(db())),
        cards: Arc::new(Cards::new(db())),
        download: Arc::new(NoDownload),
        limits: Limits::default(),
    });

    jobs.start(
        Job {
            channel: thread,
            prompt: "run tests".into(),
            message: None,
            new_thread: false,
            repo: None,
            backend: None,
            kind: bot::dispatch::TurnKind::Owner,
        },
        0,
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    while jobs.is_running(thread.get()) {
        assert!(Instant::now() < deadline, "job still running after 60 s");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // The card is sent after the answer, off the job task.
    tokio::time::sleep(Duration::from_secs(3)).await;

    let posted: Vec<String> = twilight_http::Client::new(token.to_owned())
        .channel_messages(thread)
        .limit(20)
        .await
        .expect("read thread")
        .models()
        .await
        .expect("decode thread")
        .iter()
        .map(|m| serde_json::to_string(&(&m.content, &m.components)).unwrap())
        .collect();
    let _ = out.delete_channel(thread).await;
    let _ = out.delete(starter).await;
    posted
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real Discord threads in the test channel; run with --ignored"]
async fn auto_followup_off_posts_the_answer_without_the_chain_card() {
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
    let channel: Id<ChannelMarker> = Id::new(channel.trim().parse().expect("test channel id"));

    let started = Instant::now();
    let on = run_once(&token, channel, "true").await;
    let off = run_once(&token, channel, "false").await;
    println!(
        "on {on:?}\noff {off:?}\n{} ms",
        started.elapsed().as_millis()
    );

    let has = |posted: &[String], needle: &str| posted.iter().any(|m| m.contains(needle));
    assert!(has(&on, CARD), "AUTO_FOLLOWUP=true posted no card: {on:?}");
    assert!(
        has(&off, "tests are still running"),
        "answer missing: {off:?}"
    );
    assert!(
        !has(&off, CARD),
        "AUTO_FOLLOWUP=false posted the card: {off:?}"
    );
}
