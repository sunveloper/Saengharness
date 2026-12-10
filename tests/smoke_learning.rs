//! Live smokes S7.3 + S7.4 (docs/smoke-checks.md, docs/learning.md): `!skill judge <draft>` and
//! `!learn <topic>` through the real `Dispatcher` + `Commands` in the Discord test channel. The
//! teacher and the judge are the real `BackendTeacher` on the `harness` backend (DeepSeek)
//! through `Backends::run`, in a temp git repo with a temp data dir and a temp bot.db. Each asking
//! message is a real post; every reply is read back and deleted.
//!
//! Unverified: the owner typing in a real client (the gateway feed is covered by
//! `crates/bot/tests/dispatcher.rs`) and `bg:auto-learning` from a real job (covered by
//! `crates/bot/tests/learning.rs` with a fake teacher). Needs `[provider_zai]` in
//! `.dev/config.toml` (`dev_keys::live_env` / `pin_live`) and `.dev/config.toml` with `DISCORD_BOT_TOKEN` + the test channel;
//! refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_learning:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use bot::backends::{ANVIL, AccountEnv, Backends, Deps};
use bot::balance::Balance;
use bot::claude::account::{AccountHooks, AccountSettings, Accounts};
use bot::claude::profile::{BootDefaults, ProfileStore};
use bot::claude::usage::{HttpReply, UsageFetcher, UsageHttp};
use bot::dispatch::commands::{Commands, JobControl};
use bot::dispatch::{Dispatcher, Incoming, Input, Job};
use bot::job_phase::JobPhases;
use bot::jobs::RunBackend;
use bot::kill_job::JobProcs;
use bot::learning::{BackendTeacher, LEARNING_CHANNEL, Learning};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::live_progress::{LiveProgress, SCHEMA, Settings};
use bot::model_resolve::Models;
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{Message, MessageRef, Out, Twilight};
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::skills::{Library, Skills};
use bot::thread_naming;
use bot::watch::Snapshots;
use common::config;
use common::config::keys::StrKey;
use common::redact::SharedRedactor;
use memory::experience::{Limits, Turn, record_experience};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

const KEY: StrKey = crate::dev_keys::DEEPSEEK;

/// Both smokes read back the same test channel: one at a time.
static CHANNEL: Mutex<()> = Mutex::new(());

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

fn git(repo: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(args)
        .current_dir(repo)
        .status()
        .expect("git on PATH")
        .success();
    assert!(ok, "git {args:?} failed");
}

struct NoAccounts;

