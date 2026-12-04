//! Live smoke S11.278 (docs/smoke-checks.md, docs/orchestrator.md#mode, ROADMAP M7, TODO.md
//! O.M7 7b): one resolver, three renderers, read back from real Discord. Settings with
//! `[orchestrator] enabled = true` and a local scripted provider (`[profile_smoke]`). The real
//! `Dashboard` posts its backend message (backend `anvil`) to the test channel; read back, it ends
//! with `🎼 Mode: **Orchestrator**`. The real `Jobs` + real `Backends` run one turn in a real
//! thread through the real `saengharness harness run` binary: the provider answers `MODE-ORCH` only
//! when the request's tool list holds `notebook` (the orchestrator's own tool) and `MODE-BASE3`
//! otherwise, so the answer proves `--agent orchestrator`; the `✅ Job` card read back opens with
//! `🤖 Anvil ▸ 🎼 Orchestrator ▸ scripted ▸ scripted-model`. A second bot with the switch off
//! posts `🎼 Mode: **Direct**` and its turn answers `MODE-BASE3`. Everything posted is deleted.
//!
//! Unverified: a real client's view; a real model (the provider is scripted).
//! Needs `.dev/config.toml` (`DISCORD_BOT_TOKEN`, the test channel); refuses env
//! `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_orchestrator_mode:: -- --ignored --nocapture`.

use crate::models_fake;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::attachments::{Attachment, Download};
use bot::backends::{ANVIL, AccountEnv, Backends, Deps};
use bot::cards::Cards;
use bot::dashboard::{Dashboard, Panel};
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
use common::redact::SharedRedactor;
use serde_json::{Value, json};
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

pub(crate) struct NoAccounts;

impl AccountEnv for NoAccounts {
    fn env_for(&self, _dir: &str) -> Vec<(String, String)> {
        Vec::new()
    }
    fn account_label(&self, _dir: &str) -> String {
        String::new()
    }
}

pub(crate) struct NoDownload;

impl Download for NoDownload {
    fn fetch<'a>(
        &'a self,
        _: &'a Attachment,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send + 'a>> {
        Box::pin(async { Err("offline".to_owned()) })
    }
}

/// Answers every request with one text: `MODE-ORCH` when the request offers the `notebook` tool
/// (only the orchestrator role has it), else `MODE-BASE3`.
fn provider() -> String {
    provider_with(|body| {
        let orchestrator = body["tools"]
            .as_array()
            .is_some_and(|t| t.iter().any(|t| t["function"]["name"] == "notebook"));
        if orchestrator {
            "MODE-ORCH"
        } else {
            "MODE-BASE3"
        }
        .to_owned()
    })
}

