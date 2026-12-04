//! Live smoke S11.270 / S11.271 (owner 2026-11-25, [grok](../docs/grok.md#media-routes)): images
//! and a video through the real `/grok/v1` media routes on the owner's Grok CLI login
//! (`~/.grok/auth.json`, SuperGrok plan; refreshed and written back if near expiry) against the
//! real CLI chat proxy. Spends the plan's media quota (owner-approved: 1 image + 1 edit + 1 short
//! video per run); a failed call is not retried.
//! - S11.270 `an_image_is_generated_then_edited_through_the_real_route`: one image, then one edit
//!   of it; each answer carries `data[0].url` or `data[0].b64_json`.
//! - S11.271 `a_short_video_is_generated_and_polled_to_done`: a 1 s 480p video; the poll route
//!   reaches `status: done` with `video.url` within 5 min.
//!
//! Models: the ids the Grok CLI 1.0.88 sends (`grok-imagine-image-quality`,
//! `grok-imagine-video-1.5`); env `GROK_SMOKE_IMAGE_MODEL` / `GROK_SMOKE_VIDEO_MODEL` override.
//! Run: `cargo test --test all smoke_grok_media:: -- --ignored --nocapture --test-threads=1`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::grok_api::{self, Api};
use serde_json::{Value, json};

async fn serve() -> String {
    let home = std::env::home_dir().expect("a home dir");
    let auth = grok_api::auth_path(&home);
    assert!(
        auth.exists(),
        "no Grok CLI login at {} — run `grok login` first",
        auth.display()
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = grok_api::routes(Arc::new(Api::new(
        port,
        reqwest::Client::new(),
        auth,
        "1.0.88",
    )));
    tokio::spawn(async move {
        // silent-ok: the smoke server dies with the test runtime
        let _ = axum::serve(listener, app).await;
    });
    format!("http://127.0.0.1:{port}/grok/v1")
}

fn model(env: &str, default: &str) -> String {
    // config-ok: a smoke-only override, not a bot setting
    std::env::var(env)
        .ok()
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| default.to_owned())
}

/// POST `body` to `<base>/<route>`; panics with the route's own answer on a non-2xx.
async fn post(base: &str, route: &str, body: Value) -> Value {
    let started = Instant::now();
    let response = reqwest::Client::new()
        .post(format!("{base}/{route}"))
        .json(&body)
        .send()
        .await
        .expect("the bot route answers");
    let status = response.status();
    let text = response.text().await.unwrap();
    println!(
        "{route}: {status} in {:?}, {} bytes",
        started.elapsed(),
        text.len()
    );
    assert!(status.is_success(), "{route} {status}: {text}");
    serde_json::from_str(&text).expect("a JSON answer")
}

/// `data[0]` as an image source for an edit: its URL, else its base64 as a data URL.
fn first_image(answer: &Value) -> String {
    let first = &answer["data"][0];
    if let Some(url) = first["url"].as_str().filter(|u| !u.is_empty()) {
        return url.to_owned();
    }
    let b64 = first["b64_json"]
        .as_str()
        .unwrap_or_else(|| panic!("no data[0].url or b64_json: {}", shape(answer)));
    assert!(b64.len() > 1000, "a real image, not {} chars", b64.len());
    format!("data:image/jpeg;base64,{b64}")
}

/// The answer's keys with long strings cut, for a failure message.
fn shape(answer: &Value) -> String {
    let text = answer.to_string();
    text.chars().take(400).collect()
}

#[tokio::test]
#[ignore = "live: spends the Grok plan's image quota (1 image + 1 edit); run with --ignored"]
async fn an_image_is_generated_then_edited_through_the_real_route() {
    let base = serve().await;
    let image_model = model("GROK_SMOKE_IMAGE_MODEL", "grok-imagine-image-quality");
    let made = post(
        &base,
        "images/generations",
        json!({"model": image_model, "prompt": "A small red cube on a white table, studio light", "n": 1}),
    )
    .await;
    let source = first_image(&made);
    println!("generated: {}", &source[..source.len().min(80)]);
    let edited = post(
        &base,
        "images/edits",
        json!({
            "model": image_model,
            "prompt": "Make the cube blue",
            "image": {"url": source, "type": "image_url"},
        }),
    )
    .await;
    let out = first_image(&edited);
    println!("edited: {}", &out[..out.len().min(80)]);
}

#[tokio::test]
#[ignore = "live: spends the Grok plan's video quota (one 1 s 480p clip); run with --ignored"]
async fn a_short_video_is_generated_and_polled_to_done() {
    let base = serve().await;
    let started = post(
        &base,
        "videos/generations",
        json!({
            "model": model("GROK_SMOKE_VIDEO_MODEL", "grok-imagine-video-1.5"),
            "prompt": "Gentle waves on a beach at sunset",
            "duration": 1,
            "resolution": "480p",
        }),
    )
    .await;
    let id = started["request_id"]
        .as_str()
        .unwrap_or_else(|| panic!("no request_id: {}", shape(&started)))
        .to_owned();
    println!("request_id: {id}");
    let deadline = Instant::now() + Duration::from_secs(300);
    let client = reqwest::Client::new();
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let response = client
            .get(format!("{base}/videos/{id}"))
            .send()
            .await
            .expect("the poll route answers");
        let status = response.status();
        let body: Value = response.json().await.expect("a JSON poll answer");
        assert!(status.is_success(), "poll {status}: {}", shape(&body));
        match body["status"].as_str() {
            Some("done") => {
                let url = body["video"]["url"]
                    .as_str()
                    .unwrap_or_else(|| panic!("done without video.url: {}", shape(&body)));
                assert!(url.starts_with("https://"), "{url}");
                println!("done: {url}");
                return;
            }
            Some("failed" | "expired") => panic!("video {}: {}", body["status"], shape(&body)),
            other => println!("poll: {other:?}"),
        }
        assert!(
            Instant::now() < deadline,
            "not done in 5 min: {}",
            shape(&body)
        );
    }
}
