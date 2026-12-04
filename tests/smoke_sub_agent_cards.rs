//! Live smoke S11.28 (docs/smoke-checks.md, docs/progress.md#sub-agent-cards; PLAN.md step 5):
//! the sub-agent ⏳ cards in a real Discord thread of the test channel. The real `Jobs` + real
//! `Backends` run one harness turn (real `saengharness harness run`, profile `smoke` on a local
//! scripted provider). The parent starts agent `w1` (answers after 3 s) then agent `w2` (the
//! provider answers its request with HTTP 400 after 3 s, so the child fails). While the job runs
//! the smoke polls the thread: each sub agent gets its own ⏳ card (title
//! ``⏳ sub agent `<name>` · job `<job>` ``). After the job: both cards are deleted; with the
//! default `SUB_AGENT_DONE_NOTICE = false` the thread holds no ``✅ sub agent `w1` `` line, and one
//! ``❌ sub agent `w2`:`` line with the provider's 400 reason in a ```` ```text ```` block, then the
//! parent's answer. A second job queued in the same thread right behind the first (owner 2026-10-31: it
//! posted every sub agent's line a second time) adds only its own answer `QUEUED-OK`: each sub
//! agent's line is in the thread exactly once. The thread and its starter are deleted.
//!
//! Owner 2026-11-24: each card's `⏳ Job` field heads with the profile its sub agent runs, like the
//! job card: `w1` names profile `cheap` (effort low), `w2` runs the parent's `smoke` (effort high).
//!
//! Unverified: a real client's view of the card repaint (the poll reads the same messages), and a
//! real model choosing to start sub agents (the provider is scripted).
//! Needs `.dev/config.toml` (`DISCORD_BOT_TOKEN`, the test channel); refuses env
//! `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_sub_agent_cards:: -- --ignored --nocapture`.

use crate::models_fake;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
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
use common::redact::SharedRedactor;
use serde_json::{Value, json};
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use crate::smoke_harness_background::call;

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

