//! Live smoke (docs/chatgpt.md): ChatGPT (Subscription) through the real `/chatgpt/v1` route
//! against the real ChatGPT backend (`chatgpt.com/backend-api/codex/responses`), spending the
//! owner's Codex CLI login (`~/.codex/auth.json`, env `CODEX_HOME` overrides; the route refreshes
//! and writes it back if it is near expiry).
//! 1. `every_chatgpt_profile_answers_ping_at_medium` (S11.194, the acceptance check, owner
//!    2026-11-19 gate: 10 models at medium only): for each shipped `[profile_chatgpt*]` of
//!    `config.example.toml`, a real `saengharness harness run` on the env the bot builds (route base
//!    URL, thread key, effort `medium`, window) answers `Ping`.
//! 2. `the_usage_route_reads_the_real_5h_and_7d_windows` (S11.195): the real `/chatgpt/v1/usage`
//!    reads as a 5h and a 7d bar with their resets; the summary card draws both and is posted to
//!    the Discord test channel, read back and deleted.
//! 3. `the_real_cache_counters_reach_the_usage_marker` (S11.198): two real turns on one thread key
//!    show the backend's own `cached_tokens` / `cache_write_tokens` inside the harness's
//!    `SAENGHARNESS_USAGE` line (what `turn_usage` bills). A hit or a write is reported, never
//!    required: the backend fills its prompt cache lazily ([chatgpt](chatgpt.md)).
//!
//! Run: `cargo test --test all smoke_chatgpt:: -- --ignored --nocapture`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bot::chatgpt_api::{self, Api};

const VERSION: &str = "0.170.0";

fn auth() -> PathBuf {
    let home = std::env::home_dir().expect("a home dir");
    let path = chatgpt_api::auth_path(&home);
    assert!(
        path.exists(),
        "no Codex CLI login at {} — run `codex login` first (no spend without one)",
        path.display()
    );
    path
}

async fn serve() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let api = Api::new(port, reqwest::Client::new(), auth(), VERSION);
    let app = chatgpt_api::routes(Arc::new(api));
    tokio::spawn(async move {
        // silent-ok: the smoke server dies with the test runtime
        let _ = axum::serve(listener, app).await;
    });
    port
}

/// The shipped chatgpt profiles (model, effort, window) and the provider's efforts.
fn shipped() -> (Vec<(String, String, i64)>, Vec<String>) {
    let catalog = common::config::profiles::read(Path::new("config.example.toml")).unwrap();
    let provider = catalog
        .providers
        .iter()
        .find(|p| p.name == chatgpt_api::PROVIDER)
        .expect("[provider_chatgpt]");
    let profiles = catalog
        .profiles
        .iter()
        .filter(|p| p.provider == chatgpt_api::PROVIDER)
        .map(|p| {
            (
                p.model.clone(),
                p.effort.clone().unwrap_or_default(),
                p.context_tokens.unwrap_or_default() as i64,
            )
        })
        .collect();
    (profiles, provider.efforts.clone())
}

