//! Live smoke (docs/harness.md#images, docs/cc-api.md#body-cap; job 09bdfabf, 2026-11-04): a
//! harness session resends every screenshot each call; 16 of them (7.9 MB) outgrew cc-api's old
//! 8 MiB body cap and every later turn died with `Harness error: Agent run error: Payload Too Large`.
//! 1. A seeded session of 21 screenshots (9.9 MB) resumed by a real `saengharness harness run` before
//!    the real `cc_api::routes` and a stub upstream: the harness trims to the newest 6 (3 MiB keep
//!    budget), the upstream sees only those, the session is saved trimmed.
//! 2. The same on the live Claude account (Haiku, real noise PNGs): the trimmed history (tool
//!    results followed by the trim note) is accepted and answered.
//! 3. A 9.4 MB body (9 noise pictures, then a solid red one) sent straight to cc-api: live Claude
//!    names the last picture's color, so the body's end reached the model (cap 128 MB; before:
//!    413 from cc-api itself, no upstream call).
//!
//! Unverified here: a real Discord job (the bot spawns the same harness).
//! Run: `cargo test --test all smoke_harness_images:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use bot::cc_api;
use common::llm::{Message, ToolCall};
use harness::compact::TRIMMED_IMAGE_NOTE;
use harness::session::{self, RunState};
use serde_json::{Value, json};

use crate::smoke_cc_api::live_account_dir;
use crate::smoke_cc_api_cut_stream::sse;
use crate::smoke_cc_api_keepalive::{serve, stub_account};

const SESSION: &str = "shots";

/// Per upstream call: request body bytes and the base64 of every image block.
type Seen = Arc<Mutex<Vec<(usize, Vec<String>)>>>;

/// A `side`² RGB noise PNG (incompressible, ~3 B per pixel), base64.
pub(crate) fn noise_png(side: u32, seed: u32) -> String {
    let mut state = seed.wrapping_mul(0x9E37_79B9) | 1;
    let picture = image::RgbImage::from_fn(side, side, |_, _| {
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state & 0xFF) as u8
        };
        image::Rgb([next(), next(), next()])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
    base64::engine::general_purpose::STANDARD.encode(png.into_inner())
}

/// A 64² solid red PNG, base64.
pub(crate) fn red_png() -> String {
    let picture = image::RgbImage::from_pixel(64, 64, image::Rgb([255, 0, 0]));
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
    base64::engine::general_purpose::STANDARD.encode(png.into_inner())
}

/// Writes a session whose screenshots sit as `read_files` leaves them (call, `[IMAGE]` result,
/// picture); returns the file size.
fn seed(dir: &Path, pictures: &[String]) -> u64 {
    let mut messages = vec![Message::User("Look at each screenshot of the game.".into())];
    for (n, data) in pictures.iter().enumerate() {
        let id = format!("call_{n}");
        messages.push(Message::Assistant {
            text: String::new(),
            reasoning: String::new(),
            tool_calls: vec![ToolCall {
                id: id.clone(),
                name: "read_files".into(),
                arguments: json!({"paths": [format!("shot{n}.png")]}).to_string(),
            }],
        });
        messages.push(Message::Tool {
            tool_call_id: id,
            content: "[IMAGE] The picture follows this result. OCR text:\n".into(),
        });
        messages.push(Message::Image {
            media_type: "image/png".into(),
            data: data.clone(),
        });
    }
    messages.push(Message::Assistant {
        text: "Seen them all.".into(),
        reasoning: String::new(),
        tool_calls: vec![],
    });
    let state = RunState {
        messages,
        output: session::Output::Text {
            text: "Seen them all.".into(),
        },
        system: String::new(),
        ended_at: None,
    };
    let file = session::file_path(dir, SESSION);
    session::save(&file, &state).unwrap();
    std::fs::metadata(&file).unwrap().len()
}

/// (pictures, trim notes) in the saved session.
fn saved(dir: &Path) -> (usize, usize) {
    let state = session::load(&session::file_path(dir, SESSION))
        .unwrap()
        .unwrap();
    let count = |want: fn(&Message) -> bool| state.messages.iter().filter(|m| want(m)).count();
    (
        count(|m| matches!(m, Message::Image { .. })),
        count(|m| matches!(m, Message::User(text) if text == TRIMMED_IMAGE_NOTE)),
    )
}

/// One real `saengharness harness run` resuming the seeded session via cc-api at `port`.
async fn resume(port: u16, dir: &Path, model: &str) -> Output {
    let base = format!("http://127.0.0.1:{port}/v1");
    let dir = dir.to_string_lossy().into_owned();
    let model = model.to_owned();
    tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_saengharness"))
            .args(["harness", "run", "--headless", "--json"])
            .args(["--session-id", SESSION])
            .args(["--session-dir", dir.as_str(), "--cwd", dir.as_str()])
            .args(["--model", model.as_str()])
            .args(["--prompt", "Reply with the single word DONE."])
            .envs(bot::harness::profile_env(&base, Some("x"), None))
            .env("HARNESS_LOG_LEVEL", "info")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    })
    .await
    .unwrap()
}

/// The `run_result` reply text, plus all output for failure messages.
fn reply(out: &Output) -> (String, String) {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let text = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|line| line["type"] == "run_result")
        .and_then(|line| line["output"]["text"].as_str().map(str::to_owned))
        .unwrap_or_default(); // silent-ok: no result line = empty reply, the asserts show the output
    let all = format!("{stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    (text, all)
}

