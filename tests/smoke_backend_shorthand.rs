//! Live smoke S5.22 (docs/smoke-checks.md, docs/dispatch.md `!<key>` backend shorthand):
//! the real `Dispatcher` + `Commands` over a real `SessionStore` (temp data dir) and the real
//! Discord delivery path in the test channel: `!gmeini` (typo) switches the channel to agy,
//! `!gemnii` answers "already", `!claude` in a thread is refused, `!backend nope` and the retired
//! `!codex` list `anvil (Recommend)` first (owner 2026-11-06), the retired `!usage` points to
//! `!tokens`, `!tokens --by backend` renders a temp `turn_usage` ledger row (`usage_report`), and
//! `!browser status` posts the read-only setup summary of this machine (`common::browser_status`
//! under the shipped `[browser]` defaults; S11.19). Last, `!worktree handoff fix` (the removed
//! t3-1 command, owner 2026-11-23) posts nothing (S11.212).
//! Each reply is read back from Discord, compared with the store and deleted.
//!
//! Unverified: the owner typing the message in a real client (the gateway feed is covered by
//! `crates/bot/tests/dispatcher.rs`). Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_backend_shorthand:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use bot::balance::Balance;
use bot::claude::account::{AccountHooks, AccountSettings, Accounts};
use bot::claude::profile::{BootDefaults, ProfileStore};
use bot::claude::usage::{HttpReply, UsageFetcher, UsageHttp};
use bot::dispatch::commands::{Commands, JobControl};
use bot::dispatch::{Dispatcher, Incoming, Input};
use bot::kill_job::JobProcs;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::live_progress::{LiveProgress, SCHEMA, Settings};
use bot::model_resolve::Models;
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{MessageRef, Out, Twilight};
use bot::session::SessionStore;
use bot::thread_naming;
use common::config;
use common::redact::SharedRedactor;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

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

/// The real session store behind the backend part of [`JobControl`]; the rest is idle.
struct StoreJobs(SessionStore);