#[tokio::test]
#[ignore = "live: spends 10 real ChatGPT subscription turns"]
async fn every_chatgpt_profile_answers_ping_at_medium() {
    let (profiles, efforts) = shipped();
    assert_eq!(efforts, ["low", "medium", "high", "xhigh", "max", "ultra"]);
    let models: Vec<&str> = profiles.iter().map(|(m, ..)| m.as_str()).collect();
    assert_eq!(
        models,
        [
            "gpt-6.2-sol",
            "gpt-6.2-astra",
            "gpt-6.1-terra",
            "gpt-6.1-sol",
            "gpt-6-astra",
            "gpt-6-sol",
            "gpt-6-luna",
            "gpt-5.6-sol",
            "gpt-5.6-terra",
            "gpt-5.6-luna"
        ]
    );
    let port = serve().await;
    let base = format!("http://127.0.0.1:{port}/chatgpt/v1");
    let started_all = std::time::Instant::now();
    for (model, effort, window) in profiles {
        assert_eq!(effort, "medium", "{model}: the shipped default effort");
        // Owner 2026-11-19: every shipped profile capped at 256000, under upstream's window.
        assert_eq!(window, 256_000, "{model}: the owner cap");
        assert!(
            window as u64 <= chatgpt_api::context_window(&model),
            "{model}"
        );
        let dir = tempfile::tempdir().unwrap();
        let session_dir = dir.path().to_string_lossy().into_owned();
        let mut env =
            bot::harness::profile_env(&base, Some(&bot::cc_api::thread_key(1)), Some(window));
        env.push((
            bot::harness::PROVIDER_ENV.to_string(),
            chatgpt_api::PROVIDER.to_string(),
        ));
        env.push((bot::harness::EFFORT_ENV.to_string(), effort.clone()));
        let (m, started) = (model.clone(), std::time::Instant::now());
        let out = tokio::task::spawn_blocking(move || {
            let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_saengharness"));
            command.args([
                "harness",
                "run",
                "--headless",
                "--session-id",
                "smoke-chatgpt",
                "--session-dir",
                session_dir.as_str(),
                "--model",
                m.as_str(),
                "--prompt",
                "Ping",
            ]);
            for (name, value) in env {
                command.env(name, value);
            }
            command
                .env_remove("SAENGHARNESS_MAX_OUTPUT_TOKENS")
                .env_remove("SAENGHARNESS_LLM_HEADERS")
                .output()
        })
        .await
        .unwrap()
        .unwrap();
        let secs = started.elapsed().as_secs_f64();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let stderr = String::from_utf8_lossy(&out.stderr);
        let answer: String = stdout.replace('\n', " ").chars().take(80).collect();
        println!(
            "{model:<15} {effort:<6} exit {:?} {secs:5.1}s  {answer}",
            out.status.code()
        );
        assert_eq!(
            out.status.code(),
            Some(0),
            "{model}/{effort}: stdout {stdout}\nstderr tail: {}",
            stderr.lines().rev().take(15).collect::<Vec<_>>().join("\n")
        );
        assert!(
            !stdout.is_empty() && !stdout.contains('❌') && !stdout.contains("⚠️"),
            "{model}/{effort}: {stdout}"
        );
        drop(dir);
    }
    println!("total {:.1}s", started_all.elapsed().as_secs_f64());
}

