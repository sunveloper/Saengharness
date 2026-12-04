//! Live smoke S6.8 (docs/smoke-checks.md, docs/health-report.md):
//! - `real_health_checks_run_on_this_machine`: `bot::capabilities::Probe` built from
//!   `.dev/config.toml` (optional; env never read) runs every check for real (CLI lookup, the
//!   write probe, `GetDiskFreeSpaceExW`) on a temp data dir; no Discord.
//! - `real_health_loop_posts_a_break_and_the_heal`: the real `capabilities::health_loop` over a
//!   `Probe::from_settings` on default settings (real CLI lookup, real write probes, real disk
//!   query) on a temp data dir, a real 150 ms interval: a file squatting on `sessions/` is
//!   posted once as a break, removing it is posted once as a heal; no Discord.
//! - `daily_report_posts_once_to_the_test_channel`: a real `report::Daily` on a temp db (real
//!   `registry_turns` row, real `report::collect`, real health failures) presses through the
//!   real `Out` to the test channel; the message is read back, deleted; the second press is
//!   `Used`.
//!
//! Unverified: the owner clicking 📋 in a real client (the click path is unit-tested in
//! `crates/bot/tests/dashboard.rs`). Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_health_report:: -- --ignored --nocapture`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bot::capabilities::{self, CHECK_IDS, Probe};
use bot::lifecycle::{BootSettings, CHANNEL_KEY, TOKEN_KEY};
use bot::out::{Message, MessageRef, Out, Twilight};
use bot::report::{self, Daily, Outcome, Sources};
use common::config;
use common::paths::Paths;
use common::redact::SharedRedactor;
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

/// A posted message id and the text sent.
type Sent = (Id<MessageMarker>, String);

fn dev_file() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml")
}

fn probe(data: &Path) -> Probe {
    let settings = config::load(&dev_file(), |_| None).expect("config layers");
    let boot = BootSettings::from_settings(&settings);
    let paths = Paths::new(&data.join("config.toml"), None);
    Probe::from_settings(&boot, &settings, &paths)
}

#[test]
#[ignore = "live: real CLI lookup, disk and write probe on this machine; run with --ignored"]
fn real_health_checks_run_on_this_machine() {
    let dir = tempfile::tempdir().expect("temp dir");
    let free = common::paths::free_bytes(dir.path()).expect("free bytes");
    println!("free on the temp volume: {} MB", free / 1024 / 1024);
    assert!(free > 0);
    let probe = probe(dir.path());
    let results = probe.run();
    for result in &results {
        println!(
            "{} ok={} {:?} {}",
            result.id, result.ok, result.severity, result.detail
        );
    }
    let ids: Vec<&str> = results.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, CHECK_IDS);
    let by_id = |id: &str| results.iter().find(|r| r.id == id).expect(id);
    assert!(by_id("writable").ok, "{}", by_id("writable").detail);
    assert!(by_id("disk").ok, "{}", by_id("disk").detail);
    println!("boot report: {:?}", capabilities::boot_report(&results));
    // The registry names wired features only: the post-turn ids are in, each module and doc
    // is a real file in this checkout.
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for cap in capabilities::CAPABILITIES {
        assert!(
            root.join(cap.module).is_file(),
            "{}: {}",
            cap.id,
            cap.module
        );
        assert!(root.join(cap.doc).is_file(), "{}: {}", cap.id, cap.doc);
    }
    let ids: Vec<&str> = capabilities::CAPABILITIES.iter().map(|c| c.id).collect();
    for id in [
        "gate",
        "preference",
        "self_repair",
        "verify_gate",
        "sloppy_guard",
    ] {
        assert!(ids.contains(&id), "{id} missing from the registry");
    }
    println!("registry: {}", ids.join(", "));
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

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn daily_report_posts_once_to_the_test_channel() {
    let dev = config::load(&dev_file(), |_| None).expect(".dev/config.toml");
    let (token, channel) = test_channel(&dev);
    let dir = tempfile::tempdir().expect("temp dir");
    let db = dir.path().join("saengharness.db");
    let state = common::store::open(&db, &[bot::MIGRATIONS]).expect("bot store");
    let turns = common::store::open(&db, &[memory::MIGRATIONS]).expect("memory store");
    let now = report::now();
    turns
        .execute(
            "INSERT INTO registry_turns (job_id, channel_id, repo_key, backend, status, ts, prompt,
                 result, is_new_thread, followup_attempt, repo_map_chars, carryover_chars,
                 memory_chars, usable_for_instruction, signature, created_at, updated_at, tokens)
             VALUES ('smoke-1', 1, 'git:github.com/acme/smoke', 'claude', 'done', ?1,
                 'S6.8 smoke turn', '', 0, 0, 0, 0, 0, 1, '', 0, 0,
                 '{\"cache_read\": 900, \"input\": 100}')",
            [now - 60],
        )
        .expect("insert turn");
    let probe = Arc::new(probe(dir.path()));
    let sources = Sources {
        goal: Box::new(|_| Vec::new()),
        gates: Box::new(|_| Vec::new()),
        health: Box::new(move || capabilities::failures(&probe.run())),
    };
    let turns = Mutex::new(turns);
    let daily = Daily::new(
        state,
        Box::new(move |since, until| {
            let turns = turns.lock().expect("turns");
            report::collect(&turns, &sources, since, until).map_err(|e| e.to_string())
        }),
    );
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let sent: Arc<Mutex<Vec<Sent>>> = Arc::default();
        let send = |text: String| {
            let out = out.clone();
            let sent = sent.clone();
            async move {
                let message = Message {
                    content: text.clone(),
                    ..Message::default()
                };
                let id = out
                    .send(channel, &message)
                    .await
                    .map_err(|e| e.to_string())?;
                sent.lock().expect("sent").push((id, text));
                Ok(())
            }
        };
        assert_eq!(daily.press(now, send).await, Outcome::Posted);
        assert!(daily.used_today(now));
        assert_eq!(daily.press(now, send).await, Outcome::Used);
        let sent = sent.lock().expect("sent").clone();
        assert_eq!(sent.len(), 1);
        let client = twilight_http::Client::new(token);
        for (id, text) in sent {
            let read = client.message(channel, id).await.expect("fetch");
            let read = read.model().await.expect("decode").content;
            println!("posted + read back:\n{read}");
            assert_eq!(read, text);
            assert!(read.contains("acme/smoke"), "{read}");
            out.delete(MessageRef {
                channel,
                message: id,
            })
            .await
            .expect("delete");
        }
    });
}

