//! Live smoke S10.18 (docs/smoke-checks.md, docs/progress.md): the ⏳ card of a real harness
//! turn shows numbered activity, not a bare `Thinking…` (backend `harness` had no stdout
//! parser, so every harness profile's card read only `Thinking…`). A real DeepSeek turn runs
//! through `Backends::run` with the real `run_cli`; a poller reads the card's file
//! (`session::job_io_paths`) with `live_progress::activity(Parser::Harness)` while the CLI
//! runs. Asserts: the first turn pins the profile it ran in `profile.txt`; activity seen with a 🔧 line, a `read_files` line names the seeded file
//! (`harness_preview`: every tool line names its targets, not only the tool), the rendered `progress_embed` body numbers its
//! lines (`1. `), the real turn reported `type=usage` events (output > 0) and the card's
//! `⏳ Job` field (owner 2026-11-03: laid out like the job summary card) carries the real
//! tokens (`⬆️🔥`) and `💵` priced with the embedded table; the card posted to the
//! Discord test channel reads back with that body and field; the message is deleted after.
//!
//! Same `job_renderer` path as `crates/bot/tests/progress_harness.rs` (offline twin, cost line
//! `$0.0004`), here with the real card file and real usage.
//!
//! Unverified: the 1 s live edits in a real client; the openai/llama profiles (same backend
//! string, same parser). Needs `[provider_zai]` in `.dev/config.toml` (`dev_keys::live_env` / `pin_live`) and
//! `.dev/config.toml` with `DISCORD_BOT_TOKEN` + the test channel; refuses env
//! `DISCORD_CHANNEL_ID` (the hosting bot's).
//!
//! S11.120 (job fd8180e6, 2026-11-03): the same real turn with the CLI's `log_tag` forced to
//! `.retry` (the idle retry's file `.job_<id>.retry.stdout`) while the poller and a
//! `StreamReader` still watch the main `job_io_paths` file: the card must follow the retry
//! file (activity, token lines, stream text) instead of a bare `Thinking…`.
//! Run: `cargo test --test all smoke_harness_progress:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot::backends::{ANVIL, AccountEnv, Backends, Deps};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::live_progress::{Activity, CardUsage, Parser, StreamReader, activity, progress_embed};
use bot::out::{Message, MessageRef, Out, Twilight};
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::job_io_paths;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::config;
use common::config::keys::StrKey;
use common::redact::SharedRedactor;
use twilight_model::id::Id;

const CID: u64 = 5125;
const KEY: StrKey = crate::dev_keys::DEEPSEEK;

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
#[ignore = "live: real z.ai GLM turn + Discord test channel; run with --ignored"]
fn harness_turn_card_shows_numbered_activity() {
    drive("smoke-s10-18", None);
}

#[test]
#[ignore = "live: real z.ai GLM turn + Discord test channel; run with --ignored"]
fn retry_run_card_follows_the_retry_stdout() {
    drive("smoke-s11-120", Some(".retry"));
}

