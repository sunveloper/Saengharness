//! Live smokes S8.10 / S8.11 (docs/smoke-checks.md, docs/lounge.md): the real memory-API server
//! with the lounge routes (`memory_api::start_with` + `lounge::routes`, the boot wiring).
//! - S8.10 on `SAENGHARNESS_LOUNGE_PORT` 8766: 401 without the secret, 415 on a non-JSON write, 55
//!   posts over HTTP (the dropped `/api/codegraph` is 404), GET returns the newest 50 oldest-first, the table holds 50.
//! - S8.11 on an OS-picked port: a task created over HTTP for a real Discord thread in the test
//!   channel; `scheduler::run_due` past its slot fires it (the prompt is posted into the thread as
//!   the job stand-in and read back) and moves it one grid slot; the thread is deleted, the next
//!   tick reads it Gone and deletes the task.
//!
//! Unverified: `LiveHost::start` (needs the job consumer; FIFO is the per-channel job lock,
//! `crates/bot/tests/jobs.rs`). Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all -- --ignored --exact smoke_lounge::<name> --nocapture`.

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::lounge::{Lounge, LoungeApi, MAX_ENTRIES};
use bot::out::{ChannelState, Message, MessageRef, Out, Twilight};
use bot::scheduler::{self, Host, HostFut};
use common::config;
use common::redact::SharedRedactor;
use serde_json::{Value, json};
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

const SECRET: &str = "smoke-s8-10-secret";
const STARTER: &str = "smoke S8.11: scheduled task";

fn dev_settings() -> config::Settings {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml");
    config::load(&file, |_| None).expect(".dev/config.toml: the owner copies it")
}

fn test_channel(dev: &config::Settings) -> (String, Id<ChannelMarker>) {
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(
        channel
            .trim()
            .parse()
            .expect("test channel id is not a number"),
    );
    (token, channel)
}

/// Starts the boot's server with the lounge routes; returns the bound port.
fn serve(dir: &Path, port: u16, store: Arc<Lounge>) -> u16 {
    let file = dir.join("config.toml");
    std::fs::write(&file, format!("SAENGHARNESS_LOUNGE_PORT = {port}\n")).unwrap();
    let settings = config::load(&file, |_| None).unwrap();
    let slot = Arc::new(OnceLock::<u16>::new());
    let server = bot::memory_api::start_with(&settings, &dir.join("bot.db"), |port| {
        let _ = slot.set(port);
        bot::lounge::routes(Arc::new(LoungeApi {
            store: store.clone(),
            port,
            secret: SECRET.to_owned(),
        }))
    })
    .expect("memory API bound")
    .expect("memory API started");
    tokio::spawn(server);
    *slot.get().unwrap()
}

async fn call(port: u16, method: reqwest::Method, path: &str, body: Option<Value>) -> (u16, Value) {
    let mut request = reqwest::Client::new()
        .request(method.clone(), format!("http://127.0.0.1:{port}{path}"))
        .header("X-Api-Secret", SECRET);
    if method != reqwest::Method::GET {
        request = request.header("Content-Type", "application/json");
    }
    if let Some(body) = body {
        request = request.body(body.to_string());
    }
    let response = request.send().await.expect("request");
    let status = response.status().as_u16();
    let text = response.text().await.expect("body");
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real HTTP server on 8766; run with --ignored"]
async fn lounge_post_list_round_trip_keeps_the_newest_50() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Lounge::open(&tmp.path().join("bot.db")).expect("lounge store"));
    // 8766 is the installed bot's web port (coexistence rule); while it runs, a free port.
    let wanted = if std::net::TcpListener::bind("0.0.0.0:8766").is_ok() {
        8766
    } else {
        println!("8766 is taken (the running bot); using a free port");
        0
    };
    let port = serve(tmp.path(), wanted, store.clone());
    println!("server on port {port}");
    let base = format!("http://127.0.0.1:{port}");
    let http = reqwest::Client::new();

    let bare = http.get(format!("{base}/api/lounge")).send().await.unwrap();
    assert_eq!(bare.status().as_u16(), 401);
    let form = http
        .post(format!("{base}/api/lounge"))
        .header("X-Api-Secret", SECRET)
        .header("Content-Type", "text/plain")
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(form.status().as_u16(), 415);
    let (status, _) = call(port, reqwest::Method::GET, "/api/codegraph", None).await;
    assert_eq!(status, 404, "/api/codegraph is dropped");

    for n in 0..55 {
        let (status, body) = call(
            port,
            reqwest::Method::POST,
            "/api/lounge",
            Some(json!({"agent": "claude", "msg": format!("smoke {n}")})),
        )
        .await;
        assert_eq!(status, 201, "{body}");
    }
    let (status, list) = call(port, reqwest::Method::GET, "/api/lounge", None).await;
    assert_eq!(status, 200);
    let msgs: Vec<&str> = list
        .as_array()
        .expect("a JSON array")
        .iter()
        .map(|e| e["msg"].as_str().unwrap())
        .collect();
    assert_eq!(msgs.len(), MAX_ENTRIES);
    assert_eq!((msgs[0], msgs[49]), ("smoke 5", "smoke 54"));
    assert_eq!(store.entries(1000).unwrap().len(), MAX_ENTRIES);
    println!(
        "ok: 401, 415, codegraph 404, 55 posts kept 50 ({:.1}s)",
        started.elapsed().as_secs_f64()
    );
}