#[test]
#[ignore = "live: real health loop on a temp data dir with a real interval; run with --ignored"]
fn real_health_loop_posts_a_break_and_the_heal() {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = dir.path().join("config.toml");
    let settings = config::load(&config, |_| None).expect("default settings");
    let boot = BootSettings::from_settings(&settings);
    let paths = Paths::new(&config, None);
    let probe = Arc::new(Probe::from_settings(&boot, &settings, &paths));
    let first = probe.run();
    for result in &first {
        println!("{} ok={} {}", result.id, result.ok, result.detail);
    }
    let writable = first.iter().find(|r| r.id == "writable").expect("writable");
    assert!(writable.ok, "{}", writable.detail);
    let sessions = dir.path().join("sessions");
    assert!(sessions.is_dir(), "the write probe creates sessions/");
    let before: Vec<String> = capabilities::failures(&first);

    // Break: a file takes the place of the sessions dir.
    std::fs::remove_dir(&sessions).expect("remove sessions");
    std::fs::write(&sessions, "squatter").expect("squatter");
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let sent: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = sent.clone();
    let heal_path = sessions.clone();
    rt.block_on(async {
        let task = tokio::spawn(capabilities::health_loop(
            probe.clone(),
            std::time::Duration::from_millis(150),
            move |text| {
                let sink = sink.clone();
                async move { sink.lock().expect("sent").push(text) }
            },
        ));
        // Boot run reports the break; two intervals later nothing new is posted.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert_eq!(sent.lock().expect("sent").len(), 1, "{:?}", sent.lock());
        std::fs::remove_file(&heal_path).expect("remove squatter");
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        task.abort();
    });
    let sent = sent.lock().expect("sent").clone();
    println!(
        "failures before the break: {before:?}
posted: {sent:#?}"
    );
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(
        sent[0].starts_with("🩺 health check ตอนเปิดบอท"),
        "{}",
        sent[0]
    );
    assert!(sent[0].contains("`writable`"), "{}", sent[0]);
    assert!(sent[1].contains("• ✅ `writable` กลับมาปกติ"), "{}", sent[1]);
}
