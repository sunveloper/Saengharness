//! Live smoke S11.279 (docs/smoke-checks.md, docs/orchestrator.md#phase, ROADMAP M7, TODO.md
//! O.M7 7c): the orchestrator's task phase over real Discord and the real harness binary. One bot
//! with `[orchestrator] enabled = true` on a local scripted provider, a real temp git repo bound
//! to a real thread in the test channel. Turn 1 (the owner's message): `orchestrator/turn.json`
//! reads `intake`, and the orchestrator's request carries the Notebook digest `Task:` line
//! (phase intake) the harness read from that file. Turn 2: the provider answers with the
//! role-orchestrator skill's own gate line (kind `orchestrator_design`); the real gate card is
//! posted and read back from Discord, the phase is `design` with the doc. A press of the card's
//! `revise` button keeps `design`; the next turn asks again, and a press of `approve` moves it to
//! `implementing` with `base_sha` = HEAD; the card read back shows the answer. Turn 3: the
//! request's digest line reads `phase implementing ... base <sha>`. A second design card on a
//! fresh task is approved by a typed `a`. Everything posted is deleted.
//!
//! Unverified: a real client's click (the press goes through `gate_card::press`, the router's own
//! call); a real model (the provider is scripted).
//! Needs `.dev/config.toml` (`DISCORD_BOT_TOKEN`, the test channel).
//! Run: `cargo test --test all smoke_orchestrator_phase:: -- --ignored --nocapture`.

use crate::models_fake;
use crate::smoke_gate_card::walk;
use crate::smoke_orchestrator_mode::{NoAccounts, NoDownload, provider_with, test_channel};

use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot::backends::{ANVIL, Backends, Deps};
use bot::cards::Cards;
use bot::dispatch::Job;
use bot::gate::GateStore;
use bot::gate_card::{self, Pressed};
use bot::job_phase::JobPhases;
use bot::jobs::{Jobs, Parts, Shared};
use bot::kill_job::JobProcs;
use bot::live_progress::{LiveProgress, Settings};
use bot::orchestrator::phase::{self, DESIGN_GATE_KIND};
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
use serde_json::Value;
use twilight_model::id::Id;

const SKILL: &str = include_str!("../assets/skills/role-orchestrator/SKILL.md");

/// The request bodies the provider saw (newest last).
static SEEN: Mutex<Vec<Value>> = Mutex::new(Vec::new());

/// The skill's gate line with `<name>` = `login`.
fn gate_line() -> String {
    let line = SKILL
        .lines()
        .find(|l| l.contains(bot::gate::MARKER))
        .expect("role-orchestrator teaches the gate line");
    let at = line.find(bot::gate::MARKER).unwrap();
    line[at..].trim_end_matches('`').replace("<name>", "login")
}

/// The text of a request's last user message (a string, or the text parts of a parts list).
fn last_user(body: &Value) -> String {
    let Some(content) = body["messages"]
        .as_array()
        .and_then(|m| m.iter().rev().find(|m| m["role"] == "user"))
        .map(|m| &m["content"])
    else {
        return String::new();
    };
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join(
                "
",
            ),
        _ => String::new(),
    }
}

/// `DRAFT` in the owner's text asks for the design gate; everything else is a plain answer.
fn answer(body: &Value) -> String {
    SEEN.lock().unwrap().push(body.clone());
    if last_user(body).contains("DRAFT-NOW") {
        format!("Draft ready: docs/designs/login.md\n{}", gate_line())
    } else {
        "PHASE-OK".to_owned()
    }
}

