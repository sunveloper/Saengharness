//! Live smoke S11.177 (docs/smoke-checks.md, docs/multi-item.md): an owner order with three
//! numbered items runs through the real `Jobs` and the real `Backends` (this build's
//! `saengharness harness run` on a local scripted provider, profile `smoke`) in a real Discord thread
//! of the test channel. The request body the model received holds the owner's words followed by
//! one `[Multi-item request (3 items; do not recount)` block (`bot::multi_item::block`); the reply `MULTI-OK`
//! is posted to the thread; thread and starter are deleted. Unverified: a real model acting on
//! the block (the provider is scripted). Needs `.dev/config.toml` (`DISCORD_BOT_TOKEN`, the test
//! channel); refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_multi_item:: -- --ignored --nocapture`.

use crate::models_fake;
use crate::smoke_harness_background::scripted_provider;

use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::attachments::{Attachment, Download};
use bot::backends::{ANVIL, AccountEnv, Backends, Deps};
use bot::cards::Cards;
use bot::dispatch::Job;
use bot::job_phase::JobPhases;
use bot::jobs::{Jobs, Parts, Shared};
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
use common::redact::SharedRedactor;
use serde_json::{Value, json};
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

const ORDER: &str = "smoke S11.177, three things:\n1. add the key\n2. document it\n3. smoke it";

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

/// The text of the last `user` message of `body`: a string, or the joined `text` parts the
/// harness sends when the message has parts.
fn last_user_message(body: &Value) -> String {
    let content = body["messages"]
        .as_array()
        .and_then(|m| m.iter().rev().find(|m| m["role"] == "user"))
        .map(|m| &m["content"])
        .unwrap_or_else(|| panic!("no user message: {body:#?}"));
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join(""),
        other => panic!("unexpected user content: {other:#?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real saengharness harness run through Jobs + Discord test channel; run with --ignored"]
async fn a_three_item_order_reaches_the_model_with_the_planning_block() {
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

    let (base, bodies) = scripted_provider(vec![json!({"content": "MULTI-OK"})]);
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("config.toml");
    std::fs::write(
        &file,
        format!(
            "[anvil]\ndefault_profile = \"smoke\"\n\n[provider_scripted]\nbase_url = \"{base}\"\napi_key = \"\"\n\n[profile_smoke]\nprovider = \"scripted\"\nmodel = \"scripted-model\"\n"
        ),
    )
    .unwrap();
    let settings = config::load(&file, |_| None).unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), ANVIL, db()));
    let procs = Arc::new(JobProcs::default());
    let phases = Arc::new(JobPhases::new());
    let snapshots = Arc::new(Snapshots::default());
    let e = models_fake::blank();
    let profiles = bot::profiles::Profiles::new(settings.config_file(), "");
    let backends = Arc::new(Backends::new(Deps {
        settings: Arc::new(settings),
        sessions: sessions.clone(),
        models: Arc::new(bot::model_resolve::Models {
            profiles: Some(profiles),
            ..e.models
        }),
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
                content: "smoke S11.177: multi-item block".into(),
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
        .create_thread_from_message(starter, "smoke S11.177")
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
        backend: backends,
        queue,
        outbox: Arc::new(Outbox::new(db())),
        cards: Arc::new(Cards::new(db())),
        download: Arc::new(NoDownload),
        limits: Limits::default(),
    });

    // A repo-bound thread, like every code turn: the suite-gate line (S11.257) rides only when
    // there is a project whose suite R6 gates.
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    jobs.shared()
        .sessions
        .save_pending_repo(thread.get(), &repo.to_string_lossy());

    let started = Instant::now();
    jobs.start(
        Job {
            channel: thread,
            prompt: ORDER.into(),
            message: None,
            new_thread: false,
            repo: None,
            backend: None,
            kind: bot::dispatch::TurnKind::Owner,
        },
        0,
    );
    let deadline = Instant::now() + Duration::from_secs(120);
    while jobs.is_running(thread.get()) {
        assert!(Instant::now() < deadline, "job still running after 120 s");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;

    let posted: Vec<String> = twilight_http::Client::new(token.to_owned())
        .channel_messages(thread)
        .limit(20)
        .await
        .expect("read thread")
        .models()
        .await
        .expect("decode thread")
        .iter()
        .map(|m| m.content.clone())
        .collect();
    let _ = out.delete_channel(thread).await;
    let _ = out.delete(starter).await;

    let bodies = bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 1, "one provider request: {bodies:#?}");
    let sent = last_user_message(&bodies[0]);
    println!(
        "model received:\n{sent}\n\nthread: {posted:?}\n{} ms",
        started.elapsed().as_millis()
    );
    let order_at = sent.find(ORDER).expect("the owner's words");
    let block_at = sent
        .find(bot::multi_item::HEADER)
        .expect("the planning block");
    assert!(order_at < block_at, "block after the order: {sent}");
    assert_eq!(sent.matches(bot::multi_item::HEADER).count(), 1, "{sent}");
    assert!(
        sent.contains("[Multi-item request (3 items; do not recount)"),
        "three items counted: {sent}"
    );
    // S11.257 (feedback themes 7 + 22, docs/llm-feedback-triage.md, 2026-11-24): the block the
    // model received carries the no-ceremony clauses, and the suite-gate line rides after it —
    // this owner order names no tests, so the hook's R6 is on and the line says blocked.
    for clause in [
        "Account for all 3 items",
        "Read-only (investigate/review/measure): execute directly (no sub-agent, no worktree)",
        "Owner `!` commands (`!goal`, `!browser`, `!auto`): do not execute",
        "partial (branch, last_sha, resume_cmd)",
    ] {
        assert!(sent.contains(clause), "{clause} missing: {sent}");
    }
    let gate_at = sent
        .find(bot::rule_check::SUITE_GATE_HEADER)
        .expect("the suite gate line");
    assert!(block_at < gate_at, "gate line after the block: {sent}");
    assert!(
        sent.contains(bot::rule_check::suite_gate_line(false)),
        "blocked this turn: {sent}"
    );
    assert_eq!(
        bot::session::transcript::strip_injected_blocks(&sent),
        ORDER,
        "the transcript keeps only the owner's words"
    );
    assert!(
        posted.iter().any(|m| m.contains("MULTI-OK")),
        "reply posted: {posted:?}"
    );
}
