//! Live smoke S9.34 (docs/smoke-checks.md, docs/claude-accounts.md): a real claude haiku turn's
//! `rate_limit_event` becomes the account's 5h/weekly usage. The turn's stream-json is parsed
//! (`ClaudeResult::rate_limits`), merged into a real `UsageFetcher` cache (temp db, a fake token:
//! no credential is read, the HTTP stub fails every call) by `record_turn`, and the dashboard
//! posted to the test channel with that cache redraws through `update_if_accounts_changed`; the
//! backend message's `📧` field is read back with the turn's numbers, then both messages deleted.
//!
//! Unverified: which account the CLI ran on (the logged-in default); the 60 s redraw loop
//! (`lifecycle.rs`, unit-tested via `update_if_accounts_changed`). Refuses env
//! `DISCORD_CHANNEL_ID` (the hosting bot's). Needs `claude` on PATH (or env `CLAUDE_COMMAND`).
//! Run: `cargo test --test all smoke_turn_rate_limits:: -- --ignored --nocapture`.

use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bot::claude::account::{AccountHooks, AccountSettings, Accounts, PayloadHook};
use bot::claude::account_ui;
use bot::claude::usage::{HttpReply, UsageFetcher, UsageHttp, epoch_now, oauth_token};
use bot::dashboard::{Dashboard, Panel};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{MessageRef, Out, Twilight};
use common::config;
use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};
use common::redact::SharedRedactor;
use serde_json::json;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

const TIMEOUT: Duration = Duration::from_secs(180);

/// Every fetch fails: the numbers can only come from the turn.
struct NoHttp;

impl UsageHttp for NoHttp {
    fn get(&self, _: &str, _: &[(&str, String)]) -> HttpReply {
        HttpReply {
            status: 503,
            body: None,
            headers: Vec::new(),
        }
    }
}

/// One haiku turn; its stream-json stdout.
fn claude_turn(cwd: &Path) -> String {
    let inputs = ProgramInputs {
        claude_command: std::env::var("CLAUDE_COMMAND").ok(),
        ..ProgramInputs::default()
    };
    let args = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--model",
        "haiku",
        "Reply with the single word: ok",
    ];
    let spec = SpawnSpec {
        program: &Program::Claude,
        inputs: &inputs,
        args: args.into_iter().map(Into::into).collect(),
        cwd: Some(cwd.to_path_buf()),
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let mut child = std_command(&spec)
        .expect("claude CLI not found: put it on PATH or set CLAUDE_COMMAND")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > TIMEOUT {
            let _ = child.kill();
            panic!("claude did not finish in {TIMEOUT:?}");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    reader.join().unwrap()
}

/// Bot token and test channel from `.dev/config.toml`; refuses the hosting bot's channel.
fn test_channel() -> (String, Id<ChannelMarker>) {
    let dev = config::load(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".dev")
            .join("config.toml"),
        |_| None,
    )
    .expect(".dev/config.toml: the owner copies it");
    let token = dev.str(TOKEN_KEY);
    assert!(!token.is_empty(), "{TOKEN_KEY} missing in .dev/config.toml");
    let channel = dev.str(CHANNEL_KEY);
    assert!(
        channel.trim() != std::env::var(CHANNEL_KEY.name).unwrap_or_default().trim(),
        "{CHANNEL_KEY} in .dev is the hosting bot's channel; set the test channel"
    );
    (
        token,
        Id::new(channel.trim().parse().expect("test channel id")),
    )
}

fn fetcher(db: &Path) -> UsageFetcher {
    UsageFetcher::new(
        Arc::new(NoHttp),
        common::store::open(db, &[bot::MIGRATIONS]).unwrap(),
        UsageFetcher::monotonic(),
    )
}

#[test]
#[ignore = "live: real claude CLI + Discord test channel; run with --ignored"]
fn a_turns_rate_limits_become_the_dashboard_usage() {
    let started = Instant::now();
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let stream = claude_turn(tmp.path());
    let windows = bot::claude::stream::parse_claude_result(&stream, "")
        .rate_limits
        .unwrap_or_else(|| panic!("no rate_limit_event windows in {} bytes", stream.len()));
    println!("turn windows: {windows}");

    // One temp account whose fake token keys the cache.
    let dir = tmp.path().join("home").join(".claude");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(".claude.json"),
        json!({"oauthAccount": {"emailAddress": "sunveloper@y.com"}}).to_string(),
    )
    .unwrap();
    std::fs::write(
        dir.join(".credentials.json"),
        json!({"claudeAiOauth": {"accessToken": "smoke-turn-usage"}}).to_string(),
    )
    .unwrap();
    let db = tmp.path().join("bot.db");
    let usage = Arc::new(fetcher(&db));
    let f = usage.clone();
    let cached: PayloadHook =
        Arc::new(move |d: &str| oauth_token(d).and_then(|t| f.last_known(&t).0));
    let hooks = AccountHooks {
        payload: cached.clone(),
        ..AccountHooks::default()
    };
    let conn = common::store::open(&tmp.path().join("acc.db"), &[bot::MIGRATIONS]).unwrap();
    let acc = Arc::new(Accounts::new(
        tmp.path().join("home"),
        AccountSettings::default(),
        conn,
        hooks,
    ));

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let conn = common::store::open(&tmp.path().join("dash.db"), &[bot::MIGRATIONS]).unwrap();
        let dashboard = Dashboard::new(
            queue,
            conn,
            channel,
            Panel {
                host: "smoke-s9-34".to_owned(),
                help: String::new(),
                backend: Box::new(|| "claude".to_owned()),
                set_backend: Box::new(|_| false),
                restart: Box::new(|| {}),
                models: None,
            },
        );
        dashboard.set_accounts(acc.clone(), cached.clone());
        dashboard.update().await;
        let before = account_ui::dashboard_line(&acc, cached.as_ref());
        assert!(
            !dashboard.update_if_accounts_changed().await,
            "no turn yet: no redraw"
        );

        assert!(usage.record_turn("smoke-turn-usage", &windows, epoch_now()));
        let expect = account_ui::dashboard_line(&acc, cached.as_ref());
        assert_ne!(before, expect, "the turn's numbers change the line");
        assert!(dashboard.update_if_accounts_changed().await, "redraw");
        let id = dashboard.backend_message().expect("backend message posted");
        let client = twilight_http::Client::new(token);
        let mut last = String::new();
        for _ in 0..20 {
            let m = client
                .message(channel, id)
                .await
                .expect("fetch dashboard")
                .model()
                .await
                .expect("decode dashboard");
            last = m
                .embeds
                .first()
                .and_then(|e| e.fields.iter().find(|f| f.name.starts_with("📧")))
                .map(|f| f.value.clone())
                .unwrap_or_default();
            if last == expect {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        assert_eq!(last, expect, "dashboard field");
        println!("before: {before}\nread back: {last}");
        // A restart reads the turn's numbers back from disk.
        assert!(fetcher(&db).last_known("smoke-turn-usage").0.is_some());
        // Backend message (holds `📧` since 7feefad) + control panel.
        for message in [id, dashboard.message().expect("panel posted")] {
            out.delete(MessageRef { channel, message })
                .await
                .expect("delete");
        }
    });
    println!("{:.1} s", started.elapsed().as_secs_f64());
}