impl AccountEnv for NoAccounts {
    fn env_for(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn account_label(&self, _dir: &str) -> String {
        String::new()
    }
}

struct NoHttp;

impl UsageHttp for NoHttp {
    fn get(&self, _: &str, _: &[(&str, String)]) -> HttpReply {
        HttpReply {
            status: 0,
            body: None,
            headers: Vec::new(),
        }
    }
}

/// Only `backend()` matters here (`!learn` teaches on the thread's backend: `anvil`).
struct HarnessJobs;

impl JobControl for HarnessJobs {
    fn running(&self, _: u64) -> Vec<String> {
        Vec::new()
    }
    fn cancel_pending(&self, _: u64) -> Vec<String> {
        Vec::new()
    }
    fn owner_spoke(&self, _: u64) -> bool {
        false
    }
    fn continue_on(&self, _: u64, _: u32) {}
    fn continue_take(&self, _: u64) -> bool {
        false
    }
    fn backend(&self, _: u64) -> String {
        ANVIL.to_owned()
    }
    fn set_backend(&self, _: u64, _: &str) -> bool {
        false
    }
    fn display_name(&self, backend: &str) -> String {
        thread_naming::label(backend).to_owned()
    }
    fn clear_reset(&self, _: u64) {}
    fn repo(&self, _: u64) -> Option<String> {
        None
    }
    fn mute_carryover(&self, _: &str) -> bool {
        false
    }
    fn side_turn(
        &self,
        _: u64,
        _: String,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send>> {
        Box::pin(async { String::new() })
    }
}

/// A temp repo + data dir + bot.db, the real harness backends and the learner wired to them.
struct Rig {
    skills_dir: PathBuf,
    token: String,
    channel: Id<ChannelMarker>,
    skills: Arc<Skills>,
    backends: Arc<Backends>,
    tmp: tempfile::TempDir,
}

impl Rig {
    fn db(&self) -> rusqlite::Connection {
        db(self.tmp.path())
    }
}

fn db(dir: &Path) -> rusqlite::Connection {
    common::store::open(&dir.join("bot.db"), &[memory::MIGRATIONS, bot::MIGRATIONS]).unwrap()
}

fn rig() -> Rig {
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let key = crate::dev_keys::deepseek_key();
    assert!(
        !key.trim().is_empty(),
        "{KEY} missing in env and .dev/config.toml"
    );
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    let skills_dir = tmp.path().join("skills");
    std::fs::create_dir_all(&skills_dir).unwrap();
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
    let sessions = Arc::new(SessionStore::new(tmp.path(), ANVIL, db(tmp.path())));
    sessions.save_pending_repo(LEARNING_CHANNEL, &repo.to_string_lossy());
    let e = models_fake::blank();
    let skills = Arc::new(Skills::new(Some(skills_dir.clone()), db(tmp.path())));
    let teacher = Arc::new(BackendTeacher::new(sessions.clone()));
    let learning = Arc::new(Learning::new(
        skills_dir.clone(),
        db(tmp.path()),
        teacher.clone(),
    ));
    let backends = Arc::new(
        Backends::new(Deps {
            settings: Arc::new(settings),
            sessions,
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
            pending: Arc::new(Pending::new(db(tmp.path()))),
            exe: env!("CARGO_BIN_EXE_saengharness").into(),
            home: tmp.path().join("home"),
            ctx_db: tmp.path().join("ctx.db"),
            lounge_url: String::new(),
            spawn: Arc::new(run_cli),
            memory: None,
            inject: None,
            feed: None,
        })
        .with_learning(learning.clone())
        .with_skills(skills.clone()),
    );
    let weak: Weak<dyn RunBackend> = Arc::downgrade(&backends) as _;
    teacher.attach(weak);
    skills.set_learning(learning);
    Rig {
        tmp,
        skills_dir,
        token,
        channel,
        skills,
        backends,
    }
}

/// Posts each `text` for real, feeds it to the dispatcher as the owner's message, reads back the
/// replies after it, deletes them all; returns the replies per step.
fn drive(rig: &Rig, texts: &[&str]) -> Vec<Vec<String>> {
    let _one = CHANNEL.lock().unwrap_or_else(PoisonError::into_inner);
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let channel = rig.channel;
        let out = Out::new(
            Arc::new(Twilight::new(rig.token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(rig.token.clone());
        let home = rig.tmp.path().join("home");
        let accounts = Arc::new(Accounts::new(
            home,
            AccountSettings::default(),
            rig.db(),
            AccountHooks::default(),
        ));
        let live = rusqlite::Connection::open_in_memory().unwrap();
        live.execute_batch(SCHEMA).unwrap();
        let commands = Arc::new(Commands {
            goals: None,
            browser: Default::default(),
            bsk: None,
            forget: None,
            sessions: Arc::new(SessionStore::new(rig.tmp.path(), ANVIL, rig.db())),
            jobs: Arc::new(HarnessJobs),
            procs: Arc::new(JobProcs::default()),
            accounts: accounts.clone(),
            models: Arc::new(Models {
                threads: Arc::new(SessionStore::new(rig.tmp.path(), ANVIL, rig.db())),
                claude: Arc::new(ProfileStore::new(
                    rig.tmp.path(),
                    BootDefaults {
                        model: String::new(),
                        effort: String::new(),
                    },
                    accounts,
                )),
                backends: Vec::new(),
                profiles: None,
            }),
            progress: LiveProgress::new(
                live,
                Settings::default(),
                EditQueue::new(out.clone(), Timing::default()),
            ),
            limit: None,
            usage: None,
            memory: None,
            balance: Arc::new(Balance::new(
                Arc::new(NoHttp),
                String::new(),
                UsageFetcher::monotonic(),
            )),
            skills: Some(rig.skills.clone()),
            eval: None,
            work: None,
            ledger: None,
        });
        let (sender, _queued) = tokio::sync::mpsc::unbounded_channel::<Job>();
        let dispatcher = Dispatcher::new(
            out.clone(),
            None,
            None,
            Box::new(|_, t| t.to_owned()),
            sender,
        )
        .with_commands(commands);
        let mut seen = Vec::new();
        for text in texts {
            let at = Instant::now();
            let asked: Id<MessageMarker> = out
                .send(
                    channel,
                    &Message {
                        content: (*text).to_owned(),
                        ..Message::default()
                    },
                )
                .await
                .expect("post the asking message");
            dispatcher
                .handle(Input::Message(Incoming {
                    id: asked,
                    channel,
                    parent: None,
                    author: Id::new(42),
                    own: false,
                    content: (*text).to_owned(),
                    material: false,
                    title: None,
                }))
                .await;
            let mut after = client
                .channel_messages(channel)
                .after(asked)
                .limit(20)
                .await
                .expect("list messages")
                .models()
                .await
                .expect("decode messages");
            after.sort_by_key(|m| m.id);
            for m in &after {
                assert!(m.author.bot, "a non-bot message landed during the smoke");
                out.delete(MessageRef {
                    channel,
                    message: m.id,
                })
                .await
                .expect("delete reply");
            }
            out.delete(MessageRef {
                channel,
                message: asked,
            })
            .await
            .expect("delete the asking message");
            let replies: Vec<String> = after.into_iter().map(|m| m.content).collect();
            println!(
                "{text}: {} ms, replies {:?}",
                at.elapsed().as_millis(),
                replies
            );
            seen.push(replies);
        }
        seen
    })
}

#[test]
#[ignore = "live: real DeepSeek judge + Discord test channel; run with --ignored"]
fn judge_posts_a_verdict_line_in_the_test_channel() {
    let started = Instant::now();
    let rig = rig();
    let draft = rig.skills_dir.join("smoke-csv-draft");
    std::fs::create_dir_all(&draft).unwrap();
    std::fs::write(
        draft.join("SKILL.md"),
        "---\nname: smoke-csv-draft\ndescription: sum a csv column\nstatus: draft\n\
test_cases: [\"sum the amount column of sales.csv\",\"total the price column in a csv file\"]\n---\n\
## When\nThe user asks for the total of one column in a CSV file.\n## Steps\n\
1. Read the header row and find the column by name.\n2. Parse each row's value as a number, skip blanks.\n\
3. Reply with the sum and the row count.\n## Never\n- Never guess a column that is not in the header.\n",
    )
    .unwrap();
    let seen = drive(&rig, &["!skill judge smoke-csv-draft"]);
    let replies = &seen[0];
    assert!(
        replies[0].starts_with("⏳ กำลังให้ backend รีวิว `smoke-csv-draft` เทียบ 2 test case"),
        "{replies:?}"
    );
    let verdict = replies
        .iter()
        .find(|r| r.contains("VERDICT: "))
        .unwrap_or_else(|| panic!("no VERDICT line: {replies:?}"));
    assert!(
        [
            "✅ VERDICT: pass",
            "⚠️ VERDICT: revise",
            "❌ VERDICT: reject"
        ]
        .iter()
        .any(|p| verdict.starts_with(p)),
        "{verdict}"
    );
    assert!(verdict.contains("`!skill approve smoke-csv-draft`"));
    let skill = Library::new(Some(rig.skills_dir.clone()))
        .load("smoke-csv-draft")
        .unwrap();
    assert!(skill.is_draft(), "judge never approves");
    assert!(skill.meta.contains_key("judge"), "{:?}", skill.meta);
    assert!(skill.meta.contains_key("judged_at"), "{:?}", skill.meta);
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}

#[test]
#[ignore = "live: real DeepSeek teacher + Discord test channel; run with --ignored"]
fn learn_writes_a_real_draft_in_a_temp_data_dir() {
    let started = Instant::now();
    let rig = rig();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let mut conn = rig.db();
    for (i, (prompt, result, status)) in [
        (
            "sum the amount column of sales.csv",
            "Read sales.csv with the csv module, summed `amount`: 1520.50 over 31 rows.",
            "done",
        ),
        (
            "total the price column in orders.csv",
            "Error: column `price ` not found: the header has a trailing space; csv parse failed.",
            "error",
        ),
        (
            "total the price column in orders.csv again",
            "Stripped header whitespace, summed `price`: 980 over 12 rows of the csv.",
            "done",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let turn = Turn {
            job_id: format!("smoke-learn-{i}"),
            channel: rig.channel.get() as i64,
            backend: ANVIL.to_owned(),
            prompt: prompt.to_owned(),
            result: result.to_owned(),
            status: status.to_owned(),
            ..Turn::default()
        };
        record_experience(&mut conn, &turn, now - 60.0 + i as f64, &Limits::default()).unwrap();
    }
    let seen = drive(&rig, &["!learn csv"]);
    let replies = &seen[0];
    assert_eq!(
        replies[0], "⏳ กำลังให้ backend สอนเขียน skill เกี่ยวกับ `csv`...",
        "{replies:?}"
    );
    let done = replies.last().unwrap();
    assert!(done.starts_with("📝 สร้าง skill draft `"), "{replies:?}");
    let name = done.split('`').nth(1).unwrap();
    let path = rig.skills_dir.join(name).join("SKILL.md");
    assert!(path.is_file(), "no draft at {}", path.display());
    let skill = Library::new(Some(rig.skills_dir.clone()))
        .load(name)
        .unwrap();
    assert!(skill.is_draft(), "{:?}", skill.meta);
    assert_eq!(
        skill.meta.get("source").map(String::as_str),
        Some("experience")
    );
    assert!(
        skill
            .meta
            .get("test_cases")
            .is_some_and(|c| c.contains("sales.csv")),
        "{:?}",
        skill.meta
    );
    assert!(!skill.body.trim().is_empty());
    println!("draft {name}: {} body chars", skill.body.len());
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}

/// S7.9 (ROADMAP §4 v2 auto-improve, owner gate A 2026-11-23): a skill pinned through the real
/// `Skills` store reaches each experience row via `Backends::active_skills` + the real
/// `memory_feed::Feed::after_turn`; 10 turns, 5 errors, then the real `Learning::auto(true)` asks
/// the DeepSeek teacher for a `-v2` draft and its notice posts to the test channel.
#[test]
#[ignore = "live: real DeepSeek teacher + Discord test channel; run with --ignored"]
fn a_pinned_failing_skill_gets_a_real_v2_draft() {
    let started = Instant::now();
    let rig = rig();
    let orig = "csv-totals";
    std::fs::create_dir_all(rig.skills_dir.join(orig)).unwrap();
    std::fs::write(
        rig.skills_dir.join(orig).join("SKILL.md"),
        "---\nname: csv-totals\ndescription: Sum a numeric CSV column\n---\nOpen the CSV and add up the column.\n",
    )
    .unwrap();
    let channel = rig.channel.get();
    rig.skills.set_active(channel, &[orig.to_owned()]);
    let pins = rig.backends.active_skills(channel);
    assert_eq!(
        pins.as_deref(),
        Some(&[orig.to_owned()][..]),
        "the pin resolves"
    );
    let settings = config::load(&rig.tmp.path().join("config.toml"), |_| None).unwrap();
    let feed = bot::memory_feed::Feed::open(
        &rig.tmp.path().join("bot.db"),
        &[memory::MIGRATIONS, bot::MIGRATIONS],
        &settings,
        rig.tmp.path().join("traces"),
    )
    .unwrap();
    for i in 0..10 {
        let error = i % 2 == 0;
        let job = format!("smoke-v2-{i}");
        let result = if error {
            "Error: column `price ` not found: the header has a trailing space"
        } else {
            "Summed `price`: 980 over 12 rows"
        };
        feed.after_turn(&bot::memory_feed::FinishedTurn {
            job_id: &job,
            channel,
            backend: ANVIL,
            prompt: "total the price column in orders.csv",
            result,
            error,
            repo: None,
            new_thread: false,
            attempt: 0,
            verified: None,
            state: memory::continuity::ThreadState {
                active_skills: rig.backends.active_skills(channel),
                ..Default::default()
            },
            tokens: serde_json::Value::Null,
            obs: memory::obs::Obs::Missing,
        });
    }
    let stored: i64 = rig
        .db()
        .query_row(
            "SELECT COUNT(*) FROM experience WHERE active_skills = '[\"csv-totals\"]'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored, 10, "every row carries the pin");
    let records = memory::experience::load_experience(&rig.db()).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let stats = bot::learning::skill_fail_stats(&records, orig, now);
    println!("--- S7.9 skill_fail_stats {stats:?}");
    assert_eq!(stats, (10, 5), "v2 sees the pinned skill's turns");
    let learning = rig.skills.learning().expect("learning wired").clone();
    let _one = CHANNEL.lock().unwrap_or_else(PoisonError::into_inner);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let notices = rt.block_on(learning.auto(true));
    println!("--- S7.9 notices {notices:?}");
    let notice = notices
        .iter()
        .find(|n| n.contains("csv-totals-v2"))
        .unwrap_or_else(|| panic!("no v2 notice in {notices:?}"));
    let draft = Library::new(Some(rig.skills_dir.clone()))
        .load("csv-totals-v2")
        .expect("v2 draft written");
    assert!(draft.is_draft(), "{:?}", draft.meta);
    assert_eq!(draft.meta.get("replaces").map(String::as_str), Some(orig));
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(rig.token.clone())),
            SharedRedactor::default(),
        );
        let sent = out
            .send(
                rig.channel,
                &Message {
                    content: format!("smoke S7.9: {notice}"),
                    ..Message::default()
                },
            )
            .await
            .expect("post the notice");
        let client = twilight_http::Client::new(rig.token.clone());
        let back = client
            .message(rig.channel, sent)
            .await
            .expect("read back")
            .model()
            .await
            .expect("decode");
        assert!(back.content.contains("csv-totals-v2"), "{}", back.content);
        out.delete(MessageRef {
            channel: rig.channel,
            message: sent,
        })
        .await
        .expect("delete the notice");
    });
    println!(
        "draft csv-totals-v2: {} body chars; --- total {:.1}s",
        draft.body.len(),
        started.elapsed().as_secs_f64()
    );
}
