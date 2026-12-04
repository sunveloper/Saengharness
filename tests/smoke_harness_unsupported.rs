//! Live smoke S10.11 (docs/smoke-checks.md, docs/harness.md Agent loop): M10.6 unsupported
//! optional field. A real bot harness turn (`Backends::run`, this build's `saengharness harness run`)
//! on profile `smoke` (`effort = "high"`) against a local OpenAI-compatible provider `strict`
//! that answers 400 to any body holding `reasoning_effort`: the harness warns, resends once
//! without it, and the reply leads with `⚠️ strict: reasoning_effort not supported (HTTP 400)`.
//! The reply is posted to the Discord test channel, read back and deleted.
//! Needs `.dev/config.toml` (`DEEPSEEK_API_KEY` for the rig's seed, `DISCORD_BOT_TOKEN`, the test
//! channel). Run: `cargo test --test all smoke_harness_unsupported:: -- --ignored --nocapture`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use common::config::keys;

use crate::smoke_harness_rollover::{post_to_discord, rig_with};

const REPLY: &str = "PONG-STRICT";
const WARNING: &str = "⚠️ strict: reasoning_effort not supported (HTTP 400)";

/// `/chat/completions` that rejects `reasoning_effort` with 400, else streams [`REPLY`].
/// Returns the base URL and the request bodies seen.
fn strict_provider() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let bodies: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = bodies.clone();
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
            let body = String::from_utf8_lossy(&body).into_owned();
            let rejected = body.contains("\"reasoning_effort\"");
            seen.lock().unwrap().push(body);
            let response = if rejected {
                let error = r#"{"error":{"message":"Unrecognized request argument supplied: reasoning_effort"}}"#;
                format!(
                    "HTTP/1.1 400 Bad Request\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{error}",
                    error.len()
                )
            } else {
                let chunk = |delta: serde_json::Value, finish: Option<&str>| {
                    let c = serde_json::json!({"id": "r1", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
                    format!("data: {c}\n\n")
                };
                let usage = serde_json::json!({"id": "r1", "choices": [], "usage": {"prompt_tokens": 50, "completion_tokens": 3}});
                format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{}{}data: {usage}\n\ndata: [DONE]\n\n",
                    chunk(serde_json::json!({"content": REPLY}), None),
                    chunk(serde_json::json!({}), Some("stop")),
                )
            };
            let _ = stream.write_all(response.as_bytes());
        }
    });
    (base, bodies)
}

#[test]
#[ignore = "live: real harness turn (local strict provider) + Discord test channel; run with --ignored"]
fn a_rejected_effort_warns_retries_without_it_and_the_reply_carries_the_warning() {
    let (base, bodies) = strict_provider();
    let rig = rig_with(&[(keys::ANVIL_DEFAULT_PROFILE.name, "smoke")], &[]);
    let file = rig.config_file();
    let mut toml = std::fs::read_to_string(&file).unwrap();
    toml.push_str(&format!(
        "\n[provider_strict]\nbase_url = \"{base}\"\napi_key = \"\"\n\n[profile_smoke]\nprovider = \"strict\"\nmodel = \"strict-model\"\neffort = \"high\"\n"
    ));
    std::fs::write(&file, toml).unwrap();

    let reply = rig.turn("u1", "Reply with PONG-STRICT only.");

    let bodies = bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    assert!(
        bodies[0].contains("\"reasoning_effort\":\"high\""),
        "{}",
        bodies[0]
    );
    assert!(!bodies[1].contains("reasoning_effort"), "{}", bodies[1]);
    assert_eq!(reply, format!("{WARNING}\n\n{REPLY}"));
    post_to_discord(&rig.dev, &reply);
}
