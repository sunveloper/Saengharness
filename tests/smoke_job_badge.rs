//! Live smokes S8.17 + S9.27 (docs/smoke-checks.md, docs/jobs.md "Job summary"): the job summary
//! card posted before the answer. A real Discord thread in the test channel; `Jobs` with the real
//! `Out` and live progress; the backend is the real `Backends` running a DeepSeek harness turn in a
//! thread whose pending repo is a temp `.claude` dir. Reads the thread back: the `✅ Job <id>`
//! embed names `🤖 Anvil ▸ DeepSeek ▸ DeepSeek-V4.1-Flash-1017` (seeded profile, M10.4e), no repo
//! folder, the turn's real `⬆️🔥` tokens (no ledger here, so no `💵` line; S5.1 covers cost); the
//! answer is the next message. Deletes
//! the thread and its starter message. Unverified: claude/agy cards (quota), a real client view.
//! Needs `[provider_zai]` in `.dev/config.toml` (`dev_keys::live_env` / `pin_live`), `DISCORD_BOT_TOKEN` and the test channel
//! in `.dev/config.toml`; refuses env `DISCORD_CHANNEL_ID` (the hosting bot's channel).
//! Second test: the claude card's account and limit lines. Real `Accounts` in a temp home
//! (`.claude-2` with its own `.claude.json` email), thread pinned there while new threads get
//! account 1; `summary_embed` with `mask_email(account_label(thread_account))` and the account's
//! `usage_limits` (93/61, payload hook stubbed) sent by `send_job_result` before an answer, both
//! read back, deleted. Unverified: a real claude turn (quota), a live usage fetch.
//! Run: `cargo test --test all smoke_job_badge:: -- --ignored --nocapture`.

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
use common::config::keys::{self, StrKey};
use common::redact::SharedRedactor;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

