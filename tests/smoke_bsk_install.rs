//! Live smoke S11.27 (docs/smoke-checks.md, docs/browser.md#install; PLAN.md 4b, owner gate C
//! 2026-10-30): the pinned bsk build from real GitHub into a temp dir.
//! 1. A wrong sha256 is refused and writes nothing.
//! 2. The real pin downloads, checks, swaps a fake old exe aside (`bsk.exe.old`) and the new exe
//!    answers `bsk <PIN.version>`.
//! 3. The real `saengharness harness run` binary (agent `browser`, scripted provider) calls
//!    `browser_setup install`; the request file lands where the bot's env pointed, and the env
//!    names match on both sides.
//! 4. The approval card for that install is posted to the Discord test channel, read back
//!    (text + both buttons) and deleted.
//! 5. The supervisor loop runs on the installed exe for 3 s and keeps going (bsk's port 52800 and
//!    lock are per user, so an owner daemon already up makes the child exit at once: the loop
//!    backs off, never ends), then stops it.
//!
//! Unverified: a real client click on ✅ (the router arm is unit-tested on a loopback asset), and
//! the install over the owner's own `~/.local/bin/bsk.exe` (the smoke never touches it).
//! Needs network + `.dev/config.toml` (Discord test channel); Windows x64 only.
//! Run: `cargo test --test all smoke_bsk_install:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::bsk_setup::{self, REQUEST_ENV, REQUEST_FILE};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{MessageRef, Out, Twilight};
use common::browser_status::{PIN, Pin, bsk_version, version_number};
use common::config;
use common::redact::SharedRedactor;
use serde_json::json;
use twilight_model::id::Id;

use crate::smoke_harness_background::{call, scripted_provider, tool_result};

#[test]
#[ignore = "live: GitHub download + real harness + Discord test channel; run with --ignored"]
fn the_pinned_bsk_installs_and_the_agent_asks_through_the_card() {
    if !cfg!(all(windows, target_arch = "x86_64")) {
        println!("skip: the pin is Windows x64 only");
        return;
    }
    let started = Instant::now();
    assert_eq!(
        REQUEST_ENV,
        harness::tools::browser::INSTALL_REQUEST_ENV,
        "bot and harness agree on the request env"
    );
    assert_eq!(
        bot::harness::BROWSER_BSK_DAEMON_ENV,
        harness::tools::browser::BSK_DAEMON_ENV
    );
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("bin").join("bsk.exe");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let http = reqwest::Client::new();

    // 1. Real asset, wrong pin: refused, nothing written.
    let asset = rt
        .block_on(bsk_setup::download(&http, PIN.url))
        .expect("download");
    println!(
        "--- downloaded {} bytes in {:.1}s",
        asset.len(),
        started.elapsed().as_secs_f64()
    );
    let wrong = Pin {
        sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        ..PIN
    };
    let err = bsk_setup::install_asset(&asset, &wrong, &target, &|p| bsk_version(p)).unwrap_err();
    println!("--- wrong sha: {err}");
    assert!(err.starts_with("sha256 mismatch: got 6feeb22e"), "{err}");
    assert!(!tmp.path().join("bin").exists());

    // 2. The real pin over a fake old exe (any file stands in for the old one).
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"old").unwrap();
    let done = rt
        .block_on(bsk_setup::install(&http, &PIN, target.clone()))
        .expect("install");
    println!("--- installed: {done:?}");
    assert_eq!(version_number(&done.version), PIN.version);
    assert_eq!(done.previous, None, "the fake old exe answers no --version");
    assert_eq!(
        std::fs::read(tmp.path().join("bin").join("bsk.exe.old")).unwrap(),
        b"old"
    );
    assert_eq!(
        bsk_version(&target).as_deref().map(version_number),
        Some(PIN.version)
    );

    // 3. The real harness binary: browser_setup install writes the bot's request file.
    let session = tmp.path().join("session");
    std::fs::create_dir_all(&session).unwrap();
    let request = session.join(REQUEST_FILE);
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("i1", "browser_setup", json!({"action": "install", "reason": "smoke: bsk outdated"}))]}),
        json!({"content": "ASKED-OWNER"}),
    ]);
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--agent",
            "browser",
            "--session-id",
            "main",
            "--session-dir",
            session.to_string_lossy().as_ref(),
            "--cwd",
            session.to_string_lossy().as_ref(),
            "--model",
            "scripted-model",
            "--prompt",
            "install bsk",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .env(REQUEST_ENV, &request)
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .env_remove("SAENGHARNESS_AGENT_PROFILES")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("ASKED-OWNER"), "{stdout}");
    let result = tool_result(&bodies.lock().unwrap().clone(), "i1");
    println!("--- tool result: {result}");
    assert!(result.to_string().contains("Install requested"), "{result}");
    let reason = bsk_setup::take_request(&session).expect("request file");
    assert_eq!(reason, "smoke: bsk outdated");

    // 4. The card through real Discord (test channel), read back, deleted.
    let card = bsk_setup::machine_card(&target.to_string_lossy(), &reason).expect("card");
    let read = rt.block_on(post_and_read(card.clone()));
    println!("--- read back: {}", read.0);
    assert_eq!(read.0, card.content);
    assert_eq!(read.1, ["saengharness:bsk:ok", "saengharness:bsk:no"]);
    assert!(
        read.0
            .contains(&format!("`bsk {}` → `bsk {}`", PIN.version, PIN.version)),
        "{}",
        read.0
    );

    // 5. The supervisor loop on the installed exe never ends on a short-lived child.
    let daemon = bsk_setup::Daemon::new(&target.to_string_lossy());
    let task = rt.spawn(bsk_setup::supervise(daemon.clone()));
    std::thread::sleep(Duration::from_secs(3));
    assert!(!task.is_finished());
    rt.block_on(daemon.stop());
    task.abort();
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}

/// Posts `card` to the `.dev` test channel; returns (content, button ids) as Discord holds them.
pub(crate) async fn post_and_read(card: bot::out::Message) -> (String, Vec<String>) {
    let back = post_read_delete(card).await;
    let ids = back
        .components
        .iter()
        .flat_map(|c| match c {
            twilight_model::channel::message::Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .filter_map(|c| match c {
            twilight_model::channel::message::Component::Button(b) => b.custom_id,
            _ => None,
        })
        .filter(|id| id.starts_with("saengharness:bsk:"))
        .collect();
    (back.content, ids)
}

/// The (value, label) of every select option `card` reads back with from the test channel.
pub(crate) async fn post_and_read_selects(card: bot::out::Message) -> Vec<(String, String)> {
    post_read_delete(card)
        .await
        .components
        .iter()
        .flat_map(|c| match c {
            twilight_model::channel::message::Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .filter_map(|c| match c {
            twilight_model::channel::message::Component::SelectMenu(m) => m.options,
            _ => None,
        })
        .flatten()
        .map(|o| (o.value, o.label))
        .collect()
}

/// `card` posted to the `.dev` test channel, read back, deleted.
async fn post_read_delete(card: bot::out::Message) -> twilight_model::channel::Message {
    let dev = config::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml: the owner copies it");
    let token = dev.str(TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let out = Out::new(
        Arc::new(Twilight::new(token.clone())),
        SharedRedactor::default(),
    );
    let sent = out.send(channel, &card).await.expect("post card");
    let back = twilight_http::Client::new(token)
        .message(channel, sent)
        .await
        .expect("read back")
        .model()
        .await
        .expect("decode");
    out.delete(MessageRef {
        channel,
        message: sent,
    })
    .await
    .expect("delete card");
    back
}
