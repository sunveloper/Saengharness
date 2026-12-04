//! Live smoke S5.38 (docs/smoke-checks.md, docs/jobs.md): a thread archived while its job runs.
//! A real Discord thread in the test channel; `Jobs` with the real `Out`; the backend is the real
//! `Backends` running a DeepSeek harness turn that ends with a `<suggest_followups>` block (chips stashed), then
//! the smoke archives the thread before the turn returns. Asserts: nothing posted in the thread,
//! the chips stash drained by the closed-thread return (old code left it for the next turn).
//! Deletes the thread and its starter message. Unverified: a real client reopening the thread.
//! Needs `[provider_zai]` in `.dev/config.toml` (`dev_keys::live_env` / `pin_live`), `DISCORD_BOT_TOKEN` and the test channel
//! in `.dev/config.toml`; refuses env `DISCORD_CHANNEL_ID` (the hosting bot's channel).
//! Run: `cargo test --test all smoke_job_closed_thread:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot::attachments::{Attachment, Download};
use bot::backends::{ANVIL, AccountEnv, Backends, Deps};
use bot::cards::Cards;
use bot::claude::stream::FollowupChip;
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
use common::config::keys::StrKey;
use common::redact::SharedRedactor;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

const KEY: StrKey = crate::dev_keys::DEEPSEEK;
const PROMPT: &str = "Call no tool. Reply DONE, then end your answer with the suggest_followups \
    block holding exactly two suggestions (labels `next a` and `next b`).";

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

/// The real backends; archives the thread right after the turn, counts what the pipeline took.
struct ArchivingBackend {
    inner: Arc<Backends>,
    token: String,
    thread: Mutex<Option<Id<ChannelMarker>>>,
    taken: AtomicUsize,
}

impl RunBackend for ArchivingBackend {
    fn run(&self, _backend: &str, prompt: &str, channel_id: u64, job_id: &str) -> String {
        let reply = self.inner.run(ANVIL, prompt, channel_id, job_id);
        println!("--- turn reply: {reply}");
        let thread = self.thread.lock().unwrap().expect("thread set");
        let token = self.token.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async {
                twilight_http::Client::new(token)
                    .update_thread(thread)
                    .archived(true)
                    .await
                    .expect("archive thread");
            });
        })
        .join()
        .unwrap();
        reply
    }
    fn take_followups(&self, channel_id: u64) -> Vec<FollowupChip> {
        let chips = self.inner.take_followups(channel_id);
        self.taken.fetch_add(chips.len(), Ordering::SeqCst);
        chips
    }
    fn take_asks(&self, channel_id: u64) -> Vec<serde_json::Value> {
        self.inner.take_asks(channel_id)
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: DeepSeek turn + real Discord thread archived mid-job; run with --ignored"]
async fn a_thread_archived_mid_job_gets_nothing_and_keeps_no_stale_chips() {
    let dev = config::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml: the owner copies it");
    let key = crate::dev_keys::deepseek_key();
    assert!(
        !key.trim().is_empty(),
        "{KEY} missing in env and .dev/config.toml"
    );
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel: Id<ChannelMarker> = Id::new(channel.trim().parse().expect("test channel id"));

    let tmp = tempfile::tempdir().unwrap();
    let map: HashMap<String, String> = [(KEY.to_string(), key.clone())].into();
    let settings = config::load(&tmp.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap();
    // M10.4b: turns run a profile; seed it from the old keys like boot does (boot always has
    // a config.toml; the temp dir has none yet).
    crate::dev_keys::write_flat(settings.config_file(), &key);
    bot::profiles::seed(settings.config_file(), &settings).unwrap();
    crate::dev_keys::pin_live(settings.config_file());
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
        Arc::new(Twilight::new(token.clone())),
        SharedRedactor::default(),
    );
    let starter = out
        .send(
            channel,
            &Message {
                content: "smoke S5.38: thread archived mid-job".into(),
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
        .create_thread_from_message(starter, "smoke S5.38")
        .await
        .expect("create thread");
    let backend = Arc::new(ArchivingBackend {
        inner: inner.clone(),
        token: token.clone(),
        thread: Mutex::new(Some(thread)),
        taken: AtomicUsize::new(0),
    });
    let queue = EditQueue::new(out.clone(), Timing::default());
    let jobs = Jobs::new(Parts {
        shared: Shared {
            procs,
            phases,
            sessions: sessions.clone(),
            live: LiveProgress::new(db(), Settings::default(), queue.clone()),
            snapshots,
            pending: Arc::new(Pending::new(db())),
        },
        backend: backend.clone(),
        queue,
        outbox: Arc::new(Outbox::new(db())),
        cards: Arc::new(Cards::new(db())),
        download: Arc::new(NoDownload),
        limits: Limits::default(),
    });

    let started = Instant::now();
    jobs.start(
        Job {
            channel: thread,
            prompt: PROMPT.into(),
            message: None,
            new_thread: false,
            repo: None,
            backend: None,
            kind: bot::dispatch::TurnKind::Owner,
        },
        0,
    );
    let deadline = Instant::now() + Duration::from_secs(180);
    while jobs.is_running(thread.get()) {
        assert!(Instant::now() < deadline, "job still running after 180 s");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    println!("job done in {} ms", started.elapsed().as_millis());

    let client = twilight_http::Client::new(token);
    let posted: Vec<String> = client
        .channel_messages(thread)
        .limit(20)
        .await
        .expect("read thread")
        .models()
        .await
        .expect("decode thread")
        .into_iter()
        .map(|m| m.content)
        .collect();
    let left = inner.take_followups(thread.get()).len();
    let taken = backend.taken.load(Ordering::SeqCst);
    println!("thread messages {posted:?}, chips drained {taken}, left {left}");
    let _ = out.delete_channel(thread).await;
    let _ = out.delete(starter).await;

    assert!(
        !posted
            .iter()
            .any(|m| m.contains("DONE") || m.starts_with("✅ job")),
        "answer posted into the archived thread: {posted:?}"
    );
    assert!(taken >= 2, "the turn stashed no chips to drain: {taken}");
    assert_eq!(left, 0, "stale chips left for the next turn");
}
