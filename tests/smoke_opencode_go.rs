//! Live smoke (docs/opencode-go.md): the OpenCode Go (Subscription) provider against the real
//! gateway with the OpenCode API key from `[provider_opencode_go] api_key` (env
//! `SAENGHARNESS_SMOKE_OPENCODE_KEY` overrides).
//! 1. `the_go_gateway_answers_ping_with_the_minted_identity` (no harness): the same headers the
//!    bot mints ride a raw `POST /chat/completions` (`Ping` -> non-empty answer), and the same call
//!    without `x-opencode-session` is refused `400 MissingSessionID` — the reason the provider
//!    sends them.
//! 2. `the_harness_answers_ping_on_the_opencode_go_profile` (the acceptance check): a real
//!    `saengharness harness run` on the env `[profile_opencode_go]` produces (`opencode_go` +
//!    `deepseek-v4.1-flash` + the identity headers) exits 0 with an answer.
//! Run: `cargo test --test all smoke_opencode_go:: -- --ignored --nocapture`.

use std::path::{Path, PathBuf};

use bot::opencode_go;
use serde_json::{Value, json};

const BASE_URL: &str = "https://opencode.ai/zen/go/v1";
const MODEL: &str = "deepseek-v4.1-flash";
const PING: &str = "Ping";

/// The key the smoke spends: env `SAENGHARNESS_SMOKE_OPENCODE_KEY`, else `[provider_opencode_go]`
/// (then `[provider_opencode]`) `api_key` from the test bot's `.dev/config.toml`, else the
/// installed bot's config.toml. Refuses with no key (no spend).
pub(crate) fn live_api_key() -> String {
    if let Ok(key) = std::env::var("SAENGHARNESS_SMOKE_OPENCODE_KEY")
        && !key.trim().is_empty()
    {
        return key;
    }
    let mut candidates = vec![PathBuf::from(".dev/config.toml")];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(Path::new(&local).join("Saengharness").join("config.toml"));
    }
    for path in &candidates {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Some(key) = key_from(&text)
        {
            return key;
        }
    }
    panic!(
        "no OpenCode API key: set SAENGHARNESS_SMOKE_OPENCODE_KEY or [provider_opencode_go] api_key \
         in .dev/config.toml or %LOCALAPPDATA%\\Saengharness\\config.toml — no spend without one"
    );
}

/// The `api_key` line of `[provider_opencode_go]`; a file still holding the key under
/// `[provider_opencode]` (the pre-Go section) is accepted as the same account.
fn key_from(text: &str) -> Option<String> {
    let mut section = "";
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            section = line;
            continue;
        }
        if matches!(section, "[provider_opencode_go]" | "[provider_opencode]")
            && let Some(rest) = line.strip_prefix("api_key")
            && let Some(value) = rest.trim_start().strip_prefix('=')
        {
            let value = value.trim().trim_matches('"');
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
    }
    None
}

/// The headers the bot sends (`bot::opencode_go::headers_for`) as reqwest pairs.
fn identity_headers() -> Vec<(String, String)> {
    let json = opencode_go::headers_for(BASE_URL, "smoke-thread").expect("the OpenCode host");
    let value: Value = serde_json::from_str(&json).expect("headers JSON");
    value
        .as_object()
        .expect("an object")
        .iter()
        .map(|(name, value)| {
            (
                name.clone(),
                value.as_str().expect("string value").to_owned(),
            )
        })
        .collect()
}

fn body_for(model: &str) -> Value {
    json!({
        "model": model,
        "messages": [{"role": "user", "content": PING}],
        "max_tokens": 1024,
        "stream": false,
    })
}

async fn ping(key: &str, identity: bool) -> (u16, String) {
    ping_model(key, identity, MODEL).await
}

async fn ping_model(key: &str, identity: bool, model: &str) -> (u16, String) {
    let mut call = reqwest::Client::new()
        .post(format!("{BASE_URL}/chat/completions"))
        .bearer_auth(key)
        .json(&body_for(model))
        .timeout(std::time::Duration::from_secs(300));
    if identity {
        for (name, value) in identity_headers() {
            call = call.header(name, value);
        }
    }
    let response = call.send().await.expect("the gateway answers");
    let status = response.status().as_u16();
    (status, response.text().await.unwrap_or_default())
}