/// Real Discord state; `start` records the prompt (the job stand-in), posted by the smoke.
struct SmokeHost {
    out: Out,
    started: Mutex<Vec<(i64, String)>>,
}

impl Host for SmokeHost {
    fn state(&self, channel: i64) -> HostFut<'_, Option<ChannelState>> {
        Box::pin(async move { self.out.channel_state(Id::new(channel as u64)).await.ok() })
    }
    fn start(&self, channel: i64, prompt: String) -> bool {
        self.started.lock().unwrap().push((channel, prompt));
        true
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "live: real HTTP server + a Discord test-channel thread; run with --ignored"]
async fn a_scheduled_task_fires_into_a_real_thread_then_closes_when_it_is_gone() {
    let started = Instant::now();
    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Lounge::open(&tmp.path().join("bot.db")).expect("lounge store"));
    let port = serve(tmp.path(), 0, store.clone());
    println!("server on port {port}");

    let out = Out::new(
        Arc::new(Twilight::new(token.clone())),
        SharedRedactor::default(),
    );
    let client = twilight_http::Client::new(token);
    // A failed earlier run leaves its starter + thread (the thread id is the starter's id).
    let recent = client
        .channel_messages(channel)
        .limit(50)
        .await
        .expect("read the test channel")
        .models()
        .await
        .expect("decode the test channel");
    for old in recent.iter().filter(|m| m.content == STARTER) {
        let _ = out.delete_channel(old.id.cast()).await;
        let _ = out
            .delete(MessageRef {
                channel,
                message: old.id,
            })
            .await;
    }
    let starter = out
        .send(
            channel,
            &Message {
                content: STARTER.into(),
                ..Message::default()
            },
        )
        .await
        .expect("starter message");
    let starter = MessageRef {
        channel,
        message: starter,
    };
    let thread = out
        .create_thread_from_message(starter, "smoke S8.11")
        .await
        .expect("create thread");

    let prompt = "smoke S8.11 scheduled prompt";
    let (status, task) = call(
        port,
        reqwest::Method::POST,
        "/api/tasks",
        Some(json!({"channel_id": thread.get(), "prompt": prompt, "interval_seconds": 60})),
    )
    .await;
    assert_eq!(status, 201, "{task}");
    let id = task["id"].as_i64().unwrap();
    // The stored slot, not the JSON one: serde_json's default float parse can be 1 ULP off.
    let slot = store.task(id).unwrap().expect("task stored").next_run_at;
    assert!(
        (task["next_run_at"].as_f64().unwrap() - slot).abs() < 1e-3,
        "{task}"
    );
    let (_, listed) = call(port, reqwest::Method::GET, "/api/tasks", None).await;
    assert!(
        listed.as_array().unwrap().iter().any(|t| t["id"] == id),
        "{listed}"
    );

    let host = SmokeHost {
        out: out.clone(),
        started: Mutex::default(),
    };
    let fired = scheduler::run_due(&store, &host, slot + 1.0).await;
    let queued = host.started.lock().unwrap().clone();
    assert_eq!(fired, 1, "{queued:?}");
    assert_eq!(queued, vec![(thread.get() as i64, prompt.to_owned())]);
    assert_eq!(store.task(id).unwrap().unwrap().next_run_at, slot + 60.0);
    let posted = out
        .send(
            thread,
            &Message {
                content: queued[0].1.clone(),
                ..Message::default()
            },
        )
        .await
        .expect("post the prompt");
    let read = client
        .message(thread, posted)
        .await
        .expect("read back")
        .model()
        .await
        .expect("decode");
    assert_eq!(read.content, prompt);

    out.delete_channel(thread).await.expect("delete thread");
    let _ = out.delete(starter).await;
    let fired = scheduler::run_due(&store, &host, slot + 61.0).await;
    assert_eq!(fired, 0);
    assert!(
        store.task(id).unwrap().is_none(),
        "task of a gone thread kept"
    );
    let (status, _) = call(
        port,
        reqwest::Method::DELETE,
        &format!("/api/tasks/{id}"),
        None,
    )
    .await;
    assert_eq!(status, 404);
    println!(
        "ok: task fired into a real thread, rescheduled +60s, closed once the thread was gone ({:.1}s)",
        started.elapsed().as_secs_f64()
    );
}
