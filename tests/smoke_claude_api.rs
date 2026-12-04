//! Live smoke (docs/claude-api.md): the real claude-api routes against the real Anthropic
//! upstream with the plain API key from `[provider_claude_api] api_key`. Serves
//! `claude_api::routes` on a loopback port, then `POST /claude_api/v1/chat/completions` over HTTP
//! (one-shot), then a streamed turn through the real `saengharness harness run`. Each test spends
//! one real Anthropic API-key turn (Haiku, the cheapest).
//! Run: `cargo test --test all smoke_claude_api:: -- --ignored --nocapture`.

use bot::claude_api::{self, Api};
use serde_json::{Value, json};
use std::sync::Arc;

/// The key the smoke spends: env `SAENGHARNESS_SMOKE_ANTHROPIC_KEY`, else `[provider_claude_api]
/// api_key` from the test bot's `.dev/config.toml`, else the installed bot's config.toml.
/// Refuses with no key (no spend).
fn live_api_key() -> String {
    if let Ok(key) = std::env::var("SAENGHARNESS_SMOKE_ANTHROPIC_KEY")
        && !key.trim().is_empty()
    {
        return key;
    }
    let mut candidates: Vec<std::path::PathBuf> =
        vec![std::path::PathBuf::from(".dev/config.toml")];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(
            std::path::Path::new(&local)
                .join("Saengharness")
                .join("config.toml"),
        );
    }
    for path in &candidates {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Some(key) = key_from(&text)
        {
            return key;
        }
    }
    panic!(
        "no Anthropic API key: set SAENGHARNESS_SMOKE_ANTHROPIC_KEY or [provider_claude_api] api_key \
         in .dev/config.toml or %LOCALAPPDATA%\\Saengharness\\config.toml — no spend without one"
    );
}

/// The `api_key` line of the `[provider_claude_api]` section (tolerates CRLF and comments).
fn key_from(text: &str) -> Option<String> {
    let mut in_section = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_section = line == "[provider_claude_api]";
            continue;
        }
        if in_section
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

async fn spawn(port_key: impl FnOnce(u16) -> Arc<Api>) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = claude_api::routes(port_key(port));
    tokio::spawn(async move {
        // silent-ok: the smoke server dies with the test runtime
        let _ = axum::serve(listener, app).await;
    });
    port
}

#[tokio::test]
#[ignore = "live: spends one real Anthropic API-key turn (Haiku)"]
async fn smoke_claude_api_live_turn() {
    let key = live_api_key();
    let port = spawn(|port| Arc::new(Api::new(port, reqwest::Client::new()))).await;
    let response = reqwest::Client::new()
        .post(format!(
            "http://127.0.0.1:{port}/claude_api/v1/chat/completions"
        ))
        .bearer_auth(&key)
        .json(&json!({
            "model": "claude-haiku-5-5",
            "messages": [
                {"role": "user", "content": "Reply with exactly PONG and nothing else."}
            ]
        }))
        .timeout(std::time::Duration::from_secs(300))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body: Value = response.json().await.unwrap_or(Value::Null);
    assert_eq!(status, 200, "upstream body: {body}");
    let text = body["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or_default();
    assert!(
        text.to_ascii_uppercase().contains("PONG"),
        "completion: {text}"
    );
    println!("claude-api live turn ok: {text}");
}

/// Live harness turn (docs/claude-api.md): the real `saengharness harness run` against the served
/// claude-api — the same spawn the harness backend does. Spends one turn.
#[tokio::test]
#[ignore = "live: spends one real Anthropic API-key turn (Haiku)"]
async fn smoke_claude_api_harness_turn() {
    let key = live_api_key();
    let port = spawn(|port| Arc::new(Api::new(port, reqwest::Client::new()))).await;
    let dir = tempfile::tempdir().unwrap();
    let session_dir = dir.path().to_string_lossy().into_owned();
    // Off the runtime thread: a blocking `output()` on `#[tokio::test]`'s one thread starves the
    // served claude-api (agy-api smoke lesson, 2026-10-27).
    let out = tokio::task::spawn_blocking(move || {
        std::process::Command::new(env!("CARGO_BIN_EXE_saengharness"))
            .args([
                "harness",
                "run",
                "--headless",
                "--session-id",
                "smoke-claude-api",
                "--session-dir",
                session_dir.as_str(),
                "--model",
                "claude-haiku-5-5",
                "--prompt",
                "Reply with exactly PONG and nothing else.",
            ])
            .env(
                "SAENGHARNESS_LLM_BASE_URL",
                format!("http://127.0.0.1:{port}/claude_api/v1"),
            )
            .env("SAENGHARNESS_LLM_API_KEY", &key)
            // The agent shell leaks SAENGHARNESS_* profile env; drop what this turn does not set.
            .env_remove("SAENGHARNESS_LLM_EFFORT")
            .env_remove("SAENGHARNESS_LLM_PROVIDER")
            .env_remove("SAENGHARNESS_MAX_OUTPUT_TOKENS")
            .env_remove("SAENGHARNESS_CONTEXT_TOKENS")
            .env_remove("SAENGHARNESS_AGENT_DEFAULT_PROFILE")
            .output()
    })
    .await
    .unwrap()
    .unwrap();
    assert!(
        out.status.success(),
        "exit {:?}: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.to_ascii_uppercase().contains("PONG"),
        "harness answer: {text}"
    );
    println!("claude-api live harness turn ok: {text}");
}

#[cfg(test)]
mod tests {
    #[test]
    fn key_from_reads_the_section_and_ignores_others() {
        let text = "[provider_cc]\napi_key = \"cc-key\"\r\n[provider_claude_api]\r\napi_key = \"sk-ant-1\"\r\nbase_url = \"x\"\n[other]\napi_key = \"no\"\n";
        assert_eq!(
            super::key_from(text).as_deref(),
            Some("sk-ant-1"),
            "the claude_api section's key wins"
        );
        assert_eq!(
            super::key_from("[provider_claude_api]\napi_key = \"\""),
            None
        );
    }
}