fn git(repo: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=smoke",
            "-c",
            "user.email=smoke@example.invalid",
        ])
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real harness turns + Discord test channel; run with --ignored"]
async fn the_design_gate_card_moves_the_orchestrators_phase_in_discord() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let started = Instant::now();
    let (token, channel) = test_channel();
    let base = provider_with(answer);
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);

    let file = tmp.path().join("config.toml");
    std::fs::write(
        &file,
        format!(
            "[orchestrator]\nenabled = true\n\n[anvil]\ndefault_profile = \"smoke\"\n\n[provider_scripted]\nbase_url = \"{base}\"\napi_key = \"\"\n\n[profile_smoke]\nprovider = \"scripted\"\nmodel = \"scripted-model\"\n"
        ),
    )
    .unwrap();
    let settings = config::load(&file, |_| None).unwrap();
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), ANVIL, db()));
    let gates = Arc::new(GateStore::new(db()));
    phase::attach(&gates, sessions.clone());
    let procs = Arc::new(JobProcs::default());
    let phases = Arc::new(JobPhases::new());
    let snapshots = Arc::new(Snapshots::default());
    let e = models_fake::blank();
    let profiles = bot::profiles::Profiles::new(settings.config_file(), "");
    let backends = Arc::new(
        Backends::new(Deps {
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
        })
        .with_gates(gates.clone()),
    );
    let out = Out::new(
        Arc::new(Twilight::new(token.clone())),
        SharedRedactor::default(),
    );
    let http = twilight_http::Client::new(token);
    let queue = EditQueue::new(out.clone(), Timing::default());
    let starter = out
        .send(
            channel,
            &Message {
                content: "smoke S11.279: orchestrator phase".into(),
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
        .create_thread_from_message(starter, "smoke S11.279")
        .await
        .expect("create thread");
    let cid = thread.get();
    let dir = sessions.dir(cid);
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
    let run = |prompt: String| {
        let jobs = &jobs;
        let repo = repo.clone();
        async move {
            let t = Instant::now();
            jobs.start(
                Job {
                    channel: thread,
                    prompt,
                    message: None,
                    new_thread: false,
                    repo: Some(repo),
                    backend: Some(ANVIL),
                    kind: bot::dispatch::TurnKind::Owner,
                },
                0,
            );
            let deadline = Instant::now() + Duration::from_secs(120);
            while jobs.is_running(cid) {
                assert!(Instant::now() < deadline, "job still running after 120 s");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            t.elapsed().as_millis()
        }
    };
    let digest_of_last = || {
        let seen = SEEN.lock().unwrap();
        let body = seen.last().expect("the provider saw a request");
        let user = last_user(body);
        user.lines()
            .find(|l| l.starts_with("Task: "))
            .unwrap_or_default()
            .to_owned()
    };

    // Turn 1: the owner's message opens the task.
    let ms = run("add a login page\nwith a form".into()).await;
    let task = phase::state(&dir).expect("turn.json written");
    println!(
        "turn 1 ({ms} ms): {task:?}; digest = {:?}",
        digest_of_last()
    );
    assert_eq!(
        (task.title.as_str(), task.phase.as_str()),
        ("add a login page", "intake")
    );
    assert_eq!(
        digest_of_last(),
        "Task: add a login page (phase intake, design -, base -)"
    );

    // Turn 2: the skill's gate line opens the real card; read it back.
    let key = bot::gate::repo_key(Some(&repo.to_string_lossy()));
    let card_of = |gate: &bot::gate::Gate| {
        let http = &http;
        let id = gate.message_id.map(Id::new);
        async move {
            let id = id.expect("card posted");
            let m = http
                .message(thread, id)
                .await
                .expect("read card")
                .model()
                .await
                .expect("decode card");
            let (mut text, mut ids) = (String::new(), Vec::new());
            walk(&m.components, &mut text, &mut ids);
            (text, ids)
        }
    };
    let ms = run("DRAFT-NOW the design".into()).await;
    let gate = gates.get_open(&key, cid).expect("design gate open");
    assert_eq!(gate.kind, DESIGN_GATE_KIND);
    let (text, ids) = card_of(&gate).await;
    println!("turn 2 ({ms} ms): card = {text:?}");
    assert!(
        text.contains("approve design docs/designs/login.md?"),
        "{text}"
    );
    let task = phase::state(&dir).unwrap();
    assert_eq!(
        (task.phase.as_str(), task.design_doc.as_str()),
        ("design", "docs/designs/login.md")
    );
    // The revise button: still design, no base.
    let Pressed::Turn { .. } = gate_card::press(&gates, &ids[1]) else {
        panic!("revise press did not resolve")
    };
    let task = phase::state(&dir).unwrap();
    assert_eq!(
        (task.phase.as_str(), task.base_sha.as_str()),
        ("design", "")
    );
    // Asked again; the approve button.
    run("DRAFT-NOW again with a rollback section".into()).await;
    let gate = gates.get_open(&key, cid).expect("design gate open again");
    let (_, ids) = card_of(&gate).await;
    let Pressed::Turn { gate, .. } = gate_card::press(&gates, &ids[0]) else {
        panic!("approve press did not resolve")
    };
    gate_card::repaint(&out, &gate).await;
    let (after, _) = card_of(&gate).await;
    println!("approved card = {after:?}");
    assert!(after.contains("approve"), "{after}");
    let task = phase::state(&dir).unwrap();
    assert_eq!(
        (
            task.phase.as_str(),
            task.design_doc.as_str(),
            task.base_sha.as_str()
        ),
        ("implementing", "docs/designs/login.md", head.as_str())
    );

    // Turn 3: the harness reads the new phase into the digest.
    let ms = run("go on".into()).await;
    println!("turn 3 ({ms} ms): digest = {:?}", digest_of_last());
    assert_eq!(
        digest_of_last(),
        format!(
            "Task: add a login page (phase implementing, design docs/designs/login.md, base {head})"
        )
    );

    // A second design card on a fresh task: typed `a` approves.
    std::fs::remove_file(common::orchestrator_turn::path(&dir)).unwrap();
    phase::on_design_gate(&dir, "approve design docs/designs/old.md?");
    let old = gates
        .open(
            &key,
            cid,
            "approve design docs/designs/old.md?",
            &["approve".into(), "revise: <what>".into()],
            "approve starts the implementation loop",
            bot::orchestrator::phase::DESIGN_GATE_KIND,
        )
        .unwrap();
    gate_card::post_or_notice(&out, &gates, thread, &old).await;
    let old = gates.find(&key, &old.id).unwrap();
    let (text, _) = card_of(&old).await;
    assert!(text.contains("docs/designs/old.md"), "{text}");
    gates.resume_prompt_for_reply(&key, cid, "a");
    let task = phase::state(&dir).unwrap();
    assert_eq!(
        (task.phase.as_str(), task.design_doc.as_str()),
        ("implementing", "docs/designs/old.md")
    );

    let _ = out.delete_channel(thread).await;
    let _ = out.delete(starter).await;
    println!("{:.1} s", started.elapsed().as_secs_f64());
}
