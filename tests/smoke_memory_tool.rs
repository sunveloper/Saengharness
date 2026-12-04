//! Live smoke S5.16 (docs/smoke-checks.md): the in-process curated `memory` tool
//! (docs/harness.md#memory-tool). A real DeepSeek turn through `saengharness harness run`, with the
//! env `MemoryUi::harness_env` gives (what the bot's `harness_turn` sets, approval on), calls
//! `memory`; the write is staged in a temp bot DB. Then the `!memory pending` card is posted to
//! the real Discord test channel, read back and deleted. Asserts: one staged tool call, exit 0,
//! the fact on the card, not in the live list, card not ephemeral. Unverified: a real client click
//! (S4.2 covers the approve path).
//! Needs `[provider_zai]` in `.dev/config.toml` (`dev_keys::live_env` / `pin_live`), `DISCORD_BOT_TOKEN` and the test channel
//! in `.dev/config.toml`; refuses env `DISCORD_CHANNEL_ID` (the hosting bot's channel).
//! Run: `cargo test --test all smoke_memory_tool:: -- --ignored --nocapture`.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Instant;

use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::memory_ui::{MemoryUi, Reply};
use bot::out::{MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use memory::curated::CuratedSettings;
use twilight_model::id::Id;

const REPO: Option<&str> = Some("git:example.com/owner/smoke");

fn dev() -> config::Settings {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml");
    config::load(&file, |_| None).expect(".dev/config.toml: the owner copies it")
}

#[test]
#[ignore = "live: z.ai GLM API + real Discord test channel"]
fn the_model_stages_a_memory_write_onto_the_owner_card() {
    let dev = dev();
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let channel = Id::new(channel.trim().parse().expect("test channel id"));

    let tmp = tempfile::tempdir().unwrap();
    let ui = MemoryUi::open(
        &tmp.path().join("saengharness.db"),
        CuratedSettings::default(),
    )
    .unwrap();
    ui.command(REPO, "approval on");
    let session = tmp.path().join("session");
    std::fs::create_dir_all(&session).unwrap();
    let fact = format!("Smoke marker {} uses cargo for builds.", std::process::id());
    let prompt = format!(
        "Call the memory tool once with target \"memory\", action \"add\" and content \
         \"{fact}\". Call no other tool. Then reply with one short line.\n"
    );

    let started = Instant::now();
    let session_arg = session.to_string_lossy().into_owned();
    let mut child = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--session-dir",
            &session_arg,
        ])
        .args(["--session-id", "s1", "--force-new", "--json"])
        .current_dir(tmp.path())
        .args(["--model", crate::dev_keys::LIVE_MODEL])
        .envs(crate::dev_keys::live_env())
        .envs(ui.harness_env(REPO))
        .env("HARNESS_LOG_LEVEL", "info")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(prompt.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let run_s = started.elapsed().as_secs_f64();
    let stderr = String::from_utf8_lossy(&out.stderr);
    let called: Vec<&str> = stderr
        .lines()
        .filter(|l| l.contains("memory tool: called"))
        .collect();
    println!("--- harness {run_s:.1}s {}\ncalled: {called:?}", out.status);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(called.len(), 1, "{stderr}");
    assert!(called[0].contains("\"staged\":true"), "{stderr}");
    assert!(
        !ui.session_block(REPO).contains(&fact),
        "write was not staged"
    );

    let Reply::Card(card) = ui.command(REPO, "pending") else {
        panic!("!memory pending did not answer the card");
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let posted = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let message = out.send(channel, &card).await.expect("post card");
        let posted = client
            .message(channel, message)
            .await
            .expect("fetch card")
            .model()
            .await
            .expect("decode card");
        out.delete(MessageRef { channel, message })
            .await
            .expect("delete card");
        posted
    });
    let text: String = posted
        .embeds
        .iter()
        .map(|e| {
            let fields: Vec<&str> = e.fields.iter().map(|f| f.value.as_str()).collect();
            format!(
                "{} {} {}",
                e.title.as_deref().unwrap_or_default(),
                e.description.as_deref().unwrap_or_default(),
                fields.join(" ")
            )
        })
        .collect();
    println!(
        "--- total {:.1}s\ncard: {text}",
        started.elapsed().as_secs_f64()
    );
    assert!(
        posted.flags.is_none_or(|f| f.bits() & 64 == 0),
        "card is ephemeral"
    );
    assert!(text.contains(&fact), "card misses the fact:\n{text}");
}