impl JobControl for StoreJobs {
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
    fn backend(&self, channel: u64) -> String {
        self.0.get_backend(channel).to_owned()
    }
    fn set_backend(&self, channel: u64, backend: &str) -> bool {
        self.0.set_backend(channel, backend)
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

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn backend_shorthand_switches_by_typo_and_posts_the_replies() {
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), "claude", db()));
    let jobs = Arc::new(StoreJobs(SessionStore::new(tmp.path(), "claude", db())));
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let accounts = Arc::new(Accounts::new(
            tmp.path().join("home"),
            AccountSettings::default(),
            db(),
            AccountHooks::default(),
        ));
        let ledger = Arc::new(bot::turn_usage::Ledger::new(db(), Default::default()));
        ledger.record(&bot::turn_usage::Row {
            ts: chrono::Local::now().timestamp(),
            channel_id: channel.get(),
            backend: "anvil".into(),
            model: Some("deepseek-v4-flash".into()),
            calls: 2,
            cost_usd: Some(0.0123),
            status: "ok".into(),
            ..Default::default()
        });
        let q = bot::usage_report::parse("--by backend", chrono::Local::now(), None).unwrap();
        let tokens = bot::usage_report::render(&bot::usage_report::report(&ledger.rows(q.since), &q), &q);
        // `here` = this channel: the report plus the harness total the answer header shows.
        let q = bot::usage_report::parse("here", chrono::Local::now(), Some(channel.get())).unwrap();
        let here = bot::usage_report::render(&bot::usage_report::report(&ledger.rows(q.since), &q), &q)
            + &bot::usage_report::thread_total_line(ledger.thread_cost(channel.get()));
        assert!(here.ends_with("harness thread total $0.0123 (all time)"), "{here}");
        let shipped = config::load(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml"),
            |_| None,
        )
        .unwrap();
        let browser = bot::dispatch::commands::browser_inputs(&shipped);
        let status = common::browser_status::probe(&browser).render();
        println!("--- browser status
{status}");
        let live = rusqlite::Connection::open_in_memory().unwrap();
        live.execute_batch(SCHEMA).unwrap();
        let commands = Arc::new(Commands {
            goals: None,
            // The real machine's bsk / Chrome under the shipped `[browser]` defaults.
            browser: browser.clone(),
            bsk: None,
            forget: None,
            sessions: Arc::new(SessionStore::new(tmp.path(), "claude", db())),
            jobs: jobs.clone(),
            procs: Arc::new(JobProcs::default()),
            accounts: accounts.clone(),
            models: Arc::new(Models {
                threads: sessions,
                claude: Arc::new(ProfileStore::new(
                    tmp.path(),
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
            skills: None,
            eval: None,
            work: None,
            ledger: Some(ledger),
        });
        let (sender, _jobs) = tokio::sync::mpsc::unbounded_channel();
        // No main channel: a non-main channel gets the "switched" reply (the main one repaints
        // the dashboard silently).
        let dispatcher = Dispatcher::new(out.clone(), None, None, Box::new(|_, t| t.to_owned()), sender)
            .with_commands(commands);
        let gemini = thread_naming::label("agy");
        let claude = thread_naming::label("claude");
        let steps = [
            (
                "!gmeini",
                None,
                format!(
                    "✅ เปลี่ยน backend ของช่องนี้เป็น `{gemini}` แล้ว\nเธรดใหม่จะใช้ backend นี้ — เธรดที่เปิดไว้แล้วยังใช้ของเดิม"
                ),
            ),
            ("!gemnii", None, format!("ℹ️ ช่องนี้ใช้ `{gemini}` อยู่แล้ว")),
            (
                "!claude",
                Some(Id::new(1)),
                format!(
                    "ℹ️ Thread นี้ผูกกับ `{gemini}` ไว้แล้ว คำสั่งเปลี่ยน backend มีผลเฉพาะช่องหลัก ไม่มีผลใน thread"
                ),
            ),
            ("!usage", None, bot::retired::usage().to_owned()),
            // Owner 2026-11-06: the usage line and the retired note mark anvil `(Recommend)`.
            (
                "!backend nope",
                None,
                format!(
                    "ใช้: `!backend anvil` (Recommend), `!backend claude`, `!backend agy` (ตอนนี้ใช้ `{gemini}`)"
                ),
            ),
            (
                "!codex",
                None,
                "❌ `!codex` — backend `codex` ถูกถอดออกจาก Saengharness แล้ว — เหลือ anvil (Recommend) / claude / agy; พิมพ์ `!backend <ชื่อ>` เลือกใหม่"
                    .to_owned(),
            ),
            ("!tokens --by backend", None, format!("```
{tokens}
```")),
            ("!tokens here", None, format!("```
{here}
```")),
            // Read-only, any backend (agy here): the same report `probe` gave above.
            (
                "!browser status",
                None,
                format!("🧭 **browser status**
```text
{status}
```"),
            ),
        ];
        for (n, (text, parent, expected)) in steps.iter().enumerate() {
            let step = Instant::now();
            dispatcher
                .handle(Input::Message(Incoming {
                    id: Id::new(1_000 + n as u64),
                    channel,
                    parent: *parent,
                    author: Id::new(42),
                    own: false,
                    content: (*text).to_owned(),
                    material: false,
                    title: None,
                }))
                .await;
            let latest = client
                .channel_messages(channel)
                .limit(1)
                .await
                .expect("list messages")
                .models()
                .await
                .expect("decode messages");
            let posted = latest.first().expect("a reply was posted");
            // Only the bot's own reply is ever deleted.
            assert!(posted.author.bot, "latest message is not the bot's");
            out.delete(MessageRef {
                channel,
                message: posted.id,
            })
            .await
            .expect("delete reply");
            println!(
                "{text}: read back {:?} in {} ms, store = {}",
                posted.content,
                step.elapsed().as_millis(),
                jobs.backend(channel.get())
            );
            assert_eq!(&posted.content, expected);
        }
        assert_eq!(jobs.backend(channel.get()), "agy");
        assert_ne!(gemini, claude);
        // Owner 2026-11-23: `!worktree handoff` was removed; the text is no command any more and
        // posts nothing to the real channel (no card, no error reply).
        let before = client
            .channel_messages(channel)
            .limit(1)
            .await
            .expect("list messages")
            .models()
            .await
            .expect("decode messages")
            .first()
            .map(|m| m.id);
        dispatcher
            .handle(Input::Message(Incoming {
                id: Id::new(2_000),
                channel,
                parent: None,
                author: Id::new(42),
                own: false,
                content: "!worktree handoff fix".to_owned(),
                material: false,
                title: None,
            }))
            .await;
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        let after = client
            .channel_messages(channel)
            .limit(1)
            .await
            .expect("list messages")
            .models()
            .await
            .expect("decode messages")
            .first()
            .map(|m| m.id);
        assert_eq!(after, before, "!worktree posted a reply");
        println!("!worktree handoff fix: nothing posted");
    });
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}