/// One real harness turn under job id `job`; `tag` forces the CLI's io file tag (the card
/// still watches the untagged main file).
fn drive(job: &'static str, tag: Option<&'static str>) {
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
    let key = crate::dev_keys::deepseek_key();
    assert!(
        !key.trim().is_empty(),
        "{KEY} missing in env and .dev/config.toml"
    );

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("seed.txt"), "s10.18 seed\n").unwrap();
    let map: HashMap<String, String> = [(KEY.to_string(), key.clone())].into();
    let settings = config::load(&tmp.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap();
    crate::dev_keys::write_flat(settings.config_file(), &key);
    bot::profiles::seed(settings.config_file(), &settings).unwrap();
    crate::dev_keys::pin_live(settings.config_file());
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), ANVIL, db()));
    sessions.prepare(CID).unwrap();
    sessions.save_pending_repo(CID, &repo.to_string_lossy());
    let card_file = job_io_paths(&sessions.dir(CID), job).0;
    // Text parts + `[tool]` per tool call the job's StreamReader (narration / live text) read
    // from the card file (the final text can land after the last poll: the runner deletes the
    // file on exit).
    let streamed: Arc<Mutex<String>> = Arc::default();
    let seen: Arc<Mutex<Option<Activity>>> = Arc::default();
    // Every 🔧 line any poll saw: the last activity may have scrolled read_files away.
    let seen_tools: Arc<Mutex<Vec<String>>> = Arc::default();
    // The last `type=usage` snapshot the stdout file held.
    let seen_usage: Arc<Mutex<Option<CardUsage>>> = Arc::default();
    let e = models_fake::blank();
    let spawn = {
        let (seen, seen_tools, seen_usage, card_file, streamed) = (
            seen.clone(),
            seen_tools.clone(),
            seen_usage.clone(),
            card_file.clone(),
            streamed.clone(),
        );
        Arc::new(
            move |mut spec: bot::runner::RunSpec,
                  procs: &JobProcs,
                  hooks: &mut dyn bot::runner::RunHooks| {
                if let Some(tag) = tag {
                    spec.log_tag = tag.into();
                }
                let done = Arc::new(AtomicBool::new(false));
                let poller = {
                    let (seen, tools, file, usage, done, streamed) = (
                        seen.clone(),
                        seen_tools.clone(),
                        card_file.clone(),
                        seen_usage.clone(),
                        done.clone(),
                        streamed.clone(),
                    );
                    std::thread::spawn(move || {
                        let mut reader = StreamReader::new(Parser::Harness, file.clone());
                        while !done.load(Ordering::Relaxed) {
                            for (parts, saw_tool) in reader.read() {
                                let mut s = streamed.lock().unwrap();
                                s.push_str(&parts.concat());
                                if saw_tool {
                                    s.push_str("[tool]");
                                }
                            }
                            if let Some(found) = activity(Some(Parser::Harness), Some(&file)) {
                                let mut tools = tools.lock().unwrap();
                                for line in found.lines.iter().filter(|l| l.contains("🔧")) {
                                    if !tools.contains(line) {
                                        tools.push(line.clone());
                                    }
                                }
                                drop(tools);
                                if let Some(u) = found.usage.clone() {
                                    *usage.lock().unwrap() = Some(u);
                                }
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
        ANVIL,
        "Read the file seed.txt with your read_files tool, then create the file smoke.txt in \
         the working directory with the text `s10.18` using your file tools, then reply with \
         exactly: OK",
        CID,
        job,
    );
    println!("turn in {} ms: {reply:?}", started.elapsed().as_millis());
    // The first real turn pins the profile it ran (owner bug 2026-10-27): a later dashboard
    // default change must not move this thread.
    let pin = std::fs::read_to_string(sessions.dir(CID).join("profile.txt"))
        .expect("profile.txt not written by the first turn");
    println!("thread pin: {}", pin.trim());
    assert_eq!(
        pin.trim(),
        "openai",
        "the rig's z.ai default (dev_keys::pin_live)"
    );
    let found = seen
        .lock()
        .unwrap()
        .clone()
        .expect("the card's stdout file never held parseable activity");
    println!("activity: {:?}", found.lines);
    if tag.is_some() {
        let text = streamed.lock().unwrap().clone();
        println!("stream text: {text:?}");
        assert!(
            text.contains("[tool]"),
            "StreamReader never read the retry file: {text:?}"
        );
    }
    assert!(
        found.lines.iter().any(|line| line.contains("🔧")),
        "no tool line: {:?}",
        found.lines
    );
    let seen_lines = seen_tools.lock().unwrap().clone();
    println!("tool lines seen: {seen_lines:?}");
    assert!(
        seen_lines
            .iter()
            .any(|line| line.contains("read_files") && line.contains("seed.txt")),
        "no read_files line naming seed.txt: {seen_lines:?}"
    );
    // The real turn reported `type=usage` events: price the last snapshot with the embedded
    // table the ledger costs the turn at, and put the token + cost lines on the card.
    let usage = seen_usage
        .lock()
        .unwrap()
        .clone()
        .expect("no type=usage event in the real turn's stdout");
    println!("usage: {usage:?}");
    assert!(usage.output > 0, "real turn reported no output tokens");
    let mut found = found;
    let mut cost = None;
    if let Some(u) = found.usage.as_mut() {
        let pricing = common::usage::pricing::PricingMap::embedded()
            .price(crate::dev_keys::LIVE_MODEL)
            .expect("the live model is priced in the embedded table");
        let usd = common::usage::cost::cost_usd(
            &common::usage::cost::Tokens {
                input: u.input,
                output: u.output,
                cache_read: u.cache_read,
                ..common::usage::cost::Tokens::default()
            },
            &pricing,
        );
        u.cost_usd = Some(usd);
        u.thread_usd = Some(usd);
        cost = Some(usd);
    }
    let card = progress_embed(
        &bot::jobs::summary::Summary {
            job_id: job.to_owned(),
            backend: "anvil".into(),
            ..Default::default()
        },
        Some(&found),
        None,
        &[],
    );
    let body = card.description.clone().unwrap_or_default();
    println!("card body:\n{body}");
    assert!(body.contains("1. "), "card body not numbered: {body}");
    let job_field = card.fields.last().expect("no job field on the card");
    println!("job field: {}", job_field.value);
    assert!(job_field.value.contains("⬆️🔥 "), "{}", job_field.value);
    assert!(
        job_field.value.contains(&format!(
            "💵 ${:.4}",
            cost.expect("a priced model leaves the $ part on")
        )),
        "{}",
        job_field.value
    );
    let want_field = job_field.value.clone();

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
        let read_fields = &back.embeds[0].fields;
        out.delete(MessageRef {
            channel,
            message: sent,
        })
        .await
        .expect("delete card");
        assert_eq!(read, body, "card read back differs");
        assert_eq!(
            read_fields.last().map(|f| f.value.as_str()),
            Some(want_field.as_str()),
            "job field did not read back: {read_fields:?}"
        );
    });
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}
