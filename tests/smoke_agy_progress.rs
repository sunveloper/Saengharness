//! Live smoke S10.19 (docs/smoke-checks.md, docs/progress.md): a real agy turn's ⏳ card folds
//! `agent_response` deltas into one 💬 line that keeps the spaces at delta edges (`parse_agy`
//! squashed each delta before joining: `Need tocheck`). A real agy CLI turn (owner's default
//! login and model) runs through `Backends::run` with the real `run_cli`; a poller reads the
//! card's file (`session::job_io_paths`) with `live_progress::activity(Parser::Agy)` while the
//! CLI runs. Asserts: a 💬 line holding the multi-word reply with its spaces, the rendered
//! `progress_embed` body numbers its lines (`1. `), and the card posted to the Discord test
//! channel reads back with that body; the message is deleted after. 2026-10-27: on the real
//! thread files, the first turn pins the dashboard model it ran (`agy_model.txt`).
//!
//! Unverified: the 1 s live edits in a real client; the trailing-space delta itself (agy
//! 2026-10-26 sends leading-space deltas, which the old code also joined right, so this smoke
//! passed before the fix too; test `progress_thinking.rs` pins the bug). Refuses env `DISCORD_CHANNEL_ID` (the
//! hosting bot's). Run: `cargo test --test all smoke_agy_progress:: -- --ignored --nocapture`.

use crate::models_fake;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot::backends::{AccountEnv, Backends, Deps};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::live_progress::{Activity, Parser, activity, progress_embed};
use bot::model_resolve::{AGY, ModelStore as _};
use bot::out::{Message, MessageRef, Out, Twilight};
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::job_io_paths;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::config;
use common::redact::SharedRedactor;
use twilight_model::id::Id;

const CID: u64 = 5126;
const JOB: &str = "smoke-s10-19";

struct NoAccounts;

impl AccountEnv for NoAccounts {
    fn env_for(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn account_label(&self, _dir: &str) -> String {
        String::new()
    }
}

#[test]
#[ignore = "live: real agy CLI turn + Discord test channel; run with --ignored"]
fn agy_turn_card_keeps_spaces_between_deltas() {
    let dev = config::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml: the owner copies it");
    let token = dev.str(TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));

    let tmp = tempfile::tempdir().unwrap();
    let settings = config::load(&tmp.path().join("config.toml"), |_| None).unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), AGY, db()));
    sessions.prepare(CID).unwrap();
    let card_file = job_io_paths(&sessions.dir(CID), JOB).0;
    let seen: Arc<Mutex<Option<Activity>>> = Arc::default();
    // The real thread files (2026-10-27): the first turn pins the dashboard model it ran.
    let mut e = models_fake::blank();
    e.agy.set(Some("gemini-3.8-flash"), None).unwrap();
    e.models.threads = sessions.clone();
    let spawn = {
        let (seen, card_file) = (seen.clone(), card_file.clone());
        Arc::new(
            move |spec, procs: &JobProcs, hooks: &mut dyn bot::runner::RunHooks| {
                let done = Arc::new(AtomicBool::new(false));
                let poller = {
                    let (seen, file, done) = (seen.clone(), card_file.clone(), done.clone());
                    std::thread::spawn(move || {
                        while !done.load(Ordering::Relaxed) {
                            if let Some(found) = activity(Some(Parser::Agy), Some(&file)) {
                                *seen.lock().unwrap() = Some(found);
                            }
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    })
                };
                let out = run_cli(spec, procs, hooks);
                done.store(true, Ordering::Relaxed);
                poller.join().unwrap();
                out
            },
        )
    };
    let backends = Backends::new(Deps {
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
        procs: Arc::new(JobProcs::default()),
        phases: Arc::new(JobPhases::new()),
        snapshots: Arc::new(Snapshots::default()),
        pending: Arc::new(Pending::new(db())),
        exe: env!("CARGO_BIN_EXE_saengharness").into(),
        home: tmp.path().join("home"),
        ctx_db: tmp.path().join("ctx.db"),
        lounge_url: String::new(),
        spawn,
        memory: None,
        inject: None,
        feed: None,
    });

    let started = Instant::now();
    let reply = backends.run(
        AGY,
        "Reply with exactly this sentence and nothing else: the quick brown fox jumps over the lazy dog",
        CID,
        JOB,
    );
    println!("turn in {} ms: {reply:?}", started.elapsed().as_millis());
    let pin = std::fs::read_to_string(sessions.dir(CID).join("agy_model.txt"))
        .expect("agy_model.txt not written by the first turn");
    let effort =
        std::fs::read_to_string(sessions.dir(CID).join("agy_effort.txt")).unwrap_or_default();
    println!("thread pin: {} / {}", pin.trim(), effort.trim());
    assert_eq!(pin.trim(), "gemini-3.8-flash");
    let found = seen
        .lock()
        .unwrap()
        .clone()
        .expect("the card's stdout file never held parseable activity");
    println!("activity: {:?}", found.lines);
    assert!(
        found
            .lines
            .iter()
            .any(|line| line.starts_with("💬") && line.contains("brown fox jumps over")),
        "no 💬 line with spaced words: {:?}",
        found.lines
    );
    let card = progress_embed(
        &bot::jobs::summary::Summary {
            job_id: JOB.into(),
            ..Default::default()
        },
        Some(&found),
        None,
        &[],
    );
    let body = card.description.clone().unwrap_or_default();
    println!("card body:\n{body}");
    assert!(body.contains("1. "), "card body not numbered: {body}");

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let sent = out
            .send(
                channel,
                &Message {
                    embeds: vec![card],
                    ..Message::default()
                },
            )
            .await
            .expect("post card");
        let client = twilight_http::Client::new(token);
        let back = client
            .message(channel, sent)
            .await
            .expect("read back")
            .model()
            .await
            .expect("decode");
        let read = back.embeds[0].description.clone().unwrap_or_default();
        out.delete(MessageRef {
            channel,
            message: sent,
        })
        .await
        .expect("delete card");
        assert_eq!(read, body, "card read back differs");
    });
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}