/// The identity set is what turns a `MissingSessionID` into a served call.
#[tokio::test]
#[ignore = "live: spends one real OpenCode Go turn"]
async fn the_go_gateway_answers_ping_with_the_minted_identity() {
    let key = live_api_key();
    let (status, body) = ping(&key, false).await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body.contains("MissingSessionID"),
        "the gateway still refuses a call without the identity headers: {body}"
    );
    let (status, body) = ping(&key, true).await;
    let value: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    assert_eq!(status, 200, "upstream body: {body}");
    let text = value["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or_default();
    assert!(!text.trim().is_empty(), "completion: {body}");
    println!("opencode-go live turn ok ({MODEL}): {text}");
}

/// Owner 2026-11-14: every shipped Go profile's model answers on the real gateway, and its real
/// usage prices at Go's own `[pricing_opencode_*]` rate on `opencode_go` only (DeepSeek direct
/// keeps its `deepseek-v4-pro` price).
#[tokio::test]
#[ignore = "live: spends one real OpenCode Go turn per shipped model"]
async fn every_shipped_go_model_answers_and_prices_at_the_go_rate() {
    let key = live_api_key();
    let catalog = common::config::profiles::read(Path::new("config.example.toml")).unwrap();
    let prices = common::config::pricing::defaults().unwrap();
    let models: Vec<String> = catalog
        .profiles
        .iter()
        .filter(|p| p.provider == opencode_go::PROVIDER)
        .map(|p| p.model.clone())
        .collect();
    assert_eq!(
        models,
        [
            "deepseek-v4.1-flash",
            "grok-4.7",
            "deepseek-v4-pro",
            "kimi-k3",
            "kimi-k3.1-pro",
            "glm-5.3-flash",
            "claude-haiku-5-5"
        ]
    );
    for model in &models {
        let started = std::time::Instant::now();
        let (status, body) = ping_model(&key, true, model).await;
        assert_eq!(status, 200, "{model}: {body}");
        let value: Value = serde_json::from_str(&body).unwrap();
        let usage = &value["usage"];
        let n = |v: &Value| v.as_u64().unwrap_or(0);
        let cached = n(&usage["prompt_tokens_details"]["cached_tokens"]);
        let tokens = common::usage::cost::Tokens {
            input: n(&usage["prompt_tokens"]).saturating_sub(cached),
            output: n(&usage["completion_tokens"]),
            cache_read: cached,
            ..Default::default()
        };
        assert!(tokens.input + tokens.output > 0, "{model} usage: {usage}");
        let go = prices
            .price_for(Some(opencode_go::PROVIDER), model)
            .unwrap();
        let cost = common::usage::cost::cost_usd(&tokens, &go);
        let want = tokens.input as f64 * go.input
            + tokens.output as f64 * go.output
            + tokens.cache_read as f64 * go.cache_read;
        assert!((cost - want).abs() < 1e-12, "{model}: {cost} vs {want}");
        println!(
            "{model}: 200 in {:.1}s, in {} out {} cache {}, ${cost:.6} at ${}/{} per 1M",
            started.elapsed().as_secs_f64(),
            tokens.input,
            tokens.output,
            tokens.cache_read,
            go.input * 1e6,
            go.output * 1e6
        );
    }
    let direct = prices
        .price_for(Some("deepseek"), "deepseek-v4-pro")
        .unwrap();
    let go = prices
        .price_for(Some(opencode_go::PROVIDER), "deepseek-v4-pro")
        .unwrap();
    assert!((direct.input * 1e6 - 0.66).abs() < 1e-9 && (go.input * 1e6 - 1.74).abs() < 1e-9);
}