/// An Anthropic stand-in that records each request and answers `TRIMMED-OK`.
async fn recording_upstream(seen: Seen) -> String {
    let app = axum::Router::new()
        .route(
            "/v1/messages",
            axum::routing::post(move |body: axum::body::Bytes| {
                let seen = seen.clone();
                async move {
                    let request: Value = serde_json::from_slice(&body).unwrap();
                    let pictures = request["messages"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|m| m["content"].as_array())
                        .flatten()
                        .filter(|block| block["type"] == "image")
                        .filter_map(|block| block["source"]["data"].as_str().map(str::to_owned))
                        .collect();
                    seen.lock().unwrap().push((body.len(), pictures));
                    let events = sse(&[
                        json!({"type": "message_start", "message": {"id": "m", "model": "claude-opus-5-5", "usage": {"input_tokens": 5}}}),
                        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "TRIMMED-OK"}}),
                        json!({"type": "content_block_stop", "index": 0}),
                        json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 3}}),
                        json!({"type": "message_stop"}),
                    ]);
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        events,
                    )
                }
            }),
        )
        .layer(axum::extract::DefaultBodyLimit::max(cc_api::MAX_BODY_BYTES));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        // silent-ok: serves until the test process exits
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}/v1/messages")
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real cc-api routes + real saengharness harness run on a stub upstream; run with --ignored"]
async fn a_screenshot_heavy_session_is_trimmed_before_it_reaches_upstream() {
    // 21 pictures of 470 KB (the job's average): 9.9 MB, over the old 8 MiB cap.
    let pictures: Vec<String> = (0..21)
        .map(|n| format!("{n:04}{}", "A".repeat(469_996)))
        .collect();
    let work = tempfile::tempdir().unwrap();
    let seeded = seed(work.path(), &pictures);
    assert!(seeded > 8 * 1024 * 1024, "{seeded}");
    let (_account, dir) = stub_account();
    let seen: Seen = Arc::default();
    let port = serve(dir, Some(recording_upstream(seen.clone()).await)).await;
    let out = resume(port, work.path(), "claude-opus-5-5").await;
    let (text, all) = reply(&out);
    assert_eq!(out.status.code(), Some(0), "{all}");
    assert_eq!(text, "TRIMMED-OK", "{all}");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "one upstream call");
    let (body, sent) = &seen[0];
    // 6 x 470 KB fit the 3 MiB keep budget, 7 do not.
    assert_eq!(sent, &pictures[15..].to_vec());
    assert!(*body < 3_500_000, "{body}");
    assert_eq!(saved(work.path()), (6, 15));
    let trimmed = all
        .lines()
        .find(|line| line.contains("Images trimmed"))
        .unwrap_or_default(); // silent-ok: missing line fails the assert below
    assert!(trimmed.contains("\"removed\":15"), "{all}");
    println!("seeded {seeded} B, upstream body {body} B, {trimmed}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: spends a real Claude subscription turn (Haiku, 6 pictures)"]
async fn a_trimmed_session_still_answers_on_live_claude() {
    // Real noise PNGs of ~463 KB base64: 21 of them = 9.7 MB.
    let pictures: Vec<String> = (0..21).map(|n| noise_png(340, n)).collect();
    let work = tempfile::tempdir().unwrap();
    let seeded = seed(work.path(), &pictures);
    let port = serve(live_account_dir(), None).await;
    let out = resume(port, work.path(), "claude-haiku-5-5").await;
    let (text, all) = reply(&out);
    println!(
        "seeded {seeded} B: exit {:?}, reply {text:?}, saved {:?}",
        out.status.code(),
        saved(work.path())
    );
    assert_eq!(out.status.code(), Some(0), "{all}");
    assert!(text.to_uppercase().contains("DONE"), "{all}");
    assert_eq!(saved(work.path()), (6, 15));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: spends a real Claude subscription turn (Haiku, 10 pictures, 9.4 MB body)"]
async fn a_body_over_the_old_8_mib_cap_reaches_live_claude() {
    let mut content = vec![
        json!({"type": "text", "text": "What is the main color of the LAST picture? Reply with one word."}),
    ];
    let pictures = (0..9).map(|n| noise_png(512, 100 + n)).chain([red_png()]);
    content.extend(pictures.map(|data| {
        json!({"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{data}")}})
    }));
    let body = json!({
        "model": "claude-haiku-5-5",
        "stream": false,
        "max_tokens": 400,
        "messages": [{"role": "user", "content": content}],
    })
    .to_string();
    assert!(body.len() > 8 * 1024 * 1024, "{}", body.len());
    let port = serve(live_account_dir(), None).await;
    let response = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .header("content-type", "application/json")
        .body(body.clone())
        .send()
        .await
        .unwrap();
    let status = response.status();
    let answer: Value = response.json().await.unwrap();
    let text = answer["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or_default(); // silent-ok: no text fails the assert below with the whole answer
    println!(
        "{} B body: {status}, reply {text:?}, usage {}",
        body.len(),
        answer["usage"]
    );
    assert_eq!(status, 200, "{answer}");
    assert!(
        text.to_lowercase().contains("red"),
        "the body's last picture reached the model: {answer}"
    );
}
