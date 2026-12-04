//! Live smoke S7.5 (docs/smoke-checks.md, docs/skills.md): `!skills`, `!skill on|off <name>` and
//! the one-shot `!skill <name> <args>` through the real `Dispatcher` + `Commands` in the Discord
//! test channel. The side turns (prime, cancel) run the real `harness` backend on DeepSeek through
//! `Backends::run` in a temp git repo, so the skill is pinned only after a real backend accepted
//! it. A data-dir skill shows up in the list; a data-dir copy of an embedded skill does not
//! shadow it. Each asking message is a real post, its reactions are read back; every reply is
//! read back and deleted.
//!
//! Unverified: the owner typing in a real client (the gateway feed is covered by
//! `crates/bot/tests/dispatcher.rs`) and the one-shot job's own run (the job consumer is covered
//! by `crates/bot/tests/jobs.rs`; here the queued job is read from the queue). Needs
//! `DEEPSEEK_API_KEY` (env or `.dev/config.toml`) and `.dev/config.toml` with `DISCORD_BOT_TOKEN`
//! and the test channel; refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_skills:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

use bot::backends::{ANVIL, AccountEnv, Backends, Deps};
use bot::balance::Balance;
use bot::claude::account::{AccountHooks, AccountSettings, Accounts};
use bot::claude::profile::{BootDefaults, ProfileStore};
use bot::claude::usage::{HttpReply, UsageFetcher, UsageHttp};
use bot::dispatch::commands::{Commands, JobControl};
use bot::dispatch::{Dispatcher, Incoming, Input, Job};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::live_progress::{LiveProgress, SCHEMA, Settings};
use bot::model_resolve::Models;
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{Message, MessageRef, Out, Twilight};
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::skills::{EMBEDDED, Skills};
use bot::thread_naming;
use bot::watch::Snapshots;
use common::config;
use common::config::keys::StrKey;
use common::redact::SharedRedactor;
use twilight_model::channel::message::EmojiReactionType;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

const KEY: StrKey = crate::dev_keys::DEEPSEEK;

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

/// The real `harness` backend behind `side_turn`; the rest of [`JobControl`] is idle.
struct HarnessJobs {
    backends: Arc<Backends>,
}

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
        channel: u64,
        prompt: String,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send>> {
        let backends = self.backends.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || backends.run(ANVIL, &prompt, channel, ""))
                .await
                .unwrap()
        })
    }
}

/// One step's read-back: the bot replies after the asking message, and its own reactions.
struct Seen {
    replies: Vec<String>,
    reactions: Vec<String>,
}

