//! Live smokes (docs/error-webhook.md#child-processes): an ERROR inside a real `saengharness
//! harness run` child (an Anvil turn whose provider refuses with HTTP 400 → `Agent execution
//! failed`) is posted to the error webhook the bot hands its children (`log::child_env`:
//! `SAENGHARNESS_LOGS_DIR` + `SAENGHARNESS_LOG_WEBHOOK`), in the utility v4 layout.
//! - `a_harness_child_posts_its_error_to_the_webhook_it_was_given`: a local capture webhook,
//!   reads the posted embed back.
//! - `a_harness_child_posts_its_error_to_the_real_discord_webhook`: the same turn against the real
//!   Discord webhook in env `SAENGHARNESS_SMOKE_ERROR_WEBHOOK_URL` (never read from config.toml);
//!   unset = skipped with a message. Discord's answer is read back from the child's log file:
//!   no `error_webhook:` warning (post failed, HTTP status) means Discord took it.
//!
//! - `quota_answers_post_nothing_and_a_repeat_across_children_posts_once` (owner 2026-11-19):
//!   a child whose provider answers `You have run out of credits` posts nothing, and two children
//!   failing with the same error into one logs dir post one report (shared claim files).
//!
//! Run: `cargo test --test all smoke_error_webhook:: -- --ignored`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

const SMOKE_URL_ENV: &str = "SAENGHARNESS_SMOKE_ERROR_WEBHOOK_URL";

/// A webhook on `127.0.0.1` that hands each POST body over the channel and answers 204.
fn capture_webhook() -> (String, mpsc::Receiver<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://{}/api/webhooks/1/smoke-token-abcdefghijkl",
        listener.local_addr().unwrap()
    );
    let (sent, bodies) = mpsc::channel();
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
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; length];
            if reader.read_exact(&mut body).is_err() {
                continue;
            }
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n");
            let _ = sent.send(serde_json::from_slice(&body).unwrap_or(Value::Null));
        }
    });
    (url, bodies)
}

/// One headless harness turn whose provider answers 400 (twice: the optional-field resend
/// included), with the child log env the bot passes. Host-leaked `SAENGHARNESS_*`/`HARNESS_*` are
/// removed first.
fn failing_turn(dir: &Path, webhook: &str) -> Output {
    failing_turn_with(dir, &dir.join("logs"), webhook, "smoke: model refused")
}

