//! Live smoke S11.175 (docs/smoke-checks.md; owner 2026-11-16, jobs 948a20f6 / 85c56495 in
//! threads TH11 / TH12): two threads pinned to a Claude account at
//! its **7-day** cap "died" on every `continue` in 150 ms. The rollover due on each turn spawned a
//! handoff that the cc-api refused with `cap_text` (no summary), seeded from the transcript and
//! spawned a `--force-new` run that failed the same way; the owner read `resets 02:59` as tonight.
//!
//! Real pieces: `Accounts` on a temp home (one account dir, payload hook = 7-day 100%, 5-hour 20%,
//! `resets_at` six days out), the real `cc_api::routes` on a loopback port in front of a stub
//! Anthropic upstream, a profile `cc` on that port, the thread pinned, `ANVIL_ROLLOVER_TOKENS=1000`
//! with a saved session over it, and the real `Backends::run` + `run_cli` (this build's
//! `saengharness harness run`).
//! 1. Capped: the turn spawns nothing, answers the session-limit text naming `7-day`, the clock
//!    and the date, the stored size and `main.json` stay, the upstream saw no request.
//! 2. Control, cap cleared (the payload hook now says 20% / 20%): the same turn rolls over for
//!    real: `.handoff` run + `--force-new` run through the cc-api (the stub answers both), the
//!    reply leads with the summary notice, and the upstream saw 2 requests.
//! 3. Capped again, no rollover due (the size was just reset): the plain turn reaches the real
//!    cc-api, which answers 429 + `retry-after` (owner 2026-11-16; was a 400 the harness read as
//!    `reasoning_effort not supported`): the profile's effort stays, the harness makes ONE
//!    request (no retry against a six-day wait), the reply is the cap text with no
//!    `not supported` line, and the upstream saw nothing more.
//! The cap reply is posted to the Discord test channel through `send_job_result` and read back
//! (the text the owner sees). Unverified: the limit card's buttons (a real client click).
//! Needs `.dev/config.toml` with `DISCORD_BOT_TOKEN` + the test channel.
//! Run: `cargo test --test all smoke_harness_rollover_cap:: -- --ignored --nocapture`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use bot::backends::{ANVIL, Backends, Deps};
use bot::cc_api::{self, Api};
use bot::claude::account::{AccountHooks, AccountSettings, Accounts};
use bot::claude::profile::{BootDefaults, ProfileStore};
use bot::claude::rollover::{HARNESS_STATE_FILE, RolloverState, load_state, save_state};
use bot::claude::run::size_notice;
use bot::job_phase::JobPhases;
use bot::kill_job::JobProcs;
use bot::model_resolve::Models;
use bot::runner::run_cli;
use bot::session::SessionStore;
use bot::session::pending::Pending;
use bot::session::rules::Rules;
use bot::watch::Snapshots;
use common::config;
use serde_json::json;
use tokio::io::AsyncWriteExt;

use crate::models_fake;
use crate::smoke_cc_api_cut_stream::{read_request, sse};
use crate::smoke_harness_rollover::post_to_discord;

const CID: u64 = 5211;

/// A stub Anthropic `/v1/messages`: every request gets one short text answer (`SUMMARY-OK`).
async fn stub_upstream(hits: Arc<AtomicUsize>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let hits = hits.clone();
            tokio::spawn(async move {
                if !read_request(&mut socket).await {
                    return;
                }
                hits.fetch_add(1, Ordering::SeqCst);
                let body = sse(&[
                    json!({"type": "message_start", "message": {"id": "m", "model": "claude-opus-5-5", "usage": {"input_tokens": 5}}}),
                    json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                    json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "SUMMARY-OK"}}),
                    json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 3}}),
                    json!({"type": "message_stop"}),
                ]);
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\n\r\n",
                    body.len()
                );
                // silent-ok: a failed write means the client gave up; the hit count still tells
                let _ = socket.write_all(format!("{head}{body}").as_bytes()).await;
            });
        }
    });
    format!("http://{addr}/v1/messages")
}