/// A local OpenAI-compatible provider that answers each request's body with `answer(body)` as one
/// streamed text (S11.279 reuses it).
pub(crate) fn provider_with(answer: fn(&Value) -> String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':')
                    && k.eq_ignore_ascii_case("content-length")
                {
                    length = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; length];
            if reader.read_exact(&mut body).is_err() {
                continue;
            }
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let text = answer(&body);
            let chunk = |d: Value, f: Option<&str>| {
                let c =
                    json!({"id": "r", "choices": [{"index": 0, "delta": d, "finish_reason": f}]});
                format!("data: {c}\n\n")
            };
            let usage = json!({"id": "r", "choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 3}});
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{}{}data: {usage}\n\ndata: [DONE]\n\n",
                chunk(json!({"content": text}), None),
                chunk(json!({}), Some("stop")),
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    base
}

pub(crate) fn test_channel() -> (String, Id<ChannelMarker>) {
    let dev = config::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml: the owner copies it");
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    (
        token,
        Id::new(channel.trim().parse().expect("test channel id")),
    )
}

/// One bot's view with `[orchestrator] enabled = <enabled>`: posts the dashboard backend message
/// and one job's card + answer, reads all three back from Discord, deletes them.
async fn run_once(
    token: &str,
    channel: Id<ChannelMarker>,
    base: &str,
    enabled: bool,
) -> (String, String, String) {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("config.toml");
    std::fs::write(
        &file,
        format!(
            "[orchestrator]\nenabled = {enabled}\n\n[anvil]\ndefault_profile = \"smoke\"\n\n[provider_scripted]\nbase_url = \"{base}\"\napi_key = \"\"\n\n[profile_smoke]\nprovider = \"scripted\"\nmodel = \"scripted-model\"\n"
        ),
    )
    .unwrap();
    let settings = config::load(&file, |_| None).unwrap();
    assert_eq!(settings.bool(bot::orchestrator::ENABLED_KEY), enabled);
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
        Arc::new(Twilight::new(token.to_owned())),
        SharedRedactor::default(),
    );
    let http = twilight_http::Client::new(token.to_owned());

    // The dashboard's backend message, as boot wires it (`set_orchestrator`).
    let queue = EditQueue::new(out.clone(), Timing::default());
    let dashboard = Dashboard::new(
        queue.clone(),
        db(),
        channel,
        Panel {
            host: "smoke-s11-278".to_owned(),
            help: String::new(),
            backend: Box::new(|| ANVIL.to_owned()),
            set_backend: Box::new(|_| false),
            restart: Box::new(|| {}),
            models: None,
        },
    );
    dashboard.set_orchestrator(enabled);
    dashboard.update().await;
    assert!(queue.drain(Some(Duration::from_secs(20))).await);
    let backend_id = dashboard.backend_message().expect("backend message posted");
    let shown = http
        .message(channel, backend_id)
        .await
        .expect("fetch backend message")
        .model()
        .await
        .expect("decode backend message")
        .embeds[0]
        .description
        .clone()
        .unwrap_or_default();
    for id in [dashboard.message(), Some(backend_id)]
        .into_iter()
        .flatten()
    {
        let _ = out
            .delete(MessageRef {
                channel,
                message: id,
            })
            .await;
    }

    // One turn in a real thread.
    let starter = out
        .send(
            channel,
            &Message {
                content: format!("smoke S11.278: orchestrator mode (enabled = {enabled})"),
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
        .create_thread_from_message(starter, "smoke S11.278")
        .await
        .expect("create thread");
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
            prompt: "Reply with your mode.".into(),
            message: None,
            new_thread: false,
            repo: None,
            backend: Some(ANVIL),
            kind: bot::dispatch::TurnKind::Owner,
        },
        0,
    );
    let deadline = Instant::now() + Duration::from_secs(120);
    while jobs.is_running(thread.get()) {
        assert!(Instant::now() < deadline, "job still running after 120 s");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    println!(
        "enabled = {enabled}: job done in {} ms",
        started.elapsed().as_millis()
    );
    let mut posted = http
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
    let answer = posted
        .get(at + 1)
        .map(|m| m.content.clone())
        .unwrap_or_default();
    (shown, card, answer)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real harness turn + Discord test channel; run with --ignored"]
async fn the_dashboard_the_job_card_and_the_agent_follow_the_one_mode_resolver() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let started = Instant::now();
    let (token, channel) = test_channel();
    let base = provider();

    let (shown, card, answer) = run_once(&token, channel, &base, true).await;
    println!("on: dashboard = {shown:?}\ncard = {card:?}\nanswer = {answer:?}");
    assert!(shown.ends_with("\n🎼 Mode: **Orchestrator**"), "{shown}");
    assert!(
        card.starts_with("🤖 Anvil ▸ 🎼 Orchestrator ▸ scripted ▸ scripted-model"),
        "{card}"
    );
    assert!(answer.contains("MODE-ORCH"), "the turn ran base3: {answer}");

    let (shown, card, answer) = run_once(&token, channel, &base, false).await;
    println!("off: dashboard = {shown:?}\ncard = {card:?}\nanswer = {answer:?}");
    assert!(shown.ends_with("\n🎼 Mode: **Direct**"), "{shown}");
    assert!(
        card.starts_with("🤖 Anvil ▸ scripted ▸ scripted-model"),
        "{card}"
    );
    assert!(answer.contains("MODE-BASE3"), "{answer}");
    println!("{:.1} s", started.elapsed().as_secs_f64());
}
