//! Live smoke: self-repair from a real watchdog trip. A real looping child (cmd) runs under
//! `WatchHooks` until the P11 loop guard kills it; its trip plus cleaned tails and the real
//! `git status --short` of this repo become an evidence packet, saved to and reloaded from a real
//! SQLite store opened with the bot's migrations. The Discord test posts the 🛠 card to the test
//! channel, reads it back and deletes it. Unverified: a real client click on the 🛠 button (a bot
//! cannot press its own button; the router path is covered by `crates/bot/tests/self_repair.rs`).
//! Needs `.dev/config.toml` with `DISCORD_BOT_TOKEN` and the test
//! channel; refuses env `DISCORD_CHANNEL_ID` (the hosting bot's channel).
//! Run: `cargo test --test all smoke_self_repair:: -- --ignored --nocapture` (docs/dev-scripts.md#smoke).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bot::kill_job::JobProcs;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{MessageRef, Out, Twilight};
use bot::runner::{RunEnd, RunLimits, RunSpec, cli_env, run_cli};
use bot::self_repair::{self, Packet, Tripped};
use bot::watch::{Condition, Limits, Snapshots, WatchHooks, epoch_now};
use common::config;
use common::process::{Program, ProgramInputs};
use common::redact::SharedRedactor;
use common::repo_identity::{Git, SystemGit};
use twilight_model::channel::message::Component;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

const LINE: &str = "I will now re-check the configuration file to be sure it is right.";
const JOB: &str = "smokerepair";

/// Token and test channel from `.dev/`, the files the test bot reads; process env is ignored
/// so the hosting bot's values never leak in.
fn discord() -> (String, Id<ChannelMarker>) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".dev")
        .join("config.toml");
    let settings = config::load(&file, |_| None).expect(".dev/config.toml: the owner copies it");
    let token = settings.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = settings.str(CHANNEL_KEY);
    let hosting = std::env::var(CHANNEL_KEY.name).unwrap_or_default();
    assert!(
        channel.trim() != hosting.trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    let id: u64 = channel
        .trim()
        .parse()
        .expect("test channel id is not a number");
    (token, Id::new(id))
}

/// Runs a real looping child until the loop guard kills it, then builds, saves and reloads the
/// packet the delivery hook would. Returns the reloaded packet.
fn packet_from_a_real_trip(channel: u64) -> Packet {
    let dir = tempfile::tempdir().expect("tempdir");
    // Bounded (~40 s) so a broken guard fails the smoke instead of hanging it.
    let line = format!(
        "for /L %i in (1,1,40) do @(echo {LINE}& echo {LINE}& echo {LINE}& echo {LINE}& ping -n 2 -w 1000 127.0.0.1 >nul)"
    );
    let spec = RunSpec {
        program: Program::RepoTestCommand(line),
        inputs: ProgramInputs::default(),
        args: Vec::new(),
        cwd: dir.path().to_path_buf(),
        env: cli_env(std::env::vars(), &[], "", false),
        stdin: None,
        job_id: Some(JOB.to_string()),
        log_tag: String::new(),
        display_name: "TestCLI".to_string(),
        cli_path: "test".to_string(),
        install_hint: None,
        show_tool_consoles: false,
        kill_on_degenerate: false,
        limits: RunLimits {
            poll: Duration::from_millis(200),
            finish_grace: Duration::from_secs(60),
        },
    };
    let limits = Limits {
        repeat_answer_s: 2.0,
        ..Limits::default()
    };
    let mut hooks = WatchHooks::new(
        limits,
        "TestCLI",
        Some(JOB),
        Arc::new(Snapshots::default()),
        epoch_now(),
    );
    let out = run_cli(spec, &JobProcs::default(), &mut hooks).expect("run");
    assert!(matches!(out.end, RunEnd::Killed(_)), "{:?}", out.end);
    let trip = hooks.trip().expect("tripped").clone();
    assert_eq!(trip.condition, Condition::RepeatAnswer);
    let tripped = Tripped {
        backend: "TestCLI".to_string(),
        trip,
        stdout_tail: self_repair::clean(&out.stdout),
        stderr_tail: self_repair::clean(&out.stderr),
    };
    let repo = env!("CARGO_MANIFEST_DIR");
    let git_status = SystemGit::default()
        .run(repo, &["status", "--short"])
        .unwrap_or_default();
    let packet =
        self_repair::trip_packet(&tripped, JOB, channel, &git_status).expect("loop trip packet");
    let db = dir.path().join("saengharness.db");
    {
        let conn = common::store::open(&db, &[bot::MIGRATIONS]).expect("open store");
        self_repair::save(&conn, &packet).expect("save packet");
    }
    let conn = common::store::open(&db, &[bot::MIGRATIONS]).expect("reopen store");
    let loaded = self_repair::load(&conn, &packet.id).expect("packet survives a reopen");
    println!(
        "packet {} kind {} error {:?}\nstdout tail {} chars, git status {} chars",
        loaded.id,
        loaded.kind,
        loaded.error_line,
        loaded.stdout_tail.chars().count(),
        loaded.git_status.chars().count()
    );
    assert_eq!(loaded.kind, "repetition");
    assert_eq!(self_repair::classify(&loaded).0, "P11");
    assert_eq!(loaded.job_id.as_deref(), Some(JOB));
    assert_eq!(loaded.channel_id, Some(channel));
    assert!(loaded.stdout_tail.contains(LINE), "{}", loaded.stdout_tail);
    assert!(loaded.stdout_tail.chars().count() <= 1500);
    let prompt = self_repair::repair_prompt(&loaded);
    assert!(
        prompt.contains(JOB) && prompt.contains("pre-classified: P11"),
        "{prompt}"
    );
    loaded
}

#[test]
#[ignore = "live: real child process and git; run with --ignored"]
fn a_real_loop_trip_becomes_a_saved_p11_packet() {
    packet_from_a_real_trip(7);
}

#[test]
#[ignore = "live: real Discord test channel; run with --ignored"]
fn the_repair_card_posts_to_discord_and_reads_back() {
    let (token, channel) = discord();
    let packet = packet_from_a_real_trip(channel.get());
    let card = self_repair::repair_message(&packet);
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
    let embed = posted
        .embeds
        .iter()
        .map(|e| {
            format!(
                "{} {}",
                e.title.as_deref().unwrap_or_default(),
                e.description.as_deref().unwrap_or_default()
            )
        })
        .collect::<String>();
    let buttons: Vec<String> = posted
        .components
        .iter()
        .flat_map(|row| match row {
            Component::ActionRow(row) => row.components.clone(),
            other => vec![other.clone()],
        })
        .filter_map(|c| match c {
            Component::Button(b) => b.custom_id,
            _ => None,
        })
        .collect();
    println!("posted: {embed:?} {buttons:?}");
    assert!(
        posted.flags.is_none_or(|f| f.bits() & 64 == 0),
        "card is ephemeral"
    );
    assert!(
        embed.contains("Output looped"),
        "card misses the P11 title: {embed}"
    );
    assert!(
        buttons.contains(&self_repair::custom_id(&packet.id)),
        "card misses the 🛠 button: {buttons:?}"
    );
}
