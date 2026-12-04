//! Live smoke S7.2 (docs/smoke-checks.md, docs/prompt-eval.md): one prompt-eval suite run for
//! real. A temp one-prompt suite goes through `EvalUi::drive` over the real `Backends` (real
//! spawn of this build's `saengharness harness run`): target `harness:openai` writes the artifact,
//! judge `harness` scores it against the rubric. The progress card is posted to the Discord test
//! channel, edited in place and ends as the scored summary; it is read back (not ephemeral,
//! title `🧪 Prompt eval — สรุป`), the `eval_runs` row holds a score, then the card is deleted.
//!
//! Needs `.dev/config.toml` (or env) with `DISCORD_BOT_TOKEN`, the test channel,
//! `DEEPSEEK_API_KEY`, `[provider_zai]` (z.ai, model `GLM-5.3-Flash`;
//! `smoke_harness_providers::zai`). A value that is empty or the placeholder `required` fails fast, before any
//! spawn; refuses env `DISCORD_CHANNEL_ID` (the hosting bot's). Secrets are never printed.
//! Unverified: a real client click on the `!eval` card (unit-tested in
//! `crates/bot/tests/prompt_eval_ui.rs` and `crates/bot/tests/commands.rs`).
//! Run: `cargo test -p saengharness --test all smoke_prompt_eval:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use bot::backends::{AccountEnv, Backends, Deps};
use bot::job_phase::JobPhases;
use bot::jobs::RunBackend;
use bot::kill_job::JobProcs;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::model_resolve::Models;
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{MessageRef, Out, Twilight};
use bot::prompt_eval::{Config, Eval, EvalHost, MODE_CALIBRATION, MODE_SUITE};
use bot::prompt_eval_ui::EvalUi;
use bot::prompt_eval_ui::host::LiveHost;
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::config;
use common::config::keys::StrKey;
use common::redact::SharedRedactor;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

const SUMMARY_TITLE: &str = "🧪 Prompt eval — สรุป";
const PROMPT: &str = "Create the file circle.svg in the current directory: a standalone SVG \
    (xmlns + viewBox) with one red circle in the middle. Write only that file; do not run tests.";
const RUBRIC: &str = r#"{"version":1,"criteria":[
  {"key":"valid_svg","max":50,"what":"circle.svg exists and is well-formed SVG with xmlns and a viewBox."},
  {"key":"red_circle","max":50,"what":"It draws one red circle roughly in the middle of the viewBox."}
]}"#;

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
    config::load(&file, |_| None).expect(".dev/config.toml missing: the owner copies it in")
}

/// Env first, then `.dev/config.toml`. Empty or the placeholder `required` fails fast; the value
/// is never printed.
fn require(dev: &config::Settings, key: StrKey) -> String {
    let value = std::env::var(key.name)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| dev.str(key));
    let value = value.trim().to_owned();
    assert!(
        !value.is_empty() && !value.eq_ignore_ascii_case("required"),
        "{key} is empty or the placeholder \"required\" in env and .dev/config.toml; \
         the owner must fill it before this smoke can run"
    );
    value
}

