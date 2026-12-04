//! Live smoke S11.128 (docs/smoke-checks.md, docs/harness.md#profiles): a harness thread keeps
//! the effort its first turn ran. Owner bug: Discord thread TH04 ran `cc` at
//! medium, then a dashboard effort pick of max on 2026-11-04 moved that existing thread to max.
//! Drives the real `cc_api::routes` on a loopback port in front of a recording stub upstream,
//! the real `saengharness harness run` spawned by `Backends::run`, and the real profile file write
//! (`Profiles::set_effort`). Unverified: the Discord badge and a real client click (no
//! `.dev/config.toml` on this machine).
//! Run: `cargo test --test all smoke_harness_effort_pin:: -- --ignored --nocapture`.

use crate::models_fake;
use crate::smoke_cc_api_cut_stream::sse;
use crate::smoke_cc_api_keepalive::{serve, stub_account};

use std::sync::{Arc, Mutex};

use bot::backends::{ANVIL, AccountEnv, Backends, Deps};
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use serde_json::{Value, json};

const CID: u64 = 5128;

type Efforts = Arc<Mutex<Vec<Option<String>>>>;

struct NoAccounts;

impl AccountEnv for NoAccounts {
    fn env_for(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn account_label(&self, _dir: &str) -> String {
        String::new()
    }
}

/// An Anthropic stand-in that records each request's `output_config.effort` and answers
/// `EFFORT-OK`.
async fn recording_upstream(seen: Efforts) -> String {
    let app = axum::Router::new()
        .route(
            "/v1/messages",
            axum::routing::post(move |body: axum::body::Bytes| {
                let seen = seen.clone();
                async move {
                    let request: Value = serde_json::from_slice(&body).unwrap();
                    let effort = request["output_config"]["effort"]
                        .as_str()
                        .map(str::to_owned);
                    seen.lock().unwrap().push(effort);
                    let events = sse(&[
                        json!({"type": "message_start", "message": {"id": "m", "model": "claude-opus-5-5", "usage": {"input_tokens": 5}}}),
                        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "EFFORT-OK"}}),
                        json!({"type": "content_block_stop", "index": 0}),
                        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 3}}),
                        json!({"type": "message_stop"}),
                    ]);
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        events,
                    )
                }
            }),
        )
        .layer(axum::extract::DefaultBodyLimit::max(
            bot::cc_api::MAX_BODY_BYTES,
        ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        // silent-ok: serves until the test process exits
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}/v1/messages")
}

async fn run(backends: &Arc<Backends>, cid: u64, job: &'static str) -> String {
    let backends = backends.clone();
    let reply =
        tokio::task::spawn_blocking(move || backends.run(ANVIL, "Reply with one word.", cid, job))
            .await
            .unwrap();
    println!("{job} reply: {reply}");
    reply
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real cc-api routes + real saengharness harness run through Backends::run on a stub upstream; run with --ignored"]
async fn a_thread_keeps_its_effort_after_a_dashboard_effort_pick() {
    let seen: Efforts = Arc::default();
    let upstream = recording_upstream(seen.clone()).await;
    let (_account, dir) = stub_account();
    let port = serve(dir, Some(upstream)).await;

    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[provider_cc]\nbase_url = \"http://127.0.0.1:{port}/v1\"\napi_key = \"\"\nefforts = \"low,medium,high,xhigh,max\"\n\n[profile_cc]\nprovider = \"cc\"\nmodel = \"claude-opus-5-5\"\neffort = \"medium\"\n"
        ),
    )
    .unwrap();
    let settings = common::config::load(&config, |_| None).unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), ANVIL, db()));
    let mut e = models_fake::blank();
    e.models.profiles = Some(bot::profiles::Profiles::new(&config, ""));
    // Production wires the thread store to the SessionStore: the badge reads the turn's files.
    e.models.threads = sessions.clone();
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
        spawn: bot::backends::real_spawn(),
        memory: None,
        inject: None,
        feed: None,
    }));
    let pin_file = |cid: u64| {
        std::fs::read_to_string(sessions.dir(cid).join(bot::profiles::EFFORT_FILE))
            .unwrap()
            .trim()
            .to_string()
    };

    let first = run(&backends, CID, "smoke-effort-1").await;
    assert!(first.contains("EFFORT-OK"), "{first}");
    assert_eq!(*seen.lock().unwrap(), [Some("medium".to_string())]);
    assert_eq!(pin_file(CID), "cc:medium");

    // The dashboard pick, for real: it rewrites `[profile_cc] effort` in the config file.
    bot::profiles::Profiles::new(&config, "")
        .set_effort("cc", Some("max"))
        .unwrap();

    let second = run(&backends, CID, "smoke-effort-2").await;
    let third = run(&backends, CID + 1, "smoke-effort-3").await;
    assert!(second.contains("EFFORT-OK"), "{second}");
    assert!(third.contains("EFFORT-OK"), "{third}");
    let efforts = seen.lock().unwrap().clone();
    println!(
        "upstream efforts: {efforts:?}\npin {CID}: {}\npin {}: {}",
        pin_file(CID),
        CID + 1,
        pin_file(CID + 1)
    );
    let want = |level: &str| Some(level.to_string());
    assert_eq!(efforts, [want("medium"), want("medium"), want("max")]);
    assert_eq!(pin_file(CID), "cc:medium");
    assert_eq!(pin_file(CID + 1), "cc:max");
    assert_eq!(backends.badge_pick(ANVIL, CID).1.as_deref(), Some("medium"));
    assert_eq!(
        backends.badge_pick(ANVIL, CID + 1).1.as_deref(),
        Some("max")
    );
}