/// Serves the real `cc_api::routes` for `accounts` on a loopback port before `upstream`;
/// `requests` counts every request the harness sends the cc-api (retries included).
async fn serve(accounts: Arc<Accounts>, upstream: String, requests: Arc<AtomicUsize>) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap();
    let api = Api::new(accounts, port, http).with_upstream(upstream);
    let app = cc_api::routes(Arc::new(api)).layer(axum::middleware::from_fn(
        move |req: axum::extract::Request, next: axum::middleware::Next| {
            let requests = requests.clone();
            async move {
                requests.fetch_add(1, Ordering::SeqCst);
                next.run(req).await
            }
        },
    ));
    tokio::spawn(async move {
        // silent-ok: serves until the test process exits
        let _ = axum::serve(listener, app).await;
    });
    port
}

#[test]
#[ignore = "live: real cc-api routes + real harness binary + Discord test channel; run with --ignored"]
fn a_rollover_on_a_capped_account_spawns_nothing_and_names_the_window() {
    let started = Instant::now();
    let dev = {
        let file = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml");
        config::load(&file, |_| None).expect(".dev/config.toml: the owner copies it")
    };
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let account = home.join(".claude");
    std::fs::create_dir_all(&account).unwrap();
    std::fs::write(
        cc_api::token::path(&account.to_string_lossy()),
        json!({"claudeAiOauth": {"accessToken": "sk-ant-oat01-smoke", "refreshToken": "",
            "expiresAt": 4_102_444_800_000_i64}})
        .to_string(),
    )
    .unwrap();
    // The payload the account layer reads: 7-day at 100% until six days out, 5-hour fine.
    let capped = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let reset_at = bot::lounge::now() + 6.0 * 86_400.0 + 1_800.0;
    let reset_iso = chrono::DateTime::from_timestamp(reset_at as i64, 0)
        .unwrap()
        .to_rfc3339();
    let capped_hook = capped.clone();
    let hooks = AccountHooks {
        payload: Arc::new(move |_: &str| {
            let seven = if capped_hook.load(Ordering::SeqCst) {
                100.0
            } else {
                20.0
            };
            Some(json!({
                "five_hour": {"utilization": 20.0, "resets_at": reset_iso},
                "seven_day": {"utilization": seven, "resets_at": reset_iso},
            }))
        }),
        ..AccountHooks::default()
    };
    let acc = Arc::new(Accounts::new(
        home.clone(),
        AccountSettings::default(),
        common::store::open(&tmp.path().join("acc.db"), &[bot::MIGRATIONS]).unwrap(),
        hooks,
    ));
    let dir = account.to_string_lossy().into_owned();
    acc.set_thread_dir(CID, &dir).expect("pin the thread");

    let rt = tokio::runtime::Runtime::new().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(AtomicUsize::new(0));
    let port = rt.block_on(async {
        let upstream = stub_upstream(hits.clone()).await;
        serve(acc.clone(), upstream, requests.clone()).await
    });
    let bot_url = format!("http://127.0.0.1:{port}");
    // `effort = "high"` rides every body as `reasoning_effort`: the field the harness used to
    // blame for the cc-api's old 400 (step 3).
    std::fs::write(
        tmp.path().join("config.toml"),
        format!(
            "[anvil]\nrollover_tokens = 1000\nauto_rollover = true\n\n[provider_cc]\nbase_url = \"{bot_url}/v1\"\n\n[profile_cc]\nprovider = \"cc\"\nmodel = \"claude-opus-5-5\"\neffort = \"high\"\n"
        ),
    )
    .unwrap();
    let map: HashMap<String, String> = HashMap::new();
    let settings = config::load(&tmp.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), ANVIL, db()));
    // A saved session over the threshold: the next turn must roll over.
    let session_dir = sessions.prepare(CID).unwrap();
    std::fs::write(
        session_dir.join("main.json"),
        json!({"messages": [], "output": {"type": "text", "text": "earlier"}, "system": ""})
            .to_string(),
    )
    .unwrap();
    let state_path = session_dir.join(HARNESS_STATE_FILE);
    save_state(
        &state_path,
        &RolloverState {
            prefix_tokens: Some(50_000),
            ..Default::default()
        },
    )
    .unwrap();
    sessions.append_transcript(CID, ANVIL, "earlier ask", "earlier answer");
    let e = models_fake::blank();
    let claude = Arc::new(ProfileStore::new(
        &tmp.path().join("profiles"),
        BootDefaults {
            model: String::new(),
            effort: "medium".into(),
        },
        acc.clone(),
    ));
    let backends = Backends::new(Deps {
        settings: Arc::new(settings),
        sessions: sessions.clone(),
        models: Arc::new(Models {
            threads: e.models.threads.clone(),
            claude,
            backends: Vec::new(),
            profiles: None,
        }),
        accounts: acc.clone(),
        rules: Arc::new(Rules::new(tmp.path().into(), home.clone(), false, "", "")),
        procs: Arc::new(JobProcs::default()),
        phases: Arc::new(JobPhases::new()),
        snapshots: Arc::new(Snapshots::default()),
        pending: Arc::new(Pending::new(db())),
        exe: env!("CARGO_BIN_EXE_saengharness").into(),
        home: home.clone(),
        ctx_db: tmp.path().join("ctx.db"),
        lounge_url: String::new(),
        spawn: Arc::new(run_cli),
        memory: None,
        inject: None,
        feed: None,
    })
    .with_bot_url(&bot_url);

    // 1. Capped: nothing spawned, the cap text names the window + date, state intact.
    let reply = backends.run(ANVIL, "continue", CID, "smoke-s11-175-a");
    println!(
        "--- capped ({:.1} s): {reply}",
        started.elapsed().as_secs_f64()
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0, "the upstream saw a request");
    assert!(
        bot::claude::session_limit::is_session_limit_error(&reply),
        "{reply}"
    );
    assert!(reply.contains("7-day") || reply.contains("7 วัน"), "{reply}");
    let clock = bot::claude::session_limit::hhmm(reset_at);
    let date = chrono::DateTime::from_timestamp(reset_at as i64, 0)
        .unwrap()
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d")
        .to_string();
    assert!(
        reply.contains(&format!("resets {clock} ({date})")),
        "{reply}"
    );
    assert_eq!(
        bot::quota::parse_reset_time(&reply, bot::lounge::now())
            .map(bot::claude::session_limit::hhmm),
        Some(clock.clone()),
        "the limit card reads the clock: {reply}"
    );
    assert_eq!(
        load_state(&state_path).prefix_tokens,
        Some(50_000),
        "size kept"
    );
    assert!(session_dir.join("main.json").is_file(), "session kept");
    post_to_discord(&dev, &reply);

    // 2. Control: the cap clears; the same turn rolls over through the real cc-api.
    capped.store(false, Ordering::SeqCst);
    let reply = backends.run(ANVIL, "continue", CID, "smoke-s11-175-b");
    println!(
        "--- cleared ({:.1} s): {reply}",
        started.elapsed().as_secs_f64()
    );
    assert!(
        reply.starts_with(&size_notice("tokens", "summary")),
        "handoff summary used: {reply}"
    );
    assert!(reply.contains("SUMMARY-OK"), "{reply}");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        2,
        "handoff + forced-new, both through the cc-api"
    );
    assert_ne!(
        load_state(&state_path).prefix_tokens,
        Some(50_000),
        "size reset"
    );
    assert_eq!(
        requests.load(Ordering::SeqCst),
        2,
        "two cc-api requests so far (handoff + forced-new)"
    );

    // 3. Capped again with no rollover due: the plain turn hits the real cc-api, which answers
    // 429 + retry-after; one request, no feature guess, the cap text as the reply.
    capped.store(true, Ordering::SeqCst);
    let before = Instant::now();
    let reply = backends.run(ANVIL, "continue", CID, "smoke-s11-175-c");
    let took = before.elapsed().as_secs_f64();
    println!("--- capped, plain turn ({took:.1} s): {reply}");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        2,
        "the upstream saw nothing more"
    );
    assert_eq!(
        requests.load(Ordering::SeqCst),
        3,
        "exactly one cc-api request: no retry against a six-day retry-after"
    );
    assert!(
        !reply.contains("not supported"),
        "no optional-field guess on a 429: {reply}"
    );
    assert!(
        bot::claude::session_limit::is_session_limit_error(&reply),
        "{reply}"
    );
    assert!(
        reply.contains(&format!("resets {clock} ({date})")),
        "window + date through the cc-api: {reply}"
    );
    assert!(
        took < 12.0,
        "a retried 429 would wait 2 + 4 + 8 s: {took:.1} s"
    );
    post_to_discord(&dev, &reply);
    println!("{:.1} s", started.elapsed().as_secs_f64());
}
