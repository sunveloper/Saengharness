//! S11.205 — the live opencode-api route: `GET /opencode/v1/models` and one streaming
//! `POST /opencode/v1/chat/completions` through the bot's own OpenAI-compatible front end, with the
//! Bearer the LAN gate asks for. `#[ignore]`: needs the bot running and a real Go key.
//!
//! Run with the web port and secret of the running bot:
//! `cargo test -p bot --test all smoke_opencode_api -- --ignored --nocapture`
//! (`SAENGHARNESS_SMOKE_PORT`, `SAENGHARNESS_SMOKE_SECRET`, optional `SAENGHARNESS_SMOKE_MODEL`).

use serde_json::{Value, json};

fn env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

#[tokio::test]
#[ignore = "live: needs the running bot, its api_secret and a real OpenCode Go key"]
async fn the_opencode_front_end_lists_models_and_streams_one_turn() {
    let Some(port) = env("SAENGHARNESS_SMOKE_PORT") else {
        panic!("set SAENGHARNESS_SMOKE_PORT to the running bot's web port (docs/opencode-api.md)");
    };
    let secret = env("SAENGHARNESS_SMOKE_SECRET").expect(
        "set SAENGHARNESS_SMOKE_SECRET to [saengharness] api_secret (the Bearer the route wants)",
    );
    let model = env("SAENGHARNESS_SMOKE_MODEL").unwrap_or_else(|| "deepseek-v4.1-flash".to_owned());
    let base = format!("http://127.0.0.1:{port}/opencode/v1");
    let client = reqwest::Client::new();

    let catalog: Value = client
        .get(format!("{base}/models"))
        .header("host", format!("127.0.0.1:{port}"))
        .header("authorization", format!("Bearer {secret}"))
        .send()
        .await
        .expect("models request")
        .json()
        .await
        .expect("models json");
    let ids: Vec<&str> = catalog["data"]
        .as_array()
        .expect("data array")
        .iter()
        .filter_map(|model| model["id"].as_str())
        .collect();
    assert!(ids.len() > 1, "the taxonomy lists its Go models: {ids:?}");

    let response = client
        .post(format!("{base}/chat/completions"))
        .header("host", format!("127.0.0.1:{port}"))
        .header("authorization", format!("Bearer {secret}"))
        .json(&json!({
            "model": model,
            "stream": true,
            "messages": [{"role": "user", "content": "Reply with the single word OK."}],
            "max_tokens": 32,
        }))
        .send()
        .await
        .expect("chat request");
    assert_eq!(response.status().as_u16(), 200, "the gateway answered");
    let text = response.text().await.expect("stream body");
    assert!(text.contains("data:"), "a stream came back: {text}");
    println!("S11.205 ok: {} bytes of SSE, model {model}", text.len());
}
