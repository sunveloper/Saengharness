//! Live smoke (owner 2026-11-11, answer B): the OpenCode Go 5h/7d/1m bars.
//!
//! The Go lane has no documented usage endpoint, so the bot probes `GET <base>/usage` with the
//! provider's key and falls back to its own ledger when the answer is not a JSON payload of
//! percentages. This smoke runs the probe for real (`.dev/config.toml`'s
//! `[provider_opencode_go] api_key`, else `SAENGHARNESS_SMOKE_OPENCODE_KEY`) and proves the fallback
//! path a missing endpoint hits: `None`, and the ledger math still draws three bars.
//!
//! S11.159 (owner 2026-11-12, answer A): the ⏳ card of a Go thread draws the same three bars the
//! summary card does. A `Backends` rig with the real Go provider and one ledger row builds the
//! card's meter (`card_meter`: one `opencode_windows` read, the real gateway merged with the
//! ledger), renders `progress_embed`, posts it to the Discord test channel through the real
//! `Out`, reads it back and deletes it. Unverified: the 1 s live edits in a real client.
//! Owner 2026-11-19: both smokes also check each window's `resetsAt` and the `· ↻ <left>` suffix.
//!
//! Run: `cargo test --test all smoke_opencode_usage:: -- --ignored --nocapture`
//! ([opencode-go](../docs/opencode-go.md#usage-bars-owner-2026-11-11), S11.158, S11.159).

use std::sync::Arc;

use bot::backends::{ANVIL, AccountEnv, Backends, Deps};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::live_progress::progress_embed;
use bot::model_resolve::Models;
use bot::opencode_usage;
use bot::out::{Message, MessageRef, Out, Twilight};
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::turn_usage::Ledger;
use bot::watch::Snapshots;
use common::config;
use common::redact::SharedRedactor;

use crate::models_fake;

const CID: u64 = 5159;
const JOB: &str = "smoke-s11-159";
const GO_BASE: &str = "https://opencode.ai/zen/go/v1";
const GO_MODEL: &str = "deepseek-v4.1-flash";