/// Owner 2026-11-14: the dashboard 🧮 select for OpenCode Go, built from the shipped example's
/// profiles and prices, lists dearest output first (ties: input, cache read, cache write, newer
/// id), and that order survives a real post to the Discord test channel and read-back.
#[test]
#[ignore = "live: posts to the Discord test channel"]
fn the_go_model_select_lists_dearest_output_first_through_discord() {
    let example = Path::new("config.example.toml");
    let catalog = common::config::profiles::read(example).unwrap();
    let picked = bot::profiles::resolve(&catalog, Some("opencode_go"), "").unwrap();
    let options =
        bot::dashboard::profile_options(&catalog, &picked, &bot::dashboard::select_prices(example));
    let want = [
        "opencode_kimik31pro",
        "opencode_kimik3",
        "opencode_grok47",
        "opencode_dspro",
        "opencode_go",
        "opencode_glm53flash",
        "opencode_haiku55",
    ];
    let values: Vec<_> = options.iter().map(|o| o.value.clone()).collect();
    assert_eq!(values, want);
    let card = bot::out::Message {
        content: "smoke: OpenCode Go 🧮 order".into(),
        components: vec![twilight_model::channel::message::Component::ActionRow(
            twilight_model::channel::message::component::ActionRow {
                id: None,
                components: vec![twilight_model::channel::message::Component::SelectMenu(
                    twilight_model::channel::message::component::SelectMenu {
                        id: None,
                        channel_types: None,
                        custom_id: "saengharness:smoke:go-models".into(),
                        default_values: None,
                        disabled: false,
                        kind: twilight_model::channel::message::component::SelectMenuType::Text,
                        max_values: Some(1),
                        min_values: Some(1),
                        options: Some(options),
                        placeholder: Some("🧮 Model".into()),
                        required: None,
                    },
                )],
            },
        )],
        ..Default::default()
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let read = rt.block_on(crate::smoke_bsk_install::post_and_read_selects(card));
    println!("--- read back: {read:?}");
    let labels: Vec<_> = read.iter().map(|(_, label)| label.as_str()).collect();
    assert_eq!(
        read.iter().map(|(v, _)| v.as_str()).collect::<Vec<_>>(),
        want
    );
    assert_eq!(
        labels,
        [
            "Kimi K3.1 Pro",
            "Kimi K3",
            "Grok 4.7",
            "DeepSeek V4 Pro",
            "DeepSeek V4.1 Flash",
            "GLM-5.3-Flash",
            "Claude Haiku 5.5"
        ]
    );
}

/// The acceptance check: a real harness turn on the env `[profile_opencode_go]` produces.
#[tokio::test]
#[ignore = "live: spends one real OpenCode Go turn"]
async fn the_harness_answers_ping_on_the_opencode_go_profile() {
    let key = live_api_key();
    let dir = tempfile::tempdir().unwrap();
    let session_dir = dir.path().to_string_lossy().into_owned();
    let mut env = bot::harness::profile_env(BASE_URL, Some(&key), Some(256_000));
    env.push((
        bot::harness::PROVIDER_ENV.to_string(),
        opencode_go::PROVIDER.to_string(),
    ));
    env.push((
        bot::harness::MAX_OUTPUT_TOKENS_ENV.to_string(),
        384_000.to_string(),
    ));
    env.extend(
        opencode_go::headers_for(BASE_URL, "smoke-thread")
            .map(|json| (bot::harness::HEADERS_ENV.to_string(), json)),
    );
    // Off the runtime thread: a blocking `output()` on `#[tokio::test]`'s one thread starves the
    // network futures (claude-api smoke lesson).
    let out = tokio::task::spawn_blocking(move || {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_saengharness"));
        command.args([
            "harness",
            "run",
            "--headless",
            "--session-id",
            "smoke-opencode-go",
            "--session-dir",
            session_dir.as_str(),
            "--model",
            MODEL,
            "--prompt",
            PING,
        ]);
        for (name, value) in env {
            command.env(name, value);
        }
        // The agent shell leaks SAENGHARNESS_* profile env; drop what this turn does not set.
        command
            .env_remove("SAENGHARNESS_LLM_EFFORT")
            .env_remove("SAENGHARNESS_CONTEXT_TOKENS")
            .env_remove("SAENGHARNESS_AGENT_DEFAULT_PROFILE")
            .output()
    })
    .await
    .unwrap()
    .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "exit {:?}\nstdout: {stdout}\nstderr: {stderr}",
        out.status.code()
    );
    assert!(
        !stdout.trim().is_empty() && !stdout.contains('❌'),
        "harness answer: {stdout}"
    );
    println!("opencode-go live harness turn ok: {stdout}");
}

#[cfg(test)]
mod tests {
    #[test]
    fn key_from_reads_the_opencode_sections_and_ignores_others() {
        let text = "[provider_cc]\napi_key = \"cc-key\"\n[provider_opencode_go]\napi_key = \"sk-go\"\nbase_url = \"x\"\n[provider_opencode]\napi_key = \"sk-old\"\n";
        assert_eq!(super::key_from(text).as_deref(), Some("sk-go"));
        let old = "[provider_opencode]\r\napi_key = \"sk-old\"\r\n[provider_opencode_go]\r\napi_key = \"\"\n";
        assert_eq!(super::key_from(old).as_deref(), Some("sk-old"));
        assert_eq!(
            super::key_from("[provider_opencode_go]\napi_key = \"\""),
            None
        );
        assert_eq!(
            super::key_from("[provider_deepseek]\napi_key = \"d\""),
            None
        );
    }
}