fn test_channel(dev: &config::Settings) -> (String, Id<ChannelMarker>) {
    let token = require(dev, TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    let channel = channel.trim();
    assert!(
        !channel.is_empty() && !channel.eq_ignore_ascii_case("required"),
        "{CHANNEL_KEY} is empty or the placeholder \"required\" in .dev/config.toml"
    );
    assert!(
        channel != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.parse().expect("test channel id is not a number"));
    (token, channel)
}

#[test]
#[ignore = "live: real harness + z.ai turns, Discord test channel; run with --ignored"]
fn suite_run_edits_the_progress_card_into_the_scored_summary() {
    let dev = dev_settings();
    // Fail fast: every value checked before anything spawns or posts.
    let (token, channel) = test_channel(&dev);
    let key = crate::dev_keys::DEEPSEEK;
    let map: HashMap<String, String> = [(key.to_string(), crate::dev_keys::deepseek_key())].into();

    let tmp = tempfile::tempdir().unwrap();
    let suite = tmp.path().join("suite");
    std::fs::create_dir_all(suite.join("rubrics")).unwrap();
    std::fs::write(suite.join("red-circle.md"), PROMPT).unwrap();
    std::fs::write(suite.join("rubrics").join("red-circle.json"), RUBRIC).unwrap();
    let runs_dir = tmp.path().join("eval-runs");

    let settings = config::load(&tmp.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap();
    // M10.4b: turns run a profile; seed it from the old keys like boot does (boot always has
    // a config.toml; the temp dir has none yet).
    std::fs::write(settings.config_file(), "").unwrap();
    bot::profiles::seed(settings.config_file(), &settings).unwrap();
    crate::smoke_harness_providers::add_zai(settings.config_file());
    let db_path = tmp.path().join("bot.db");
    let db = || common::store::open(&db_path, &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), "anvil", db()));
    let e = models_fake::blank();
    let models = Arc::new(Models {
        profiles: None,
        ..e.models
    });
    let rules = Arc::new(Rules::new(
        tmp.path().into(),
        tmp.path().join("home"),
        false,
        "",
        "",
    ));
    let procs = Arc::new(JobProcs::default());
    let backends: Arc<dyn RunBackend> = Arc::new(Backends::new(Deps {
        settings: Arc::new(settings),
        sessions: sessions.clone(),
        models: models.clone(),
        accounts: Arc::new(NoAccounts),
        rules: rules.clone(),
        procs: procs.clone(),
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

    let store = Arc::new(Eval::new(db(), models.clone()));
    let owner = channel.get();
    assert!(
        store.set_target(owner, "anvil:openai").is_some(),
        "target refused"
    );
    assert!(store.set_judge(owner, "anvil").is_some(), "judge refused");
    let host: Arc<dyn EvalHost> = Arc::new(LiveHost {
        backend: backends,
        sessions,
        models,
        rules,
        procs,
        store: store.clone(),
        http: reqwest::Client::new(),
    });

    let rt = tokio::runtime::Runtime::new().unwrap();
    let started = Instant::now();
    let posted = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let ui = Arc::new(EvalUi::new(
            store.clone(),
            Config::new(&suite, &runs_dir),
            host,
            queue,
            None,
        ));
        ui.drive(channel, MODE_SUITE, None).await;
        let client = twilight_http::Client::new(token);
        let latest = client
            .channel_messages(channel)
            .limit(5)
            .await
            .expect("list messages")
            .models()
            .await
            .expect("decode messages");
        let card = latest
            .into_iter()
            .find(|m| {
                m.author.bot
                    && m.embeds
                        .first()
                        .and_then(|e| e.title.as_deref())
                        .is_some_and(|t| t.starts_with("🧪 Prompt eval"))
            })
            .expect("the eval card in the test channel");
        // Only the bot's own card is ever deleted.
        out.delete(MessageRef {
            channel,
            message: card.id,
        })
        .await
        .expect("delete card");
        card
    });
    println!(
        "--- run {:.1} s, card embeds {:?}",
        started.elapsed().as_secs_f64(),
        posted.embeds.first().map(|e| (&e.title, &e.description))
    );
    assert!(
        posted.flags.is_none_or(|f| f.bits() & 64 == 0),
        "card is ephemeral"
    );
    assert_eq!(
        posted.embeds.first().and_then(|e| e.title.as_deref()),
        Some(SUMMARY_TITLE),
        "the progress card did not end as the scored summary"
    );
    assert!(
        posted.edited_timestamp.is_some(),
        "the card was posted, never edited in place"
    );
    let runs = store.runs();
    let (run_dir, record) = runs.first().expect("an eval_runs row");
    println!("run row {run_dir}: score {:?}", record.get("score"));
    assert!(
        record
            .get("score")
            .and_then(serde_json::Value::as_i64)
            .is_some(),
        "the run row holds no score: {record}"
    );
    assert!(Path::new(run_dir).is_dir(), "run folder missing: {run_dir}");
}

/// Never reached: the refused and no-reference runs below stop before any backend turn.
struct NoHost;

impl EvalHost for NoHost {
    fn run(&self, _: &str, _: &str, _: u64, _: &str) -> Result<String, String> {
        unreachable!("no backend turn in this smoke")
    }
    fn prepare_session(&self, _: u64) -> Result<std::path::PathBuf, String> {
        unreachable!("no backend turn in this smoke")
    }
    fn session_dir(&self, _: u64) -> std::path::PathBuf {
        unreachable!("no backend turn in this smoke")
    }
    fn apply_pick(&self, _: u64, _: &str, _: Option<&str>, _: Option<&str>, _: Option<&str>) {}
    fn set_repo(&self, _: u64, _: &Path) {}
    fn rules_section(&self, _: &str) -> (String, Option<String>, Option<String>) {
        (String::new(), None, None)
    }
    fn kill_job(&self, _: &str) {}
    fn take_job_logs(&self, _: &str) -> Option<(String, String)> {
        None
    }
    fn local_url(&self, _: &str) -> Option<String> {
        None
    }
    fn llamacpp_models(&self, _: &str) -> Option<serde_json::Value> {
        None
    }
    fn store_run(&self, _: &serde_json::Value) -> Result<(), String> {
        Ok(())
    }
}

/// S11.58: `EvalUi::drive` over the real Discord test channel without any model turn (no LLM
/// cost). A missing suite dir is refused with the problem text; a calibration with no
/// reference build posts the progress card and edits it in place into the error text with its
/// embeds cleared. Both are read back, then deleted (only this bot's own messages).
#[test]
#[ignore = "live: Discord test channel, no LLM; run with --ignored"]
fn drive_refusal_and_calibration_error_land_in_the_test_channel() {
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("no-such-suite");
    let suite = tmp.path().join("suite");
    std::fs::create_dir_all(&suite).unwrap();
    std::fs::write(suite.join("red-circle.md"), PROMPT).unwrap();
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let models = Arc::new(models_fake::blank().models);
    let store = Arc::new(Eval::new(db, models));

    let rt = tokio::runtime::Runtime::new().unwrap();
    let started = Instant::now();
    let (refused, ended) = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let host: Arc<dyn EvalHost> = Arc::new(NoHost);
        let ui_for = |dir: &Path| {
            Arc::new(EvalUi::new(
                store.clone(),
                Config::new(dir, &tmp.path().join("eval-runs")),
                host.clone(),
                EditQueue::new(out.clone(), Timing::default()),
                None,
            ))
        };
        ui_for(&missing).drive(channel, MODE_SUITE, None).await;
        let calibration = ui_for(&suite);
        calibration
            .clone()
            .drive(channel, MODE_CALIBRATION, None)
            .await;
        calibration
            .queue()
            .drain(Some(std::time::Duration::from_secs(10)))
            .await;

        let client = twilight_http::Client::new(token);
        let latest = client
            .channel_messages(channel)
            .limit(10)
            .await
            .expect("list messages")
            .models()
            .await
            .expect("decode messages");
        let pick = |needle: &str| {
            latest
                .iter()
                .find(|m| m.author.bot && m.content.contains(needle))
                .cloned()
        };
        let refused = pick(&missing.display().to_string());
        let ended = pick("reference build");
        for m in [&refused, &ended].into_iter().flatten() {
            out.delete(MessageRef {
                channel,
                message: m.id,
            })
            .await
            .expect("delete message");
        }
        (refused, ended)
    });
    println!("--- {:.1} s", started.elapsed().as_secs_f64());
    let refused = refused.expect("the refusal text in the test channel");
    assert!(refused.content.starts_with("❌ ไม่พบโฟลเดอร์ prompt suite"));
    assert!(
        refused.embeds.is_empty(),
        "a refusal posts no progress card"
    );
    let ended = ended.expect("the progress card ended as the error text");
    assert!(
        ended.content.starts_with("❌ ยังไม่มี reference build"),
        "{}",
        ended.content
    );
    assert!(ended.embeds.is_empty(), "the start embed was cleared");
    assert!(
        ended.edited_timestamp.is_some(),
        "the card was posted, never edited in place"
    );
    for m in [&refused, &ended] {
        assert!(m.flags.is_none_or(|f| f.bits() & 64 == 0), "ephemeral");
    }
}
