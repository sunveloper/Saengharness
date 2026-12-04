//! Live smoke S8.4 (docs/smoke-checks.md, docs/terminal.md): the `!terminal` path on a real
//! ConPTY. Part 1 drives `terminal::real_spawner()` directly: `ping -t 127.0.0.1` replies, then
//! Ctrl+C (`\x03`) stops it within 1 s (no new output after that). Part 2 posts a starter message
//! in the Discord test channel, runs `!terminal <tmp>` through `Terminal::handle` (thread + pager
//! card), types `echo <Thai>` and reads the card back: the Thai text shows exactly. Then the
//! session is closed (buttons off) and the thread and starter message are deleted.
//!
//! Unverified: a real client click on the pager (covered by `crates/bot/tests/terminal.rs`).
//! Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_terminal:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot::dispatch::Incoming;
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{Message, MessageRef, Out, Twilight};
use bot::terminal::{self, PtySpec, Settings, Terminal};
use common::config;
use common::process::program::{Program, ProgramInputs};
use common::redact::SharedRedactor;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

const THAI: &str = "สวัสดีครับ ทดสอบ";
const STARTER: &str = "smoke S8.4 terminal";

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

fn texts(components: &[Component], text: &mut String) {
    for component in components {
        match component {
            Component::Container(c) => texts(&c.components, text),
            Component::ActionRow(row) => texts(&row.components, text),
            Component::TextDisplay(t) => {
                text.push_str(&t.content);
                text.push('\n');
            }
            _ => {}
        }
    }
}

fn wait_for(output: &Mutex<String>, timeout: Duration, ok: impl Fn(&str) -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if ok(&output.lock().unwrap()) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// Part 1: real ConPTY, `ping -t`, Ctrl+C stops it within 1 s.
fn ping_stops_on_ctrl_c(cwd: &Path) {
    let exe = Program::TerminalShell
        .resolve(&ProgramInputs::default())
        .expect("terminal shell")
        .exe;
    let spec = PtySpec {
        exe,
        args: Vec::new(),
        cwd: cwd.to_path_buf(),
        rows: 30,
        cols: 120,
        env: vec![("POWERSHELL_UPDATECHECK".to_owned(), "Off".to_owned())],
    };
    let spawned = terminal::real_spawner()(&spec).expect("spawn the shell");
    let output = Arc::new(Mutex::new(String::new()));
    let sink = output.clone();
    let writer = spawned.writer.clone();
    let mut reader = spawned.reader;
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = std::io::Read::read(&mut reader, &mut buf) {
            if n == 0 {
                break;
            }
            let chunk = &buf[..n];
            // The ConPTY asks for the cursor once; answer so the shell starts.
            if chunk.windows(4).any(|w| w == b"\x1b[6n") {
                let _ = writer(b"\x1b[1;1R");
            }
            sink.lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(chunk));
        }
    });
    std::thread::sleep(Duration::from_secs(2));
    (spawned.writer)(b"ping -t 127.0.0.1\r").expect("type ping");
    let replies = |text: &str| text.matches("127.0.0.1").count();
    assert!(
        wait_for(&output, Duration::from_secs(15), |t| replies(t) >= 4),
        "ping -t gave no replies"
    );
    let before = replies(&output.lock().unwrap());
    let pressed = Instant::now();
    (spawned.writer)(b"\x03").expect("send Ctrl+C");
    // Stopped = no new reply line for 1.5 s; it must start within 1 s of the press.
    let mut last = before;
    let mut quiet_since = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let now = replies(&output.lock().unwrap());
        if now != last {
            last = now;
            quiet_since = Instant::now();
        }
        if quiet_since.elapsed() >= Duration::from_millis(1500) {
            break;
        }
        assert!(
            pressed.elapsed() < Duration::from_secs(5),
            "ping still running 5 s after Ctrl+C"
        );
    }
    let stopped_after = quiet_since.saturating_duration_since(pressed);
    println!("ping: {before} replies, Ctrl+C stopped it after {stopped_after:?}");
    assert!(
        stopped_after <= Duration::from_secs(1),
        "ping kept replying {stopped_after:?} after Ctrl+C"
    );
    spawned.control.close();
}

#[test]
#[ignore = "live: real ConPTY + Discord test channel; run with --ignored"]
fn ping_stops_on_ctrl_c_and_thai_shows_exactly_in_discord() {
    let tmp = tempfile::tempdir().unwrap();
    ping_stops_on_ctrl_c(tmp.path());

    let dev = dev_settings();
    let (token, channel) = test_channel(&dev);
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out, Timing::default());
        let client = twilight_http::Client::new(token);
        let owner = Id::new(1);
        let term = Terminal::new(
            queue.clone(),
            Some(owner),
            Settings::default(),
            terminal::real_spawner(),
        );
        // Leftovers of an earlier failed run: the starter and its thread.
        let leftovers = client
            .channel_messages(channel)
            .limit(20)
            .await
            .expect("list messages")
            .models()
            .await
            .expect("decode messages");
        for old in leftovers
            .iter()
            .filter(|m| m.author.bot && m.content == STARTER)
        {
            let _ = queue.out().delete_channel(old.id.cast()).await;
            let _ = queue
                .out()
                .delete(MessageRef {
                    channel,
                    message: old.id,
                })
                .await;
            println!("deleted a leftover {}", old.id);
        }
        let starter = queue
            .out()
            .send(
                channel,
                &Message {
                    content: STARTER.to_owned(),
                    ..Message::default()
                },
            )
            .await
            .expect("post the starter");
        let incoming = |channel, parent, content: &str| Incoming {
            id: starter,
            channel,
            parent,
            author: owner,
            own: false,
            content: content.to_owned(),
            material: false,
            title: None,
        };
        let cwd = tmp.path().display().to_string();
        assert!(
            term.handle(&incoming(channel, None, &format!("!terminal {cwd}")))
                .await
        );
        assert_eq!(term.count(), 1, "the session opened");
        // The thread starts from the starter message, so it has the starter's id.
        let thread: Id<ChannelMarker> = starter.cast();
        assert!(term.has(thread.get()));
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(
            term.handle(&incoming(thread, Some(channel), &format!("echo '{THAI}'")))
                .await
        );
        let mut shown = String::new();
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let messages = client
                .channel_messages(thread)
                .limit(10)
                .await
                .expect("list thread")
                .models()
                .await
                .expect("decode thread");
            shown.clear();
            for message in messages.iter().filter(|m| m.author.bot) {
                texts(&message.components, &mut shown);
            }
            if shown.matches(THAI).count() >= 2 {
                break;
            }
        }
        println!("card shows {} chars", shown.chars().count());
        assert!(
            shown.matches(THAI).count() >= 2,
            "the typed line and its echo show the Thai text exactly; card:\n{shown}"
        );

        assert!(term.close(thread.get(), "smoke done").await);
        let card = client
            .channel_messages(thread)
            .limit(10)
            .await
            .expect("list thread")
            .models()
            .await
            .expect("decode thread");
        let mut closed = String::new();
        for message in card.iter().filter(|m| m.author.bot) {
            texts(&message.components, &mut closed);
        }
        assert!(
            closed.contains("smoke done"),
            "closed card names the reason"
        );
        assert_eq!(term.count(), 0);

        if let Err(error) = queue.out().delete_channel(thread).await {
            println!("thread delete failed: {error}");
        }
        let _ = queue
            .out()
            .delete(MessageRef {
                channel,
                message: starter,
            })
            .await;
    });
}