/// A provider routed by body: the parent (its tools hold `agent`) gets agent w1, then agent w2,
/// then the answer, by the number of tool results it already holds; child `w1` answers after
/// 3 s; child `w2` gets HTTP 400 after 3 s.
fn provider() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            std::thread::spawn(move || {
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
                    return;
                }
                let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let text = body.to_string();
                let parent = body["tools"]
                    .as_array()
                    .is_some_and(|t| t.iter().any(|t| t["function"]["name"] == "agent"));
                let step = if parent && text.contains("QUEUED-TURN") {
                    json!({"content": "QUEUED-OK"})
                } else if parent {
                    let done = body["messages"]
                        .as_array()
                        .map_or(0, |m| m.iter().filter(|m| m["role"] == "tool").count());
                    match done {
                        0 => {
                            json!({"tool_calls": [call("a1", "agent", json!({"description": "ok child", "prompt": "Reply CHILD-OK", "name": "w1", "profile": "cheap"}))]})
                        }
                        1 => {
                            json!({"tool_calls": [call("a2", "agent", json!({"description": "failing child", "prompt": "Reply CHILD-FAIL", "name": "w2"}))]})
                        }
                        _ => json!({"content": "SUBCARDS-OK"}),
                    }
                } else {
                    std::thread::sleep(Duration::from_secs(3));
                    if text.contains("CHILD-FAIL") {
                        let msg = r#"{"error":{"message":"smoke: bad request"}}"#;
                        let _ = stream.write_all(
                            format!(
                                "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{msg}",
                                msg.len()
                            )
                            .as_bytes(),
                        );
                        return;
                    }
                    json!({"content": "CHILD-1"})
                };
                let (delta, finish) = match step.get("tool_calls") {
                    Some(calls) => (json!({"tool_calls": calls}), "tool_calls"),
                    None => (step, "stop"),
                };
                let chunk = |d: Value, f: Option<&str>| {
                    let c = json!({"id": "r", "choices": [{"index": 0, "delta": d, "finish_reason": f}]});
                    format!("data: {c}\n\n")
                };
                let usage = json!({"id": "r", "choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 3}});
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{}{}data: {usage}\n\ndata: [DONE]\n\n",
                    chunk(delta, None),
                    chunk(json!({}), Some(finish)),
                );
                let _ = stream.write_all(response.as_bytes());
            });
        }
    });
    base
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real harness turn spawning sub agents + Discord test channel; run with --ignored"]
async fn each_sub_agent_gets_a_card_that_closes_into_one_line() {
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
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
    let channel: Id<ChannelMarker> = Id::new(channel.trim().parse().expect("test channel id"));

    let base = provider();
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("config.toml");
    std::fs::write(
        &file,
        format!(
            "[anvil]\ndefault_profile = \"smoke\"\n\n[provider_scripted]\nbase_url = \"{base}\"\napi_key = \"\"\n\n[profile_smoke]\nprovider = \"scripted\"\nmodel = \"scripted-model\"\neffort = \"high\"\n\n[profile_cheap]\nprovider = \"scripted\"\nmodel = \"cheap-model\"\neffort = \"low\"\n"
        ),
    )
    .unwrap();
    let settings = config::load(&file, |_| None).unwrap();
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
                content: "smoke S11.28: sub-agent cards".into(),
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
        .create_thread_from_message(starter, "smoke S11.28")
        .await
        .expect("create thread");
    let queue = EditQueue::new(out.clone(), Timing::default());
    let jobs = Jobs::new(Parts {
        shared: Shared {
            procs,
            phases,
            sessions: sessions.clone(),
            // 1 s tick (default 5 s since 2026-11-01): a 3-s child that starts and ends between
            // two ticks gets only its line, never a card (`plan`), so `w1` showed no card.
            live: LiveProgress::new(
                db(),
                Settings {
                    interval: Duration::from_secs(1),
                    ..Settings::default()
                },
                queue.clone(),
            ),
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
            prompt: "Use two sub agents.".into(),
            message: None,
            new_thread: false,
            repo: None,
            backend: Some(ANVIL),
            kind: bot::dispatch::TurnKind::Owner,
        },
        0,
    );
    let queued = Job {
        channel: thread,
        prompt: "QUEUED-TURN: reply only.".into(),
        message: None,
        new_thread: false,
        repo: None,
        backend: Some(ANVIL),
        kind: bot::dispatch::TurnKind::Owner,
    };
    let mut queued = Some(queued);
    // Poll the thread while the jobs run: every sub-agent card seen (message id -> title).
    let http = twilight_http::Client::new(token.clone());
    let mut cards: BTreeMap<u64, String> = BTreeMap::new();
    // The first line of each card's `⏳ Job` field (its model line), by card title.
    let mut heads: BTreeMap<String, String> = BTreeMap::new();
    let deadline = Instant::now() + Duration::from_secs(180);
    while jobs.is_running(thread.get()) {
        assert!(Instant::now() < deadline, "job still running after 180 s");
        if let Ok(resp) = http.channel_messages(thread).limit(50).await
            && let Ok(messages) = resp.models().await
        {
            for m in messages {
                if let Some(title) = m.embeds.first().and_then(|e| e.title.clone())
                    && title.starts_with("⏳ sub agent")
                {
                    if !cards.contains_key(&m.id.get()) {
                        println!(
                            "--- card seen at {:.1}s: {title}",
                            started.elapsed().as_secs_f64()
                        );
                    }
                    if let Some(line) = m.embeds[0]
                        .fields
                        .first()
                        .and_then(|f| f.value.lines().next())
                    {
                        heads.insert(title.clone(), line.to_owned());
                    }
                    cards.insert(m.id.get(), title);
                }
            }
        }
        // The second job queues while the first one's sub agents run.
        if !cards.is_empty()
            && let Some(job) = queued.take()
        {
            println!("--- queued job at {:.1}s", started.elapsed().as_secs_f64());
            jobs.start(job, 0);
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
    assert!(queued.is_none(), "no sub-agent card was seen");
    println!("--- job done in {:.1}s", started.elapsed().as_secs_f64());
    tokio::time::sleep(Duration::from_secs(2)).await;
    let after = http
        .channel_messages(thread)
        .limit(50)
        .await
        .expect("read thread")
        .models()
        .await
        .expect("decode thread");
    let _ = out.delete_channel(thread).await;
    let _ = out.delete(starter).await;

    let left: Vec<u64> = after.iter().map(|m| m.id.get()).collect();
    let lines: Vec<String> = after.iter().rev().map(|m| m.content.clone()).collect();
    for l in &lines {
        println!("--- thread: {}", l.lines().next().unwrap_or(""));
    }
    let names: Vec<bool> = ["`w1`", "`w2`"]
        .iter()
        .map(|n| cards.values().any(|t| t.contains(n)))
        .collect();
    assert_eq!(names, [true, true], "one card per sub agent: {cards:?}");
    assert_eq!(cards.len(), 2, "{cards:?}");
    // Owner 2026-11-24: each card heads with the profile its sub agent runs, like the job card.
    let head = |name: &str| {
        heads
            .iter()
            .find(|(t, _)| t.contains(name))
            .map(|(_, l)| l.clone())
            .unwrap_or_default()
    };
    println!("--- heads: {heads:?}");
    assert_eq!(
        head("`w1`"),
        "🤖 Anvil ▸ scripted ▸ cheap-model ▸ 🎚️ Low",
        "w1 runs profile cheap"
    );
    assert_eq!(
        head("`w2`"),
        "🤖 Anvil ▸ scripted ▸ scripted-model ▸ 🎚️ High",
        "w2 runs the parent's profile"
    );
    assert!(
        cards.keys().all(|id| !left.contains(id)),
        "a card was left behind: {cards:?}"
    );
    assert!(
        !lines.iter().any(|l| l.starts_with("✅ sub agent")),
        "SUB_AGENT_DONE_NOTICE is off by default: {lines:?}"
    );
    let failed: Vec<&String> = lines
        .iter()
        .filter(|l| {
            l.starts_with(
                "❌ sub agent `w2`:
```text
",
            )
        })
        .collect();
    assert_eq!(failed.len(), 1, "the queued job repeats no line: {lines:?}");
    // The child's real reason, not just its exit code (harness `Emitter::fail`).
    assert!(failed[0].contains("smoke: bad request"), "{lines:?}");
    assert!(lines.iter().any(|l| l.contains("SUBCARDS-OK")), "{lines:?}");
    assert!(lines.iter().any(|l| l.contains("QUEUED-OK")), "{lines:?}");
}

/// Live smoke S11.29 (PLAN.md step 5 (b)): the claude backend's own Agent-tool sub agents get the
/// same cards. A real `claude -p --output-format stream-json` (haiku, the default account: env
/// `CLAUDE_CONFIG_DIR` removed) writes its stdout to a file while `SubCards` with
/// `Source::Claude` posts to a new thread of the test channel; the prompt asks for two parallel
/// Agent-tool runs. Asserts: a ⏳ card per run (titled by its description), both deleted, one
/// `✅ sub agent `<description>` เสร็จแล้ว` line each. Owner 2026-11-24: each card heads with its run's
/// model (`probe one` asks for sonnet: no effort shown; `probe two` runs the parent's haiku at its
/// effort). Unverified: the `Jobs` wiring (the same path as harness), a run that fails for real.
/// Run: `cargo test --test all smoke_sub_agent_cards::claude -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real claude CLI Agent tool + Discord test channel; run with --ignored"]
async fn claude_agent_tool_runs_get_cards_too() {
    use bot::live_progress::sub_agents::{Source, SubCards};
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    let dev = config::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml: the owner copies it");
    let token = dev.str(TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel: Id<ChannelMarker> = Id::new(channel.trim().parse().expect("test channel id"));
    let tmp = tempfile::tempdir().unwrap();
    let stdout = tmp.path().join("job.out");

    let out = Out::new(
        Arc::new(Twilight::new(token.clone())),
        SharedRedactor::default(),
    );
    let starter = out
        .send(
            channel,
            &Message {
                content: "smoke S11.29: claude sub-agent cards".into(),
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
        .create_thread_from_message(starter, "smoke S11.29")
        .await
        .expect("create thread");
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    // Done lines on (`SUB_AGENT_DONE_NOTICE = true`): this smoke reads each run's close.
    let live = LiveProgress::new(
        db,
        Settings {
            sub_agent_done_notice: true,
            // 1 s tick (default 5 s): a one-word child ends inside one 5-s tick, card unseen.
            interval: Duration::from_secs(1),
            ..Settings::default()
        },
        EditQueue::new(out.clone(), Timing::default()),
    );
    // The parent job's head, as `jobs.rs` builds it for a claude thread on haiku.
    let parent = bot::live_progress::sub_agents::Head {
        summary: bot::jobs::summary::Summary {
            backend: "claude".into(),
            model: Some("haiku".into()),
            effort: Some("high".into()),
            ..Default::default()
        },
        meter: None,
    };
    let cards = SubCards::spawn(
        live,
        "s1129".into(),
        thread,
        Source::Claude(stdout.clone()),
        std::time::SystemTime::now(),
        bot::live_progress::sub_agents::Heads {
            parent,
            ..Default::default()
        },
    );
    let started = Instant::now();
    let mut child = std::process::Command::new("claude")
        .args([
            "-p",
            "--model",
            "haiku",
            "--output-format",
            "stream-json",
            "--verbose",
            "--dangerously-skip-permissions",
            "Use the Agent tool twice in parallel, in one message: sub agent 1 with description \
             'probe one' and model 'sonnet' replies the word ONE only; sub agent 2 with \
             description 'probe two' runs the shell command 'echo TWO' and reports its output. \
             Then reply DONE.",
        ])
        .current_dir(tmp.path())
        .env_remove("CLAUDE_CONFIG_DIR")
        .stdout(std::fs::File::create(&stdout).unwrap())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("claude CLI on PATH");
    let http = twilight_http::Client::new(token.clone());
    let mut seen: BTreeMap<u64, String> = BTreeMap::new();
    // The last model line each card showed, by title (the run's own model lands after it opens).
    let mut heads: BTreeMap<String, String> = BTreeMap::new();
    let deadline = Instant::now() + Duration::from_secs(240);
    while child.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < deadline,
            "claude still running after 240 s"
        );
        if let Ok(resp) = http.channel_messages(thread).limit(50).await
            && let Ok(messages) = resp.models().await
        {
            for m in messages {
                if let Some(title) = m.embeds.first().and_then(|e| e.title.clone())
                    && title.starts_with("⏳ sub agent")
                {
                    if let Some(line) = m.embeds[0]
                        .fields
                        .first()
                        .and_then(|f| f.value.lines().next())
                    {
                        heads.insert(title.clone(), line.to_owned());
                    }
                    if let std::collections::btree_map::Entry::Vacant(slot) = seen.entry(m.id.get())
                    {
                        println!(
                            "--- card at {:.1}s: {title}",
                            started.elapsed().as_secs_f64()
                        );
                        slot.insert(title);
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
    println!("--- claude done in {:.1}s", started.elapsed().as_secs_f64());
    tokio::time::sleep(Duration::from_secs(2)).await;
    cards.finish().await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let after = http
        .channel_messages(thread)
        .limit(50)
        .await
        .expect("read thread")
        .models()
        .await
        .expect("decode thread");
    let _ = out.delete_channel(thread).await;
    let _ = out.delete(starter).await;

    let left: Vec<u64> = after.iter().map(|m| m.id.get()).collect();
    let lines: Vec<String> = after.iter().rev().map(|m| m.content.clone()).collect();
    for l in &lines {
        println!("--- thread: {l}");
    }
    let raw = std::fs::read_to_string(&stdout).unwrap();
    let started_tasks = raw.matches("\"subtype\":\"task_started\"").count();
    assert!(
        started_tasks >= 2,
        "the model started {started_tasks} Agent runs"
    );
    for name in ["probe one", "probe two"] {
        assert!(
            seen.values().any(|t| t.contains(&format!("`{name}`"))),
            "no card for {name}: {seen:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l == &format!("✅ sub agent `{name}` เสร็จแล้ว")),
            "{lines:?}"
        );
    }
    assert!(
        seen.keys().all(|id| !left.contains(id)),
        "a card was left behind: {seen:?}"
    );
    // Owner 2026-11-24: each card heads with the model its run uses: probe one asked for sonnet
    // (its effort unknown, so none shown), probe two runs the parent's haiku at its effort.
    println!("--- heads: {heads:?}");
    let head = |name: &str| {
        heads
            .iter()
            .find(|(t, _)| t.contains(name))
            .map(|(_, l)| l.clone())
            .unwrap_or_default()
    };
    assert_eq!(head("`probe one`"), "🤖 Claude ▸ Sonnet 5.5");
    assert_eq!(head("`probe two`"), "🤖 Claude ▸ Haiku 5.5 ▸ 🎚️ High");
}