#[tokio::test]
#[ignore = "live: the real OpenCode Go gateway with the owner's key; run with --ignored"]
async fn the_go_usage_endpoint_answers_or_the_ledger_draws_the_bars() {
    let key = crate::smoke_opencode_go::live_api_key();
    let url = opencode_usage::endpoint(GO_BASE).expect("an endpoint");
    assert_eq!(url, "https://opencode.ai/zen/go/v1/usage");

    let probed = opencode_usage::fetch(&url, &key).await;
    // Owner 2026-11-19: the gateway answers `{"usage": {"rolling", "weekly", "monthly"}}`; a
    // missed name left the 5 h bar to the ledger (73 % on the card, ~5 % on the plan page).
    let gateway = probed.expect("the Go gateway answers its usage payload");
    assert!(
        gateway.five_hour.is_some() && gateway.seven_day.is_some() && gateway.month.is_some(),
        "every window from the gateway itself: {gateway:?}"
    );
    // Owner 2026-11-19: every window carries its `resetsAt`, in the future.
    let now = chrono::Utc::now().timestamp();
    let r = gateway.resets;
    for (name, at) in [("5h", r.five_hour), ("7d", r.seven_day), ("1m", r.month)] {
        assert!(at.is_some_and(|at| at > now), "{name} reset: {r:?}");
    }
    let missing = opencode_usage::fetch("https://opencode.ai/zen/go/v1/no-such-usage", &key).await;
    assert_eq!(
        missing, None,
        "a missing endpoint must answer nothing, so the ledger fallback draws the bars"
    );

    let now = chrono::Utc::now().timestamp();
    let rows = [(now - 60, 1.0)];
    let fallback = opencode_usage::from_ledger(&rows, now, 20.0).expect("three bars");
    assert_eq!(
        fallback.five_hour,
        Some(25),
        "the $4 5-hour cap of a $20 plan"
    );
    assert!(fallback.seven_day.is_some() && fallback.month.is_some());

    println!("ok: probe={probed:?}, a missing endpoint answers none, fallback={fallback:?}");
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

/// The ⏳ card of a Go thread, built the way a job builds it (`card_meter` → `job_renderer`'s
/// `head.limits`), posted for real and read back with `⏳ 5h`, `📅 7d` and `🗓 1m`.
#[test]
#[ignore = "live: the real OpenCode Go gateway + Discord test channel; run with --ignored"]
fn the_go_progress_card_posts_the_three_bars_and_reads_them_back() {
    let key = crate::smoke_opencode_go::live_api_key();
    let dev = crate::smoke_harness_providers::dev_settings();
    let (token, channel) = crate::smoke_harness_providers::test_channel(&dev);

    let tmp = tempfile::tempdir().unwrap();
    let settings = config::load(&tmp.path().join("config.toml"), |_| None).unwrap();
    std::fs::write(settings.config_file(), "").unwrap();
    bot::profiles::seed(settings.config_file(), &settings).unwrap();
    bot::profiles::add(
        settings.config_file(),
        bot::opencode_go::PROVIDER,
        GO_BASE,
        &key,
        GO_MODEL,
        None,
    )
    .unwrap();
    let db_path = tmp.path().join("bot.db");
    let db = || common::store::open(&db_path, &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), ANVIL, db()));
    sessions.prepare(CID).unwrap();
    std::fs::write(
        sessions.dir(CID).join("profile.txt"),
        format!("{}\n", bot::opencode_go::PROVIDER),
    )
    .unwrap();
    let e = models_fake::blank();
    e.threads
        .raw_write(CID, "profile", bot::opencode_go::PROVIDER);
    let models = Arc::new(Models {
        profiles: Some(bot::profiles::Profiles::new(settings.config_file(), "")),
        ..e.models
    });
    let ledger = Arc::new(Ledger::new(
        common::store::open(&tmp.path().join("usage.db"), &[bot::MIGRATIONS]).unwrap(),
        common::config::pricing::defaults().unwrap(),
    ));
    // $1 of the $20 plan one minute ago: 25 % of the 5-hour share, 10 % of the week's, 5 % of
    // the month, for whatever window the gateway leaves out.
    ledger.record(&bot::turn_usage::Row {
        ts: chrono::Utc::now().timestamp() - 60,
        channel_id: CID,
        job_id: JOB.into(),
        backend: ANVIL.into(),
        model: Some(GO_MODEL.into()),
        status: "ok".into(),
        cost_usd: Some(1.0),
        ..Default::default()
    });
    let backends = Backends::new(Deps {
        settings: Arc::new(settings),
        sessions,
        models,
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
    })
    .with_ledger(ledger);

    let rt = tokio::runtime::Runtime::new().unwrap();
    // Off the reactor, as `jobs` calls it (`spawn_blocking`): the probe needs a runtime to
    // block on, and must never run on a worker.
    let meter = rt.block_on(async {
        tokio::task::spawn_blocking(move || backends.card_meter(ANVIL, CID))
            .await
            .unwrap()
    });
    let limits = (meter.usage)().expect("a Go thread's card meter draws its bars");
    println!("limits: {limits:?}");
    assert!(
        limits.five_hour.is_some() && limits.seven_day.is_some() && limits.month.is_some(),
        "{limits:?}"
    );

    let head = bot::jobs::summary::Summary {
        job_id: JOB.to_owned(),
        backend: ANVIL.to_owned(),
        model: Some(GO_MODEL.to_owned()),
        limits: Some(limits),
        ..Default::default()
    };
    let card = progress_embed(&head, None, None, &[]);
    let field = card
        .fields
        .last()
        .expect("no job field on the card")
        .value
        .clone();
    println!("job field:\n{field}");
    for bar in ["⏳ 5h ", "📅 7d ", "🗓 1m "] {
        assert!(field.contains(bar), "{bar:?} missing: {field}");
        let line = field.lines().find(|l| l.starts_with(bar)).unwrap();
        assert!(line.contains(" · ↻ "), "no reset on {line:?}");
    }

    rt.block_on(async {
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
        let back = twilight_http::Client::new(token)
            .message(channel, sent)
            .await
            .expect("read back")
            .model()
            .await
            .expect("decode");
        out.delete(MessageRef {
            channel,
            message: sent,
        })
        .await
        .expect("delete card");
        let read = back.embeds[0]
            .fields
            .last()
            .map(|f| f.value.clone())
            .unwrap_or_default();
        assert_eq!(read, field, "job field did not read back");
    });
}