#[tokio::test]
#[ignore = "live: one real ChatGPT usage read (nothing billed)"]
async fn the_usage_route_reads_the_real_5h_and_7d_windows() {
    let port = serve().await;
    let limits = chatgpt_api::fetch_limits(&format!("http://127.0.0.1:{port}/chatgpt/v1"))
        .await
        .expect("the real wham/usage reads as bars");
    println!("{limits:?}");
    assert!(limits.five_hour.is_some_and(|p| (0..=100).contains(&p)));
    assert!(limits.seven_day.is_some_and(|p| (0..=100).contains(&p)));
    let now = chrono::Utc::now().timestamp();
    assert!(
        limits
            .resets
            .five_hour
            .is_some_and(|at| at > now && at <= now + 5 * 3600)
    );
    assert!(
        limits
            .resets
            .seven_day
            .is_some_and(|at| at > now && at <= now + 7 * 86_400)
    );

    // The summary card built from those limits draws both bars with their resets, like the Claude
    // and Grok (Subscription) cards; posted to the Discord test channel, read back, deleted.
    let summary = bot::jobs::summary::Summary {
        job_id: "smoke-s11-195".into(),
        backend: "anvil".into(),
        model: Some("ChatGPT (Subscription) · GPT-6.2-Sol".into()),
        limits: Some(limits),
        ..Default::default()
    };
    let card = bot::jobs::summary::summary_embed(&summary);
    let body = card.description.clone().unwrap_or_default();
    let bar = |prefix: &str| {
        body.lines()
            .find(|l| l.starts_with(prefix))
            .unwrap_or_else(|| panic!("no {prefix} bar:\n{body}"))
            .to_owned()
    };
    let (five, week) = (bar("⏳ 5h "), bar("📅 7d "));
    assert!(five.contains(" · ↻ ") && week.contains(" · ↻ "), "{body}");
    println!("bars: {five} | {week}");

    let dev = crate::smoke_harness_providers::dev_settings();
    let (token, channel) = crate::smoke_harness_providers::test_channel(&dev);
    let out = bot::out::Out::new(
        Arc::new(bot::out::Twilight::new(token.clone())),
        common::redact::SharedRedactor::default(),
    );
    let sent = out
        .send(
            channel,
            &bot::out::Message {
                embeds: vec![card],
                ..Default::default()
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
    out.delete(bot::out::MessageRef {
        channel,
        message: sent,
    })
    .await
    .expect("delete card");
    let read = back.embeds[0].description.clone().unwrap_or_default();
    assert!(
        read.contains(&five) && read.contains(&week),
        "read back:\n{read}"
    );
    println!("read back ok");
}

#[tokio::test]
#[ignore = "live: two real ChatGPT subscription turns (usage counters)"]
async fn the_real_cache_counters_reach_the_usage_marker() {
    let port = serve().await;
    let base = format!("http://127.0.0.1:{port}/chatgpt/v1");
    let key = bot::cc_api::thread_key(9);
    let dir = tempfile::tempdir().unwrap();
    let session_dir = dir.path().to_string_lossy().into_owned();
    let mut seen = Vec::new();
    for turn in 1..=2 {
        let mut env = bot::harness::profile_env(&base, Some(&key), Some(256_000));
        env.push((
            bot::harness::PROVIDER_ENV.to_string(),
            chatgpt_api::PROVIDER.to_string(),
        ));
        env.push((bot::harness::EFFORT_ENV.to_string(), "low".to_owned()));
        let session = session_dir.clone();
        let started = std::time::Instant::now();
        let out = tokio::task::spawn_blocking(move || {
            let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_saengharness"));
            command.args([
                "harness",
                "run",
                "--headless",
                "--session-id",
                "smoke-chatgpt-usage",
                "--session-dir",
                session.as_str(),
                "--model",
                "gpt-6.2-sol",
                "--prompt",
                "Ping",
            ]);
            for (name, value) in env {
                command.env(name, value);
            }
            command
                .env_remove("SAENGHARNESS_MAX_OUTPUT_TOKENS")
                .env_remove("SAENGHARNESS_LLM_HEADERS")
                .output()
        })
        .await
        .unwrap()
        .unwrap();
        let secs = started.elapsed().as_secs_f64();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(
            out.status.code(),
            Some(0),
            "turn {turn}: stderr tail: {}",
            stderr.lines().rev().take(12).collect::<Vec<_>>().join("\n")
        );
        let usage = bot::harness::usage_totals(&stderr);
        println!("turn {turn} {secs:5.1}s: {usage:?}");
        assert!(usage.calls >= 1, "turn {turn}: no SAENGHARNESS_USAGE line");
        assert!(
            usage.input > 0,
            "turn {turn}: the real backend reported no input"
        );
        assert!(
            usage.cache_hit <= usage.input,
            "turn {turn}: cached_tokens is part of input_tokens"
        );
        assert!(
            usage.cache_write <= usage.input,
            "turn {turn}: cache_write_tokens is part of input_tokens"
        );
        seen.push(usage);
    }
    println!(
        "cache read/write over two turns on one thread key: hit {} / {} (input {} / {}), write {} / {}",
        seen[0].cache_hit,
        seen[1].cache_hit,
        seen[0].input,
        seen[1].input,
        seen[0].cache_write,
        seen[1].cache_write
    );
}
