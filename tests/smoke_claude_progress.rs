//! Live smoke S9.24 (docs/smoke-checks.md, docs/progress.md): the ⏳ card of a real Claude
//! turn shows numbered activity, not a bare `Thinking…` (job 52a35966: the main run wrote
//! `.job_<id>claude.stdout` while the card read `.job_<id>.stdout`). A real claude CLI turn
//! (`--model haiku`, owner's default login) runs through `Backends::run` with the real
//! `run_cli`; a poller reads the card's file (`session::job_io_paths`) with
//! `live_progress::activity` while the CLI runs. Asserts: activity seen, the rendered
//! `progress_embed` body numbers its lines (`1. `), and the card posted to the Discord test
//! channel reads back with that body; the message is deleted after.
//!
//! Unverified: the 1 s live edits in a real client. Refuses env `DISCORD_CHANNEL_ID` (the
//! hosting bot's). Run: `cargo test --test all smoke_claude_progress:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot::backends::{AccountEnv, Backends, Deps};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::live_progress::{Activity, Parser, activity, progress_embed};
use bot::model_resolve::CLAUDE;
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

const CID: u64 = 5124;
const JOB: &str = "smoke-s9-24";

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
#[ignore = "live: real claude CLI turn + Discord test channel; run with --ignored"]
fn claude_turn_card_shows_numbered_activity() {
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
    let map: HashMap<String, String> = [("CLAUDE_FLAGS", "--model haiku")]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into();
    let settings = config::load(&tmp.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), CLAUDE, db()));
    sessions.prepare(CID).unwrap();
    let card_file = job_io_paths(&sessions.dir(CID), JOB).0;
    let seen: Arc<Mutex<Option<Activity>>> = Arc::default();
    let e = models_fake::blank();
    let spawn = {
        let (seen, card_file) = (seen.clone(), card_file.clone());
        Arc::new(
            move |spec, procs: &JobProcs, hooks: &mut dyn bot::runner::RunHooks| {
                let done = Arc::new(AtomicBool::new(false));
                let poller = {
                    let (seen, file, done) = (seen.clone(), card_file.clone(), done.clone());
                    std::thread::spawn(move || {
                        while !done.load(Ordering::Relaxed) {
                            if let Some(found) = activity(Some(Parser::Claude), Some(&file)) {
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
        CLAUDE,
        "Use the Bash tool to run `echo smoke-s9-24`, then reply with exactly: OK",
        CID,
        JOB,
    );
    println!("turn in {} ms: {reply:?}", started.elapsed().as_millis());
    let found = seen
        .lock()
        .unwrap()
        .clone()
        .expect("the card's stdout file never held parseable activity");
    println!("activity: {:?}", found.lines);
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
