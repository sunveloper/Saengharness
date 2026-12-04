//! Live smoke S5.1 (docs/smoke-checks.md): the default `harness` backend through
//! `Backends::run` with the real spawn — this build's `saengharness harness run` on DeepSeek edits a
//! file in a temp git repo (the thread's pending repo); the job phase reads 🟡 while the CLI runs
//! and ✅ after (the card's ⏳ comes from that phase); the job summary card (real tokens + cost)
//! and the reply are posted to the Discord test channel through `send_job_result`, read
//! back and deleted. Unverified: the live ⏳ progress card and the client view. Needs
//! `DEEPSEEK_API_KEY` (env or `.dev/config.toml`) and `.dev/config.toml` with
//! `DISCORD_BOT_TOKEN` + the test channel; refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_harness_backend:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use bot::backends::{ANVIL, AccountEnv, Backends, Deps};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{MessageRef, Out, Twilight, send_job_result};
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::config;
use common::config::keys::StrKey;
use common::redact::SharedRedactor;
use twilight_model::id::Id;

const CID: u64 = 5101;
const JOB: &str = "smoke-s5-1";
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

fn dev_settings() -> config::Settings {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml");
    config::load(&file, |_| None).expect(".dev/config.toml: the owner copies it")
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

#[test]
#[ignore = "live: real z.ai GLM turn + Discord test channel; run with --ignored"]
fn default_harness_backend_edits_a_repo_file_and_posts_the_reply() {
    let dev = dev_settings();
    let key = crate::dev_keys::deepseek_key();
    assert!(
        !key.trim().is_empty(),
        "{KEY} missing in env and .dev/config.toml"
    );

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("notes.txt"), "first line\n").unwrap();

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
    sessions.save_pending_repo(CID, &repo.to_string_lossy());
    let phases = Arc::new(JobPhases::new());
    let during = Arc::new(Mutex::new(String::new()));
    let (seen_phases, seen_line) = (phases.clone(), during.clone());
    let e = models_fake::blank();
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
        phases: phases.clone(),
        snapshots: Arc::new(Snapshots::default()),
        pending: Arc::new(Pending::new(db())),
        exe: env!("CARGO_BIN_EXE_saengharness").into(),
        home: tmp.path().join("home"),
        ctx_db: tmp.path().join("ctx.db"),
        lounge_url: String::new(),
        spawn: Arc::new(move |spec, procs, hooks| {
            *seen_line.lock().unwrap() =
                seen_phases.status_line(JOB, None, None).unwrap_or_default();
            run_cli(spec, procs, hooks)
        }),
        memory: None,
        inject: None,
        feed: None,
    });
    let ledger = Arc::new(bot::turn_usage::Ledger::new(
        db(),
        common::usage::pricing::PricingMap::default(),
    ));
    let backends = backends.with_ledger(ledger.clone());

    let prompt = "Append one new line with the exact text `smoke s5.1 ok` to the file notes.txt \
        in the working directory using your file tools, then reply with one short sentence.";
    let reply = backends.run(ANVIL, prompt, CID, JOB);
    let during = during.lock().unwrap().clone();
    let after = phases.status_line(JOB, None, None).unwrap_or_default();
    let notes = std::fs::read_to_string(repo.join("notes.txt")).unwrap();
    println!("reply: {reply}\nduring: {during}\nafter: {after}\nnotes.txt: {notes:?}");
    // The summary card's tokens from the real usage markers, then turn/thread USD: the first
    // turn of the thread, so both equal the row's cost.
    let stats = backends.take_turn_stats(JOB).expect("turn stats");
    println!("turn stats: {stats:?}");
    assert!(stats.tokens.input + stats.tokens.cache_read > 0 && stats.tokens.output > 0);
    let row_cost = ledger.rows(0)[0].cost_usd.unwrap_or_default();
    assert_eq!(stats.cost, Some((row_cost, ledger.thread_cost(CID))));
    let cost_line = format!(
        "💵 {} · Σ {}",
        bot::turn_usage::usd(row_cost),
        bot::turn_usage::usd(row_cost)
    );
    // The turn's `turn_usage` row: real DeepSeek tokens, priced, tagged with thread + repo.
    let rows = ledger.rows(0);
    println!("turn_usage: {rows:?}");
    assert_eq!(rows.len(), 1, "{rows:#?}");
    let row = &rows[0];
    assert_eq!(
        (
            row.backend.as_str(),
            row.channel_id,
            row.job_id.as_str(),
            row.status.as_str()
        ),
        (ANVIL, CID, JOB, "ok")
    );
    assert!(
        row.calls >= 1 && row.tokens.input + row.tokens.cache_read > 0 && row.tokens.output > 0
    );
    assert!(row.cost_usd.is_some_and(|c| c > 0.0), "{row:?}");
    assert!(
        row.repo.as_deref().is_some_and(|r| !r.is_empty()),
        "{row:?}"
    );
    assert!(
        during.starts_with('🟡') && during.contains("backend (Anvil)"),
        "phase while running: {during}"
    );
    assert!(
        after.starts_with("✅ backend (Anvil)"),
        "phase after: {after}"
    );
    assert!(
        notes.contains("first line") && notes.contains("smoke s5.1 ok"),
        "{notes:?}"
    );
    assert!(
        !reply.trim().is_empty() && !reply.starts_with('⚠') && !reply.starts_with('❌'),
        "{reply}"
    );
    assert!(
        sessions.dir(CID).join("main.json").is_file(),
        "session saved for the next turn"
    );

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
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (delivery, read) = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let card = bot::jobs::summary::summary_embed(&bot::jobs::summary::Summary {
            job_id: JOB.into(),
            backend: ANVIL.into(),
            stats: Some(stats),
            ..Default::default()
        });
        let delivery = send_job_result(&queue, channel, &reply, None, None, Some(card)).await;
        let client = twilight_http::Client::new(token);
        let mut read = Vec::new();
        for id in &delivery.ids {
            let message = client.message(channel, *id).await.expect("fetch reply");
            read.push(message.model().await.expect("decode reply"));
        }
        // One by one: bulk delete needs 2..=100 ids.
        for &message in &delivery.ids {
            out.delete(MessageRef { channel, message })
                .await
                .expect("delete reply");
        }
        (delivery, read)
    });
    println!("posted {} message(s)", delivery.ids.len());
    assert!(
        delivery.error.is_none() && !delivery.ids.is_empty(),
        "{:?}",
        delivery.error
    );
    let card = read[0].embeds[0].description.clone().unwrap_or_default();
    println!("summary card:\n{card}");
    assert!(
        card.contains("⬆️🔥 ") && card.ends_with(&cost_line),
        "{card}"
    );
    let text: Vec<String> = read[1..].iter().map(|m| m.content.clone()).collect();
    assert_eq!(text, delivery.chunks);
}
