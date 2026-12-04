//! web_search chain (docs/harness.md#web_search): the bot's env names match the harness's
//! (plain tests). Live smokes: S11.2 the real `saengharness harness run` binary with a scripted
//! LLM calls `web_search`; the bot's per-turn env (`cc_api::search::harness_env`) points it at an
//! in-process cc-api, which runs Anthropic's server search on the live Claude account. S11.91
//! `surf` on the real engines and pages (no cc). S11.92 a real DeepSeek turn (non-cc provider)
//! decides to call `web_search` itself and answers with a URL from the results.
//! Run: `cargo test --test all smoke_web_search:: -- --ignored --nocapture`.

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::Arc;

use bot::cc_api::{self, Api, search};
use common::config::{self, Settings};
use serde_json::{Value, json};

use crate::smoke_cc_api::{FixedDir, live_account_dir};
use crate::smoke_harness_background::{call, scripted_provider, tool_result};

fn settings(pairs: &[(&str, &str)]) -> Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    config::load(&dir.path().join("config.toml"), move |key: &str| {
        map.get(key).cloned()
    })
    .unwrap()
}

#[test]
fn the_bot_names_the_harness_env() {
    use harness::tools::web_search as h;
    assert_eq!(search::CC_URL_ENV, h::CC_URL_ENV);
    assert_eq!(search::CC_KEY_ENV, h::CC_KEY_ENV);
}

#[test]
fn the_turn_env_follows_cc_api() {
    let on = settings(&[("SAENGHARNESS_CLAUDE_CODE_API", "true")]);
    assert_eq!(
        search::harness_env(&on, Some("http://127.0.0.1:8766"), 42),
        vec![
            (
                search::CC_URL_ENV.to_string(),
                "http://127.0.0.1:8766/v1/web_search".to_string()
            ),
            (search::CC_KEY_ENV.to_string(), cc_api::thread_key(42)),
        ]
    );
    // No socket yet or cc-api off = no env: the harness searches with surf only.
    assert!(search::harness_env(&on, None, 42).is_empty());
    let off = settings(&[("SAENGHARNESS_CLAUDE_CODE_API", "false")]);
    assert!(search::harness_env(&off, Some("http://127.0.0.1:8766"), 42).is_empty());
}

#[test]
#[ignore = "live: real saengharness binary + a real Claude subscription search; run with --ignored"]
fn a_harness_turn_searches_through_the_claude_account() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    let dir = live_account_dir();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let api = Api::new(Arc::new(FixedDir(dir)), port, reqwest::Client::new());
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            // silent-ok: serves until the test process exits
            let _ = axum::serve(listener, cc_api::routes(Arc::new(api))).await;
        });
    });
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("s1", "web_search", json!({"query": "tokio sync watch channel", "allowed_domains": ["docs.rs"], "max_results": 3}))]}),
        json!({"content": "SEARCH-OK"}),
    ]);
    let env = search::harness_env(
        &settings(&[("SAENGHARNESS_CLAUDE_CODE_API", "true")]),
        Some(&format!("http://127.0.0.1:{port}")),
        7,
    );
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path().to_string_lossy().into_owned();
    let started = std::time::Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "ws1",
            "--session-dir",
            d.as_str(),
            "--cwd",
            d.as_str(),
            "--prompt",
            "search",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .envs(env)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let v: Value = tool_result(&bodies.lock().unwrap(), "s1");
    println!("turn {} ms; web_search {v}", started.elapsed().as_millis());
    assert_eq!(v["source"], "claude", "{v}\n{stderr}");
    let results = v["results"].as_array().unwrap();
    assert!(!results.is_empty() && results.len() <= 3, "{v}");
    assert!(
        results
            .iter()
            .all(|r| r["url"].as_str().unwrap().contains("docs.rs")),
        "{v}"
    );
}

/// Live S11.91: surf alone (no cc env) on the real engines and pages.
#[test]
#[ignore = "live: real search engines and web pages; run with --ignored"]
fn surf_finds_matching_passages_on_the_live_web() {
    use harness::tools::web_search::{Backend, WebSearch};
    let rt = tokio::runtime::Runtime::new().unwrap();
    let started = std::time::Instant::now();
    let out = rt.block_on(async {
        let tool = WebSearch::with_backends(vec![Backend::Surf(Default::default())]);
        let args = harness::tools::web_search::parse_args(&json!({
            "query": "tokio spawn_blocking",
            "keywords": ["blocking thread pool"]
        }))
        .unwrap();
        tool.search(&args).await
    });
    let v: Value = serde_json::from_str(&out).unwrap();
    println!(
        "surf {} ms: results {}, passages {}, tier {}, skipped {}, warnings {}",
        started.elapsed().as_millis(),
        v["results"].as_array().map_or(0, Vec::len),
        v["passages"].as_array().map_or(0, Vec::len),
        v["tier"],
        v["skipped"],
        v["warnings"]
    );
    assert_eq!(v["source"], "surf", "{v}");
    let passages = v["passages"].as_array().expect("passages");
    assert!(!passages.is_empty(), "{v}");
    assert!(passages[0]["matched"].as_f64().unwrap() > 0.0, "{v}");
    assert!(
        passages[0]["url"].as_str().unwrap().starts_with("http"),
        "{v}"
    );
    assert_eq!(v["tier"], "keywords", "{v}");
    // mojeek is IP-blocked from this machine and no longer asked (4 engines).
    assert!(!v.to_string().contains("mojeek:"), "{v}");
}

/// Live S11.92: a real DeepSeek harness turn (no cc env, so surf) told to look something up;
/// the model calls `web_search` on its own and its answer carries a URL from the results.
#[test]
#[ignore = "live: z.ai GLM API + real search engines; run with --ignored"]
fn a_deepseek_turn_calls_web_search_and_cites_a_result() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path().to_string_lossy().into_owned();
    let started = std::time::Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "ws2",
            "--force-new",
            "--session-dir",
            d.as_str(),
            "--cwd",
            d.as_str(),
            "--prompt",
            "Use the web_search tool once to find the docs.rs page for tokio's spawn_blocking \
             function. Reply with one line: the exact URL from the search results.",
        ])
        .args(["--model", crate::dev_keys::LIVE_MODEL])
        .envs(crate::dev_keys::live_env())
        .env_remove(search::CC_URL_ENV)
        .env_remove(search::CC_KEY_ENV)
        .env("HARNESS_LOG_LEVEL", "info")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let reply = bot::harness::parse_result(&stdout, &stderr);
    println!("turn {} ms; reply {reply:?}", started.elapsed().as_millis());
    let done = stderr.lines().find(|l| l.contains("web_search: done"));
    assert!(
        done.is_some_and(|l| l.contains(r#""backend":"surf""#)),
        "no surf web_search:\n{stderr}"
    );
    assert!(reply.contains("docs.rs/tokio"), "{reply}");
}
