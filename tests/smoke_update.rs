//! Live smokes for the drain-then-swap update (docs/update.md, owner 2026-11-09).
//! `a_running_exe_is_swapped_and_the_successor_runs_the_new_image` (S10.33): a running "bot"
//! (`PING.EXE -t` copied in as `saengharness.exe`, so no real bot, Discord or logon task) gets the
//! real built saengharness staged as `.new`; `bot::update::swap` renames them while it runs; the
//! new `saengharness.exe --version` runs; `.old` stays while the old process lives and
//! `remove_old` deletes it once that exits. Parked jobs survive a reopen of a real bot.db.
//! `the_update_notices_post_to_the_test_channel` (S10.34): the draining (with versions),
//! updated, parked and failed notices posted to the Discord test channel and read back; the
//! parked notice's ✅ and ❌ custom ids survive the round trip.
//! Run: `cargo test -p saengharness --test all smoke_update:: -- --ignored --nocapture`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use bot::dispatch::Job;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{MessageRef, Out, Twilight};
use bot::update::{Queue, old, remove_old, staged, staged_at, swap};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::id::Id;

fn ping() -> PathBuf {
    let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Path::new(&system).join(r"System32\PING.EXE")
}

#[cfg(windows)]
#[test]
#[ignore = "live: real exe rename under a running process + the built saengharness; run with --ignored"]
fn a_running_exe_is_swapped_and_the_successor_runs_the_new_image() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("saengharness.exe");
    std::fs::copy(ping(), &exe).unwrap();
    let mut running = Command::new(&exe)
        .args(["-t", "127.0.0.1"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_saengharness"), staged(&exe)).unwrap();
    assert!(staged_at(&exe).is_some());

    let swapped = swap(&exe);
    let alive = running.try_wait().unwrap().is_none();
    let version = Command::new(&exe).arg("--version").output();
    remove_old(&exe);
    let old_kept = old(&exe).exists();
    let _ = running.kill();
    let _ = running.wait();
    remove_old(&exe);

    swapped.expect("swap under a running exe");
    assert!(alive, "the old process died during the swap");
    let version = version.expect("new exe runs");
    let printed = String::from_utf8_lossy(&version.stdout);
    assert!(printed.starts_with("saengharness "), "{printed}");
    assert!(old_kept, ".old deleted while its process ran");
    assert!(!old(&exe).exists(), ".old left after its process exited");
    assert!(staged_at(&exe).is_none());

    let db = tmp.path().join("bot.db");
    let job = Job {
        channel: Id::new(42),
        prompt: "parked across the swap".into(),
        message: None,
        new_thread: false,
        repo: None,
        backend: Some("anvil"),
        kind: bot::dispatch::TurnKind::Owner,
    };
    Queue::new(common::store::open(&db, &[bot::MIGRATIONS]).unwrap())
        .push(&job, 1)
        .unwrap();
    let replayed = Queue::new(common::store::open(&db, &[bot::MIGRATIONS]).unwrap())
        .take_all()
        .unwrap();
    assert_eq!(replayed, [(job, 1)]);
    println!(
        "swapped under pid {}; new exe printed {}",
        running.id(),
        printed.trim()
    );
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn the_update_notices_post_to_the_test_channel() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(".dev/config.toml");
    let dev = config::load(&file, |_| None).expect(".dev/config.toml: the owner copies it");
    let token = dev.str(TOKEN_KEY);
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let texts = [
        bot::update::draining_notice(&["job", "child"], bot::VERSION, "v2099.01.01.000000"),
        bot::update::updated_notice(bot::VERSION, "v2099.01.01.000000"),
        bot::update::parked_notice(),
        bot::update::failed_notice("os error 32"),
    ];
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        for text in &texts {
            let message = bot::out::Message {
                content: text.clone(),
                ..Default::default()
            };
            let id = out.send(channel, &message).await.expect("send");
            let read = client
                .message(channel, id)
                .await
                .expect("fetch")
                .model()
                .await
                .expect("decode")
                .content;
            out.delete(MessageRef {
                channel,
                message: id,
            })
            .await
            .expect("delete");
            assert_eq!(&read, text);
            println!("posted and read back: {read}");
        }
        // Owner 2026-11-13: the parked notice carries the ✅ run-now button; Discord keeps its
        // custom id (the queue row) so the click can find the job.
        let message = bot::out::Message {
            content: bot::update::parked_notice(),
            components: bot::update::components(4242),
            ..Default::default()
        };
        let id = out.send(channel, &message).await.expect("send with button");
        let read = client
            .message(channel, id)
            .await
            .expect("fetch")
            .model()
            .await
            .expect("decode");
        out.delete(MessageRef {
            channel,
            message: id,
        })
        .await
        .expect("delete");
        let ids: Vec<String> = read
            .components
            .iter()
            .flat_map(|c| match c {
                twilight_model::channel::message::Component::ActionRow(row) => row
                    .components
                    .iter()
                    .filter_map(|c| match c {
                        twilight_model::channel::message::Component::Button(b) => {
                            b.custom_id.clone()
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect();
        assert!(
            ids.iter()
                .any(|id| bot::update::parse_click(id) == Some(4242)),
            "the ✅ (row 4242) came back: {ids:?}"
        );
        // Owner 2026-11-18: and the ❌ cancel button with the same row.
        assert!(
            ids.iter()
                .any(|id| bot::update::parse_drop(id) == Some(4242)),
            "the ❌ (row 4242) came back: {ids:?}"
        );
        println!("parked notice posted with buttons {ids:?}");
    });
}
