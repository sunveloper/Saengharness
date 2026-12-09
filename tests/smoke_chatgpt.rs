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

async fn serve_with(ws_enabled: bool) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let api = Api::new(port, chatgpt_api::http_client(), auth(), VERSION).with_ws(ws_enabled);
    let app = chatgpt_api::routes(Arc::new(api));
    tokio::spawn(async move {
        // silent-ok: the smoke server dies with the test runtime
        let _ = axum::serve(listener, app).await;
    });
    port
}

async fn serve() -> u16 {
    serve_with(true).await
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

#[derive(Debug)]
struct StepResult {
    text: String,
    call: Option<(String, String, String)>,
    prompt_tokens: u64,
    cached_tokens: u64,
    output_tokens: u64,
    secs: f64,
}

async fn run_sse_step(
    client: &reqwest::Client,
    url: &str,
    thread_key: &str,
    turn_id: &str,
    body: &serde_json::Value,
) -> StepResult {
    let started = std::time::Instant::now();
    let resp = client
        .post(url)
        .bearer_auth(thread_key)
        .header(chatgpt_api::AGENT_HEADER, "main")
        .header(chatgpt_api::TURN_HEADER, turn_id)
        .json(body)
        .send()
        .await
        .expect("smoke request sent");
    let status = resp.status();
    let raw = resp.text().await.expect("smoke sse body");
    assert_eq!(status, 200, "status {status}: {raw}");
    let mut text = String::new();
    let mut call_id = String::new();
    let mut call_name = String::new();
    let mut call_args = String::new();
    let mut prompt_tokens = 0u64;
    let mut cached_tokens = 0u64;
    let mut output_tokens = 0u64;
    for line in raw.lines() {
        let Some(data) = line.strip_prefix("data: ") else {
            continue;
        };
        if data == "[DONE]" {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(data) else {
            continue;
        };
        if let Some(err) = v.get("error") {
            panic!("upstream error chunk: {err}");
        }
        if let Some(delta) = v.pointer("/choices/0/delta") {
            if let Some(c) = delta.get("content").and_then(serde_json::Value::as_str) {
                text.push_str(c);
            }
            if let Some(tc) = delta.pointer("/tool_calls/0") {
                if let Some(id) = tc.get("id").and_then(serde_json::Value::as_str) {
                    call_id = id.to_owned();
                }
                if let Some(n) = tc
                    .pointer("/function/name")
                    .and_then(serde_json::Value::as_str)
                {
                    call_name = n.to_owned();
                }
                if let Some(a) = tc
                    .pointer("/function/arguments")
                    .and_then(serde_json::Value::as_str)
                {
                    call_args.push_str(a);
                }
            }
        }
        if let Some(u) = v.get("usage") {
            prompt_tokens = u
                .get("prompt_tokens")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(prompt_tokens);
            cached_tokens = u
                .pointer("/prompt_tokens_details/cached_tokens")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(cached_tokens);
            output_tokens = u
                .get("completion_tokens")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(output_tokens);
        }
    }
    let call = (!call_id.is_empty()).then_some((call_id, call_name, call_args));
    StepResult {
        text,
        call,
        prompt_tokens,
        cached_tokens,
        output_tokens,
        secs: started.elapsed().as_secs_f64(),
    }
}

async fn run_four_step_cache_loop(label: &str, ws_enabled: bool, effort: &str, seed: u64) -> f64 {
    let port = serve_with(ws_enabled).await;
    let url = format!("http://127.0.0.1:{port}/chatgpt/v1/chat/completions");
    let client = reqwest::Client::new();
    let thread_key = bot::cc_api::thread_key(seed);
    let turn_id = format!("smoke-{label}-{seed}");

    let sys_pad: String = (1..=80)
        .map(|i| {
            format!(
                "System rule {i:03}: answer concisely and call tools when requested ({}).\n",
                i * 3
            )
        })
        .collect();
    let user_pad: String = (1..=550)
        .map(|i| format!("File src/mod_{}.rs line {i:04}: pub fn metric_{i}(x: u64) -> u64 {{ x.wrapping_mul({}) }}\n", i % 20, i + 7))
        .collect();
    let tools = serde_json::json!([{
        "type": "function",
        "function": {
            "name": "get_note",
            "description": "Retrieve a stored test note by key.",
            "parameters": {
                "type": "object",
                "properties": {"key": {"type": "string"}},
                "required": ["key"]
            }
        }
    }]);
    let mut messages = vec![
        serde_json::json!({"role": "system", "content": format!("You are a concise coding test assistant.\n{sys_pad}")}),
        serde_json::json!({"role": "user", "content": format!("{user_pad}\nCompute (17 * 23) + (19 * 29), then call get_note with key 'smoke_k'.")}),
    ];

    let mut peak_pct = 0.0f64;
    for step in 1..=4 {
        let body = serde_json::json!({
            "model": "gpt-6.2-sol",
            "stream": true,
            "reasoning_effort": effort,
            "tools": tools,
            "tool_choice": "auto",
            "parallel_tool_calls": true,
            "messages": messages,
        });
        let res = run_sse_step(&client, &url, &thread_key, &turn_id, &body).await;
        let pct = if res.prompt_tokens > 0 {
            (res.cached_tokens as f64 / res.prompt_tokens as f64) * 100.0
        } else {
            0.0
        };
        if step >= 2 && pct > peak_pct {
            peak_pct = pct;
        }
        println!(
            "[{label}] step {step} {:4.2}s in={} cached={} ({pct:5.1}%) out={} call={:?} text={:?}",
            res.secs,
            res.prompt_tokens,
            res.cached_tokens,
            res.output_tokens,
            res.call
                .as_ref()
                .map(|(id, n, _)| (id.as_str(), n.as_str())),
            res.text.chars().take(50).collect::<String>(),
        );
        assert!(
            res.prompt_tokens > 20_000,
            "{label} step {step}: prompt_tokens={}",
            res.prompt_tokens
        );
        if let Some((call_id, name, arguments)) = res.call {
            messages.push(serde_json::json!({
                "role": "assistant",
                "content": res.text,
                "tool_calls": [{
                    "id": call_id,
                    "type": "function",
                    "function": {"name": name, "arguments": arguments}
                }]
            }));
            messages.push(serde_json::json!({
                "role": "tool",
                "tool_call_id": call_id,
                "content": "smoke_k=7331"
            }));
        } else {
            messages.push(serde_json::json!({"role": "assistant", "content": res.text}));
            let next_prompt = if step == 2 {
                "What value did get_note return for smoke_k? Reply just the number."
            } else {
                "Reply just OK."
            };
            messages.push(serde_json::json!({"role": "user", "content": next_prompt}));
        }
    }
    peak_pct
}

#[tokio::test]
#[ignore = "live: multi-step ChatGPT subscription prompt cache over WS primary and HTTP/2 fallback"]
async fn multi_step_tool_loop_hits_prompt_cache_over_ws_and_http_fallback() {
    let base_seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let ws_peak = run_four_step_cache_loop("ws", true, "medium", base_seed).await;
    let http_peak = run_four_step_cache_loop("http", false, "high", base_seed + 1).await;
    println!("peak cache hit (step 2+): ws={ws_peak:.1}% http={http_peak:.1}%");
    assert!(
        ws_peak >= 80.0,
        "WS primary expected >= 80% cache hit by step 2+, got {ws_peak:.1}%"
    );
    assert!(
        http_peak >= 80.0,
        "HTTP/2 sticky fallback expected >= 80% cache hit by step 2+, got {http_peak:.1}%"
    );
}