#[test]
#[ignore = "live: real z.ai GLM turns + Discord test channel; run with --ignored"]
fn skills_list_pin_unpin_and_one_shot_in_the_test_channel() {
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let key = crate::dev_keys::deepseek_key();
    assert!(
        !key.trim().is_empty(),
        "{KEY} missing in env and .dev/config.toml"
    );
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    // Data dir: one extra skill, and a copy of an embedded one that must not shadow it.
    let data_skills = tmp.path().join("skills");
    for (name, desc) in [
        ("smoke-extra", "smoke data-dir skill"),
        ("scrutinize", "SHADOW COPY must not show"),
    ] {
        std::fs::create_dir_all(data_skills.join(name)).unwrap();
        std::fs::write(
            data_skills.join(name).join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {desc}\n---\nReply with the word ok.\n"),
        )
        .unwrap();
    }
    // A Claude Code style skill (oil-ui layout): dir placeholders, a `!`cmd`` line, references/.
    let refs = data_skills.join("smoke-ref").join("references");
    std::fs::create_dir_all(&refs).unwrap();
    std::fs::write(refs.join("tools.md"), "REFERENCE TEXT").unwrap();
    std::fs::write(
        data_skills.join("smoke-ref").join("SKILL.md"),
        "---\nname: smoke-ref\ndescription: smoke claude-style skill\n---\nCheck: !`sh \"${CLAUDE_SKILL_DIR}/x.sh\"` done.\nRun `node <skill>/scripts/a.mjs`. Read [tools](references/tools.md).\n",
    )
    .unwrap();
    let ref_dir = data_skills
        .join("smoke-ref")
        .display()
        .to_string()
        .replace('\\', "/");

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
    sessions.save_pending_repo(channel.get(), &repo.to_string_lossy());
    let e = models_fake::blank();
    let backends = Arc::new(Backends::new(Deps {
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
        spawn: Arc::new(run_cli),
        memory: None,
        inject: None,
        feed: None,
    }));
    let skills = Arc::new(Skills::new(Some(data_skills), db()));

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
        let live = rusqlite::Connection::open_in_memory().unwrap();
        live.execute_batch(SCHEMA).unwrap();
        let commands = Arc::new(Commands {
            goals: None,
            browser: Default::default(),
            bsk: None,
            forget: None,
            sessions: sessions.clone(),
            jobs: Arc::new(HarnessJobs { backends }),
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
            skills: Some(skills.clone()),
            eval: None,
            work: None,
            ledger: None,
        });
        let (sender, mut queued) = tokio::sync::mpsc::unbounded_channel::<Job>();
        let dispatcher = Dispatcher::new(
            out.clone(),
            None,
            None,
            Box::new(|_, t| t.to_owned()),
            sender,
        )
        .with_commands(commands);

        // Posts `text` for real, feeds it to the dispatcher as the owner's message, reads back
        // the replies after it and its reactions, then deletes them all.
        let step = async |text: &str| -> Seen {
            let at = Instant::now();
            let asked: Id<MessageMarker> = out
                .send(
                    channel,
                    &Message {
                        content: text.to_owned(),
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
                    content: text.to_owned(),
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
            let ask = client
                .message(channel, asked)
                .await
                .expect("read the asking message")
                .model()
                .await
                .expect("decode the asking message");
            let reactions = ask
                .reactions
                .iter()
                .filter(|r| r.me)
                .filter_map(|r| match &r.emoji {
                    EmojiReactionType::Unicode { name } => Some(name.clone()),
                    _ => None,
                })
                .collect();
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
            let seen = Seen {
                replies: after.into_iter().map(|m| m.content).collect(),
                reactions,
            };
            println!(
                "{text}: {} ms, reactions {:?}, replies {:?}",
                at.elapsed().as_millis(),
                seen.reactions,
                seen.replies
                    .iter()
                    .map(|r| r.chars().take(120).collect::<String>())
                    .collect::<Vec<_>>()
            );
            seen
        };

        let list = step("!skills").await;
        let all = list.replies.join("\n");
        for (name, _) in EMBEDDED {
            assert!(
                all.contains(&format!("`{name}`")),
                "{name} missing in !skills"
            );
        }
        assert!(
            all.contains("`smoke-extra` — smoke data-dir skill"),
            "data-dir skill missing"
        );
        assert!(
            !all.contains("SHADOW COPY"),
            "data-dir copy shadowed an embedded skill"
        );

        let on = step("!skill on scrutinize").await;
        assert_eq!(
            on.replies,
            ["✅ เปิด skill `scrutinize` (ค้างไว้ทั้งเธรด)"],
            "the ⏳ notice is deleted, only the result stays"
        );
        assert_eq!(on.reactions, ["✅"]);
        assert_eq!(skills.active(channel.get()), ["scrutinize"]);

        let off = step("!skill off scrutinize").await;
        assert_eq!(off.replies, ["✅ ปิด skill `scrutinize` แล้ว"]);
        assert!(skills.active(channel.get()).is_empty());

        let once = step("!skill smoke-extra hello").await;
        assert!(once.replies.is_empty(), "a one-shot posts no reply itself");
        assert_eq!(once.reactions, ["⏳"]);
        let job = queued.try_recv().expect("one-shot job queued");
        assert_eq!(job.prompt, "Reply with the word ok.\n\nhello");
        assert_eq!(job.channel, channel);
        // The host queues it as a plain job tied to the asking message (dispatch/skill_host.rs).
        assert_eq!(job.message.map(|m| m.channel), Some(channel));
        assert!(!job.new_thread && job.repo.is_none() && job.backend.is_none());

        let claude_style = step("!skill smoke-ref go").await;
        assert_eq!(claude_style.reactions, ["⏳"]);
        let job = queued.try_recv().expect("claude-style one-shot job queued");
        assert_eq!(
            job.prompt,
            format!(
                "Check:  done.\nRun `node {ref_dir}/scripts/a.mjs`. Read [tools]({ref_dir}/references/tools.md).\n\ngo"
            ),
            "dir resolved, !`cmd` dropped, references/ not grafted"
        );
    });
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}
