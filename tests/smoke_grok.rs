//! Live smoke (docs/grok.md): Grok (Subscription) through the real `/grok/v1` route against the
//! real Grok CLI chat proxy, spending the owner's Grok CLI login (`~/.grok/auth.json`, env
//! `GROK_HOME` overrides; the route refreshes and writes it back if it is near expiry).
//! 1. `the_proxy_refuses_a_call_without_the_client_version`: the real route with a blank
//!    `grok_client_version` gets the proxy's `426 ... version (none) is outdated` back.
//! 2. `every_grok_profile_answers_ping_at_every_effort` (the acceptance check): for each shipped
//!    `[profile_grok*]` of `config.example.toml`, a real `saengharness harness run` on the env the
//!    bot builds (route base URL, thread key, effort, window) answers `Ping` at every effort the
//!    model takes: 4.7 Fast / 4.7 / 4.6 low..xhigh, 4.5 low..high = 15 turns.
//! Run: `cargo test --test all smoke_grok:: -- --ignored --nocapture`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use bot::grok_api::{self, Api};
use serde_json::{Value, json};

const VERSION: &str = "1.0.88";

fn auth() -> PathBuf {
    let home = std::env::home_dir().expect("a home dir");
    let path = grok_api::auth_path(&home);
    assert!(
        path.exists(),
        "no Grok CLI login at {} — run `grok login` first (no spend without one)",
        path.display()
    );
    path
}

async fn serve(version: &str) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let api = Api::new(port, reqwest::Client::new(), auth(), version);
    let app = grok_api::routes(Arc::new(api));
    tokio::spawn(async move {
        // silent-ok: the smoke server dies with the test runtime
        let _ = axum::serve(listener, app).await;
    });
    port
}

#[tokio::test]
#[ignore = "live: one real Grok proxy call (refused, nothing billed)"]
async fn the_proxy_refuses_a_call_without_the_client_version() {
    let port = serve("").await;
    let response = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/grok/v1/chat/completions"))
        .json(&json!({"model": "grok-4.6", "messages": [{"role": "user", "content": "Ping"}]}))
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let body: Value = response.json().await.unwrap();
    println!("no version header: {status} {body}");
    assert_eq!(status, 426, "{body}");
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("outdated") && message.contains("grok_client_version"),
        "{message}"
    );
}

/// The shipped grok profiles (name, model) and the provider's efforts, from the example.
fn shipped() -> (Vec<(String, String)>, Vec<String>) {
    let catalog = common::config::profiles::read(Path::new("config.example.toml")).unwrap();
    let provider = catalog
        .providers
        .iter()
        .find(|p| p.name == grok_api::PROVIDER)
        .expect("[provider_grok]");
    let profiles = catalog
        .profiles
        .iter()
        .filter(|p| p.provider == grok_api::PROVIDER)
        .map(|p| (p.name.clone(), p.model.clone()))
        .collect();
    (profiles, provider.efforts.clone())
}

#[tokio::test]
#[ignore = "live: spends 15 real Grok subscription turns"]
async fn every_grok_profile_answers_ping_at_every_effort() {
    let (profiles, efforts) = shipped();
    assert_eq!(
        profiles
            .iter()
            .map(|(_, model)| model.as_str())
            .collect::<Vec<_>>(),
        ["grok-4.7", "grok-4.7-build-fast", "grok-4.6", "grok-4.5"]
    );
    assert_eq!(efforts, ["low", "medium", "high", "xhigh"]);
    let port = serve(VERSION).await;
    let base = format!("http://127.0.0.1:{port}/grok/v1");
    // Taxonomy order for the report: 4.7 Fast, 4.7, 4.6, 4.5.
    let mut runs: Vec<(String, String)> = Vec::new();
    for model in ["grok-4.7-build-fast", "grok-4.7", "grok-4.6", "grok-4.5"] {
        for effort in grok_api::efforts_of(model) {
            runs.push((model.to_owned(), (*effort).to_owned()));
        }
    }
    assert_eq!(runs.len(), 15);
    let mut results = Vec::new();
    for (model, effort) in runs {
        let dir = tempfile::tempdir().unwrap();
        let session_dir = dir.path().to_string_lossy().into_owned();
        let mut env = bot::harness::profile_env(
            &base,
            Some(&bot::cc_api::thread_key(1)),
            Some(grok_api::CONTEXT_WINDOW as i64),
        );
        env.push((
            bot::harness::PROVIDER_ENV.to_string(),
            grok_api::PROVIDER.to_string(),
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
                "smoke-grok",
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
                .env_remove("SAENGHARNESS_AGENT_DEFAULT_PROFILE")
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
            "{model:<20} {effort:<6} exit {:?} {secs:5.1}s  {answer}",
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
        results.push((model, effort));
        drop(dir);
    }
    assert_eq!(results.len(), 15);
}