const KEY: StrKey = crate::dev_keys::DEEPSEEK;
/// The rig's z.ai profile (`dev_keys::pin_live`: profile `openai`, model `GLM-5.3-Flash`) on a
/// direct turn (`[orchestrator] enabled` pinned off: an orchestrator turn adds `🎼 Orchestrator`).
const MODEL_LINE: &str = "🤖 Anvil ▸ openai ▸ GLM-5.3-Flash\n⏱️ ";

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

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: DeepSeek turn + real Discord thread; run with --ignored"]
async fn the_answer_header_names_backend_and_model_without_folder() {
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
    let repo = tmp.path().join(".claude");
    std::fs::create_dir_all(&repo).unwrap();
    let map: HashMap<String, String> = [
        (KEY.to_string(), key.clone()),
        (keys::ORCHESTRATOR_ENABLED.name.to_string(), "false".into()),
    ]
    .into();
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
        Arc::new(Twilight::new(token.clone())),
        SharedRedactor::default(),
    );
    let starter = out
        .send(
            channel,
            &Message {
                content: "smoke S8.17: job badge".into(),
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
        .create_thread_from_message(starter, "smoke S8.17")
        .await
        .expect("create thread");
    sessions.save_pending_repo(thread.get(), &repo.to_string_lossy());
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
        backend: backends,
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
            prompt: "Reply DONE.".into(),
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

    // Newest first: reverse to posting order.
    let mut posted = twilight_http::Client::new(token)
        .channel_messages(thread)
        .limit(20)
        .await
        .expect("read thread")
        .models()
        .await
        .expect("decode thread");
    posted.reverse();
    let _ = out.delete_channel(thread).await;
    let _ = out.delete(starter).await;

    let at = posted
        .iter()
        .position(|m| {
            m.embeds
                .first()
                .and_then(|e| e.title.as_deref())
                .is_some_and(|t| t.starts_with("✅ Job "))
        })
        .unwrap_or_else(|| panic!("no ✅ Job card in the thread: {posted:#?}"));
    let card = posted[at].embeds[0].description.clone().unwrap_or_default();
    let answer = posted.get(at + 1).map(|m| m.content.clone());
    println!("summary card:\n{card}\nanswer: {answer:?}");
    assert!(card.starts_with(MODEL_LINE), "model line: {card}");
    assert!(!card.contains("📁"), "folder shown for harness: {card}");
    assert!(
        !card.contains("\n\n\n") && card.contains("\n\n⬆️🔥 `") && card.contains("\n⬇️🔥 `"),
        "tokens: {card}"
    );
    assert!(
        answer.is_some_and(|a| !a.is_empty()),
        "no answer after the card"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: posts a claude badge to the test channel; run with --ignored"]
async fn the_claude_badge_names_the_threads_own_account_masked() {
    use bot::claude::account::{AccountHooks, AccountSettings, Accounts};
    const THREAD: u64 = 4343;
    let started = Instant::now();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let settings =
        config::load(&root.join(".dev").join("config.toml"), |_| None).expect(".dev/config.toml");
    let token = settings.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = settings.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel: Id<ChannelMarker> = Id::new(channel.trim().parse().expect("test channel id"));
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let spare = home.join(".claude-2");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::create_dir_all(&spare).unwrap();
    std::fs::write(
        spare.join(".claude.json"),
        r#"{"oauthAccount":{"emailAddress":"someone.else@example.com"}}"#,
    )
    .unwrap();
    let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let acc = Accounts::new(
        home.clone(),
        AccountSettings::default(),
        conn,
        AccountHooks {
            // The usage endpoint needs a live login; the payload is the API's shape.
            payload: Arc::new(|_: &str| {
                Some(serde_json::json!({
                    "five_hour": {"utilization": 93.0},
                    "seven_day": {"utilization": 61.0}
                }))
            }),
            ..AccountHooks::default()
        },
    );
    let dir = acc.add_dir(&spare.to_string_lossy()).expect("add_dir");
    acc.set_thread_dir(THREAD, &dir)
        .expect("thread bound to .claude-2");
    assert_ne!(
        acc.effective_dir(),
        dir,
        "new threads get account 1; this one stays"
    );
    let account =
        bot::claude::account_ui::mask_email(&acc.account_label(&acc.thread_account(Some(THREAD))));
    let limits = acc.usage_limits(&acc.thread_account(Some(THREAD)));
    let card = bot::jobs::summary::summary_embed(&bot::jobs::summary::Summary {
        job_id: "smoke001".into(),
        secs: 3,
        backend: "claude".into(),
        model: Some("opus".into()),
        effort: Some("xhigh".into()),
        account: Some(account),
        limits,
        ..Default::default()
    });
    let want = "🤖 Claude ▸ Opus 5.5 ▸ 🎚️ Extra\n\
        👤 som...lse@example.com · 📁 .claude-2 · ⏱️ 3s\n\n\
        ⏳ 5h ▰▰▰▰▰▰▰▰▰▱ 93%\n\
        📅 7d ▰▰▰▰▰▰▱▱▱▱ 61%";
    assert_eq!(card.description.as_deref(), Some(want));
    let out = Out::new(
        Arc::new(Twilight::new(token.clone())),
        SharedRedactor::default(),
    );
    let queue = bot::out::edit_queue::EditQueue::new(out.clone(), Timing::default());
    let delivery =
        bot::out::send_job_result(&queue, channel, "S9.27 answer", None, None, Some(card)).await;
    assert!(delivery.error.is_none(), "{:?}", delivery.error);
    let client = twilight_http::Client::new(token);
    let mut read = Vec::new();
    for &message in &delivery.ids {
        let m = client
            .message(channel, message)
            .await
            .expect("fetch")
            .model()
            .await
            .expect("decode");
        read.push(m);
        out.delete(MessageRef { channel, message })
            .await
            .expect("delete");
    }
    assert_eq!(read.len(), 2, "card then answer");
    let embed = &read[0].embeds[0];
    assert_eq!(embed.title.as_deref(), Some("✅ Job smoke001"));
    assert_eq!(embed.description.as_deref(), Some(want));
    assert_eq!(embed.color, Some(bot::jobs::summary::DONE_COLOR));
    assert_eq!(read[1].content, "S9.27 answer");
    println!(
        "card read back:\n{want}\n{:.1}s",
        started.elapsed().as_secs_f64()
    );
}