/// [`failing_turn`] with the provider's error message and the logs dir chosen.
fn failing_turn_with(dir: &Path, logs: &Path, webhook: &str, message: &str) -> Output {
    let body = json!({"error": {"message": message, "type": "invalid_request_error"}});
    let refusal = json!({"status": 400, "body": body.to_string()});
    std::fs::create_dir_all(dir).unwrap();
    let (base, _bodies) =
        crate::smoke_harness_background::scripted_provider(vec![refusal.clone(), refusal]);
    let d = dir.to_string_lossy().into_owned();
    let mut command = Command::new(env!("CARGO_BIN_EXE_saengharness"));
    for (name, _) in std::env::vars_os() {
        let text = name.to_string_lossy();
        if text.starts_with("SAENGHARNESS") || text.starts_with("HARNESS") {
            command.env_remove(&name);
        }
    }
    command
        .args([
            "harness",
            "run",
            "--headless",
            "--session-dir",
            d.as_str(),
            "--session-id",
            "s1",
            "--cwd",
            d.as_str(),
            "--prompt",
            "Say hi.",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .env(common::log::LOGS_DIR_ENV, logs)
        .env(common::log::WEBHOOK_ENV, webhook)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn log_text(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("logs").join(common::log::LOG_FILE)).unwrap_or_default()
}

#[test]
#[ignore = "live: real saengharness harness child posting to a local webhook; run with --ignored"]
fn a_harness_child_posts_its_error_to_the_webhook_it_was_given() {
    let (url, bodies) = capture_webhook();
    let tmp = tempfile::tempdir().unwrap();
    let out = failing_turn(tmp.path(), &url);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_ne!(out.status.code(), Some(0), "the turn must fail: {stderr}");
    let body = bodies
        .recv_timeout(Duration::from_secs(10))
        .unwrap_or_else(|_| {
            panic!(
                "no report posted\nstderr: {stderr}\nlog: {}",
                log_text(tmp.path())
            )
        });
    let embed = &body["embeds"][0];
    let description = embed["description"].as_str().unwrap();
    println!("title: {}\n{description}", embed["title"]);
    assert_eq!(body["username"], "Saengharness harness");
    assert_eq!(embed["title"], "ERROR: Agent execution failed");
    assert_eq!(embed["color"], 0xE7_4C3C);
    let (human, agent) = description.split_once("```text\n").unwrap();
    assert!(human.contains("📍 `src/run.rs:"), "{human}");
    assert!(human.contains(" in harness::run\n"), "{human}");
    assert!(human.contains("\n🕒 `"), "{human}");
    assert!(
        agent.contains("Debug this error in Saengharness harness "),
        "{agent}"
    );
    assert!(agent.contains(" (local "), "{agent}");
    assert!(agent.contains("smoke: model refused"), "{agent}");
    let log = log_text(tmp.path());
    assert!(log.contains("[ERROR] Agent execution failed"), "{log}");
    assert!(
        !log.contains("smoke-token-abcdefghijkl"),
        "URL leaked: {log}"
    );
    assert!(!body.to_string().contains("smoke-token-abcdefghijkl"));
}

#[test]
#[ignore = "live: posts one real report to the Discord webhook in SAENGHARNESS_SMOKE_ERROR_WEBHOOK_URL; run with --ignored"]
fn a_harness_child_posts_its_error_to_the_real_discord_webhook() {
    let Some(url) = std::env::var(SMOKE_URL_ENV) // config-ok: smoke-only env, never a setting
        .ok()
        .filter(|url| !url.trim().is_empty())
    else {
        println!("SKIPPED: set {SMOKE_URL_ENV} to a Discord webhook URL to post a real report");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let started = std::time::Instant::now();
    let out = failing_turn(tmp.path(), url.trim());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_ne!(out.status.code(), Some(0), "the turn must fail: {stderr}");
    let log = log_text(tmp.path());
    assert!(log.contains("[ERROR] Agent execution failed"), "{log}");
    // The worker WARNs every failed post or non-2xx answer; none = Discord took the report.
    assert!(
        !log.contains("error_webhook:"),
        "Discord refused the report: {log}"
    );
    assert!(!log.contains(url.trim()), "URL leaked into the log");
    println!(
        "posted one real report through the Discord webhook in {:.1} s",
        started.elapsed().as_secs_f64()
    );
}

#[test]
#[ignore = "live: real saengharness harness children posting to a local webhook; run with --ignored"]
fn quota_answers_post_nothing_and_a_repeat_across_children_posts_once() {
    let (url, bodies) = capture_webhook();
    let tmp = tempfile::tempdir().unwrap();
    let logs = tmp.path().join("logs");
    let started = std::time::Instant::now();
    let quota = failing_turn_with(
        &tmp.path().join("a"),
        &logs,
        &url,
        "You have run out of credits or need a Grok subscription.",
    );
    assert_ne!(quota.status.code(), Some(0));
    for name in ["b", "c"] {
        let out = failing_turn_with(&tmp.path().join(name), &logs, &url, "smoke: same refusal");
        assert_ne!(out.status.code(), Some(0));
    }
    let log = std::fs::read_to_string(logs.join(common::log::LOG_FILE)).unwrap();
    assert_eq!(
        log.matches("[ERROR] Agent execution failed").count(),
        3,
        "{log}"
    );
    let mut posted = Vec::new();
    while let Ok(body) = bodies.recv_timeout(Duration::from_secs(3)) {
        posted.push(body);
    }
    let texts: Vec<String> = posted.iter().map(Value::to_string).collect();
    assert_eq!(posted.len(), 1, "{texts:?}");
    assert!(texts[0].contains("smoke: same refusal"), "{}", texts[0]);
    assert!(!texts[0].contains("run out of credits"));
    let claims = std::fs::read_dir(logs.join(common::error_webhook::SHARED_SUBDIR))
        .unwrap()
        .count();
    assert_eq!(claims, 1);
    println!(
        "3 failing children: 1 report posted, 1 claim file; {:.1} s",
        started.elapsed().as_secs_f64()
    );
}
