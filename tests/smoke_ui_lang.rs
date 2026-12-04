//! Live smoke S9.35 (docs/smoke-checks.md, docs/i18n.md): the dashboard posted to the test
//! channel in Thai; read back the 🌐 button label `English` and the shortcut line naming it;
//! `i18n::toggle` (what the 🌐 click runs) then `update()`: read back `ภาษาไทย` and the English
//! `⚡ Shortcuts` field; the pick stored in `ui_lang` wins over config `th` on reload; deleted.
//!
//! Unverified: a real client click on 🌐 (handler unit-tested in `crates/bot/tests/dashboard.rs`
//! `lang_click_switches_later_renders_and_persists`). Refuses env `DISCORD_CHANNEL_ID` (the
//! hosting bot's). Run: `cargo test --test all smoke_ui_lang:: -- --ignored --nocapture`.

use std::path::Path;
use std::time::Instant;

use bot::dashboard::{Dashboard, Panel};
use bot::i18n::{self, Lang};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use std::sync::Arc;
use twilight_model::channel::message::{Component, Message};
use twilight_model::id::Id;

/// The 🌐 button's label, and the shortcut field value.
fn lang_parts(m: &Message) -> (String, String) {
    let label = m
        .components
        .iter()
        .flat_map(|c| match c {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .find_map(|c| match c {
            Component::Button(b)
                if b.custom_id
                    .as_deref()
                    .is_some_and(|id| id.ends_with(":lang")) =>
            {
                b.label
            }
            _ => None,
        })
        .unwrap_or_default();
    let field = m
        .embeds
        .first()
        .and_then(|e| e.fields.iter().find(|f| f.value.contains("🌐")))
        .map(|f| format!("{}: {}", f.name, f.value))
        .unwrap_or_default();
    (label, field)
}

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn the_dashboard_follows_the_language_toggle() {
    let started = Instant::now();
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
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("bot.db");
    // Thread-local pin; a current-thread runtime keeps every render on this thread.
    let _th = i18n::scoped(Lang::Th);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let open = || common::store::open(&db, &[bot::MIGRATIONS]).unwrap();
        let dashboard = Dashboard::new(
            queue,
            open(),
            channel,
            Panel {
                host: "smoke-s9-35".to_owned(),
                help: String::new(),
                backend: Box::new(|| "claude".to_owned()),
                set_backend: Box::new(|_| false),
                restart: Box::new(|| {}),
                models: None,
            },
        );
        let client = twilight_http::Client::new(token);
        let read = |label: &'static str, field_has: &'static str| {
            let client = &client;
            let dashboard = &dashboard;
            async move {
                dashboard.update().await;
                let id = dashboard.message().expect("dashboard posted");
                let mut last = (String::new(), String::new());
                // The edit queue flushes asynchronously; poll the read-back briefly.
                for _ in 0..20 {
                    let m = client
                        .message(channel, id)
                        .await
                        .expect("fetch dashboard")
                        .model()
                        .await
                        .expect("decode dashboard");
                    last = lang_parts(&m);
                    if last.0 == label && last.1.contains(field_has) {
                        println!(
                            "dashboard read back: 🌐 {label} / {}",
                            last.1.replace('\n', " | ")
                        );
                        return id;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
                panic!("dashboard never showed 🌐 {label} + {field_has}: {last:?}");
            }
        };
        read("English", "🌐 English:** สลับภาษา").await;
        assert_eq!(i18n::toggle(&mut open()).expect("toggle"), Lang::En);
        let id = read("ภาษาไทย", "⚡ Shortcuts").await;
        assert_eq!(i18n::load(&open(), "th").expect("reload"), Lang::En);
        out.delete(MessageRef {
            channel,
            message: id,
        })
        .await
        .expect("delete dashboard");
    });
    println!("{:.1} s", started.elapsed().as_secs_f64());
}

/// Batch 1 (docs/i18n.md Phases): converted texts posted to the test channel pinned En and read
/// back: the `!kill` reply, the terminal card header and footer, the state-sync divergence notice
/// carry English and no Thai (U+0E00..U+0E7F); then deleted.
///
/// Unverified: a real client click (the texts are posted as plain messages by the sender).
#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn batch1_texts_render_in_english() {
    use bot::kill_job::{KillReport, kill_reply_text};
    use bot::out::Message as OutMessage;

    let started = Instant::now();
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
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    // Thread-local pin; a current-thread runtime keeps every render on this thread.
    let _en = i18n::scoped(Lang::En);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let lines = ["PS C:\\> echo hi".to_owned()];
        let card = bot::terminal::card_parts(
            "pwsh.exe",
            "C:\\x",
            &lines,
            None,
            Some("closed by the user"),
            10,
        );
        let report = KillReport {
            killed: vec!["`job1` (pid 7)".into()],
            any_running: true,
            any_pid_missing: true,
        };
        let texts = [
            ("kill reply", kill_reply_text(&report), "🔴 Kill sent:"),
            (
                "terminal header",
                card.header,
                "🔴 Closed — closed by the user",
            ),
            ("terminal footer", card.footer, "-# Type in this thread"),
            (
                "state sync",
                bot::state_sync::diverged_text("C:/r", "main", "0123456789abcdef"),
                "⚠️ state sync stopped",
            ),
        ];
        for (what, text, want) in texts {
            let id = out
                .send(
                    channel,
                    &OutMessage {
                        content: text,
                        ..OutMessage::default()
                    },
                )
                .await
                .expect("send");
            let m = client
                .message(channel, id)
                .await
                .expect("fetch")
                .model()
                .await
                .expect("decode");
            assert!(m.content.contains(want), "{what}: {}", m.content);
            assert!(
                !m.content
                    .chars()
                    .any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c)),
                "{what} has Thai: {}",
                m.content
            );
            println!(
                "batch1 read back [{what}]: {}",
                m.content.replace('\n', " | ")
            );
            out.delete(MessageRef {
                channel,
                message: id,
            })
            .await
            .expect("delete");
        }
    });
    println!("{:.1} s", started.elapsed().as_secs_f64());
}

/// TextDisplay text and button labels of a Components V2 message, depth first.
fn v2_text(components: &[Component], out: &mut String) {
    for component in components {
        match component {
            Component::Container(c) => v2_text(&c.components, out),
            Component::ActionRow(row) => v2_text(&row.components, out),
            Component::TextDisplay(t) => {
                out.push_str(&t.content);
                out.push('\n');
            }
            Component::Button(b) => {
                out.push_str(&b.label.clone().unwrap_or_default());
                out.push('\n');
            }
            _ => {}
        }
    }
}

/// Batch 2 (docs/i18n.md Phases): pinned En, the dashboard 🖥️ My Computer card (`open_card("")`,
/// the drive list) and the `!ls <missing path>` reply are posted to the test channel; read back
/// English, no Thai char; deleted. Unverified: a real client click on 🖥️.
#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn batch2_texts_render_in_english() {
    let started = Instant::now();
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
    let channel: Id<twilight_model::id::marker::ChannelMarker> =
        Id::new(channel.trim().parse().expect("test channel id"));
    let tmp = tempfile::tempdir().unwrap();
    let _en = i18n::scoped(Lang::En);
    let has_thai = |s: &str| s.chars().any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let cards = Arc::new(bot::cards::Cards::new(
            common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
        ));
        let (tx, _queued) = tokio::sync::mpsc::unbounded_channel();
        let explorer = bot::explorer::Explorer::new(
            queue,
            cards,
            Some(Id::new(1)),
            None,
            tx,
            Box::new(|_, title| title.to_owned()),
        );
        let client = twilight_http::Client::new(token);
        let before = client
            .channel_messages(channel)
            .limit(1)
            .await
            .expect("list")
            .models()
            .await
            .expect("decode")
            .first()
            .map(|m| m.id);
        let missing = tmp.path().join("no-such-folder").display().to_string();
        explorer.open_card(channel, "").await;
        explorer.open_card(channel, &missing).await;
        let mut posted = Vec::new();
        for _ in 0..20 {
            posted = client
                .channel_messages(channel)
                .limit(10)
                .await
                .expect("list")
                .models()
                .await
                .expect("decode");
            posted.retain(|m| m.author.bot && before.is_none_or(|b| m.id > b));
            if posted.len() >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        assert_eq!(posted.len(), 2, "card + reply posted: {posted:?}");
        let mut seen = String::new();
        for message in &posted {
            v2_text(&message.components, &mut seen);
            seen.push_str(&message.content);
            seen.push('\n');
        }
        for expected in [
            "**Folder:** `Pick a drive`",
            "Open thread here",
            "Show files",
            "❌ Path not found:",
        ] {
            assert!(seen.contains(expected), "{expected} missing in {seen}");
        }
        assert!(!has_thai(&seen), "Thai left in the read-back: {seen}");
        println!("read back (En): {}", seen.replace('\n', " | "));
        for message in &posted {
            out.delete(MessageRef {
                channel,
                message: message.id,
            })
            .await
            .expect("delete");
        }
    });
    println!("{:.1} s", started.elapsed().as_secs_f64());
}

/// Batch 3 (docs/i18n.md Phases): pinned En, the retired `!usage` reply and the `!memory`
/// pending-approval embed (title, empty body, footer) are posted to the test channel; read back
/// English, no Thai char; deleted. Unverified: a real client click on the memory buttons.
#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn batch3_texts_render_in_english() {
    let started = Instant::now();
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
    let channel: Id<twilight_model::id::marker::ChannelMarker> =
        Id::new(channel.trim().parse().expect("test channel id"));
    let _en = i18n::scoped(Lang::En);
    let has_thai = |s: &str| s.chars().any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let before = client
            .channel_messages(channel)
            .limit(1)
            .await
            .expect("list")
            .models()
            .await
            .expect("decode")
            .first()
            .map(|m| m.id);
        out.send(
            channel,
            &bot::out::Message {
                content: bot::retired::usage().to_owned(),
                ..bot::out::Message::default()
            },
        )
        .await
        .expect("post retired reply");
        out.send(
            channel,
            &bot::out::Message {
                embeds: vec![bot::memory_ui::pending_embed(&[])],
                ..bot::out::Message::default()
            },
        )
        .await
        .expect("post pending card");
        let mut posted = Vec::new();
        for _ in 0..20 {
            posted = client
                .channel_messages(channel)
                .limit(10)
                .await
                .expect("list")
                .models()
                .await
                .expect("decode");
            posted.retain(|m| m.author.bot && before.is_none_or(|b| m.id > b));
            if posted.len() >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        assert_eq!(posted.len(), 2, "reply + card posted: {posted:?}");
        let mut seen = String::new();
        for message in &posted {
            seen.push_str(&message.content);
            seen.push('\n');
            for embed in &message.embeds {
                seen.push_str(embed.title.as_deref().unwrap_or(""));
                seen.push('\n');
                seen.push_str(embed.description.as_deref().unwrap_or(""));
                seen.push('\n');
                seen.push_str(embed.footer.as_ref().map_or("", |f| f.text.as_str()));
                seen.push('\n');
            }
        }
        for expected in [
            "`!usage` was removed",
            "Memory awaiting approval (0)",
            "No memory awaiting approval",
            "✅ Write it · ❌ Discard",
        ] {
            assert!(seen.contains(expected), "{expected} missing in {seen}");
        }
        assert!(!has_thai(&seen), "Thai left in the read-back: {seen}");
        println!("read back (En): {}", seen.replace('\n', " | "));
        for message in &posted {
            out.delete(MessageRef {
                channel,
                message: message.id,
            })
            .await
            .expect("delete");
        }
    });
    println!("{:.1} s", started.elapsed().as_secs_f64());
}
/// Batch 4 (docs/i18n.md Phases): pinned En, the session-limit offer card, the `!key` card, the
/// goal card, the rule-check report and the peak ask are posted to the test channel and read back
/// English with no Thai char; then deleted. Unverified: a real client click on the card buttons.
#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn batch4_texts_render_in_english() {
    use bot::goal::{Goal, Item, Status as GoalStatus};
    use bot::out::Message as OutMessage;

    let started = Instant::now();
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
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let _en = i18n::scoped(Lang::En);
    let has_thai = |s: &str| s.chars().any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let provider = common::config::profiles::Provider {
            name: "smoke".into(),
            display: None,
            base_url: "https://example.invalid".into(),
            api_key: String::new(),
            peak: None,
            efforts: Vec::new(),
            last_profile: None,
        };
        let goal = Goal {
            repo_key: "smoke".into(),
            objective: "ship the smoke".into(),
            acceptance: vec![Item {
                id: "a1".into(),
                text: "it renders".into(),
                met: false,
                met_at: None,
                progress: None,
            }],
            boundary: "nothing else".into(),
            status: GoalStatus::Proposed,
            source_channel: None,
            card: None,
            loop_on: false,
            continuations: 0,
            loop_cap: 3,
            loop_errors: 0,
            loop_until: 0,
            loop_started: 0,
            loop_stall: 0,
            loop_channel: None,
            updated_at: 0,
        };
        let findings = bot::rule_check::check_turn(&bot::rule_check::Turn {
            reply: "This final reply is written in plain English only, long enough to pass the letter floor of rule one.",
            owner_prompt: "fix",
            allow_suite: false,
            repo: None,
            baseline: None,
            trace: None,
            trailer: "",
        });
        let embed_msg = |embed| OutMessage {
            embeds: vec![embed],
            ..OutMessage::default()
        };
        let posts: Vec<(&str, OutMessage, &str)> = vec![
            (
                "session-limit offer",
                embed_msg(bot::claude::session_limit::offer_embed(
                    "Claude",
                    4_000_000_000.0,
                    true,
                    0.0,
                )),
                "hit its session limit",
            ),
            ("key card", bot::key_entry::card(&provider), "Enter the key either way"),
            (
                "goal card",
                embed_msg(bot::goal_ui::card_embed(Some(&goal))),
                "awaiting confirmation",
            ),
            (
                "rule-check report",
                OutMessage {
                    content: bot::rule_check::format_report(&findings),
                    ..OutMessage::default()
                },
                "The final reply is not in Thai",
            ),
            (
                "peak ask",
                OutMessage {
                    content: bot::peak::ask_text(
                        &provider,
                        chrono::Utc::now(),
                        std::time::Duration::from_secs(60),
                    ),
                    ..OutMessage::default()
                },
                "peak time",
            ),
        ];
        for (what, message, want) in posts {
            let id = out.send(channel, &message).await.expect("send");
            let m = client
                .message(channel, id)
                .await
                .expect("fetch")
                .model()
                .await
                .expect("decode");
            let mut seen = m.content.clone();
            for e in &m.embeds {
                seen.push_str(e.title.as_deref().unwrap_or_default());
                seen.push_str(e.description.as_deref().unwrap_or_default());
                for f in &e.fields {
                    seen.push_str(&format!(" {} {}", f.name, f.value));
                }
            }
            v2_text(&m.components, &mut seen);
            // Delete first: a failed assert must not leave the card in the test channel.
            out.delete(MessageRef {
                channel,
                message: id,
            })
            .await
            .expect("delete");
            assert!(seen.contains(want), "{what}: {want} missing in {seen}");
            assert!(!has_thai(&seen), "{what} has Thai: {seen}");
            println!("batch4 read back [{what}]: {}", seen.replace('\n', " | "));
        }
    });
    println!("{:.1} s", started.elapsed().as_secs_f64());
}

/// Batch 5 (docs/i18n.md Phases): pinned En, the prompt-eval start card (embed), the balance
/// and `!clear` replies and the job answer header are posted to the test channel; read back
/// English, no Thai char; deleted. Unverified: a real client click on the `!eval` buttons.
#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn batch5_texts_render_in_english() {
    use bot::out::Message as OutMessage;

    let started = Instant::now();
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
    let channel = Id::new(channel.trim().parse().expect("test channel id"));
    let _en = i18n::scoped(Lang::En);
    let has_thai = |s: &str| s.chars().any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let start =
            bot::prompt_eval::embeds::start_embed(bot::prompt_eval::MODE_SUITE, Path::new("suite"));
        let summary = bot::prompt_eval::embeds::summary_embed(&[]);
        let posts = [
            (
                "eval start card",
                OutMessage {
                    embeds: vec![start],
                    ..OutMessage::default()
                },
                "Prompt eval — starting",
            ),
            (
                "eval summary card",
                OutMessage {
                    embeds: vec![summary],
                    ..OutMessage::default()
                },
                "No prompt got a score",
            ),
            (
                "balance",
                OutMessage {
                    content: bot::balance::no_key_text().to_owned(),
                    ..OutMessage::default()
                },
                "DeepSeek API key not found",
            ),
            (
                "clear",
                OutMessage {
                    content: bot::clear::confirmation_text("repo", 2),
                    ..OutMessage::default()
                },
                "🧹 Reset the memory of `repo`",
            ),
            (
                "job summary card",
                OutMessage {
                    embeds: vec![bot::jobs::summary::summary_embed(
                        &bot::jobs::summary::Summary {
                            job_id: "j1".into(),
                            secs: 65,
                            backend: "claude".into(),
                            ..Default::default()
                        },
                    )],
                    ..OutMessage::default()
                },
                "✅ Job j1",
            ),
        ];
        for (what, message, want) in posts {
            let id = out.send(channel, &message).await.expect("send");
            let m = client
                .message(channel, id)
                .await
                .expect("fetch")
                .model()
                .await
                .expect("decode");
            let mut seen = m.content.clone();
            for e in &m.embeds {
                seen.push_str(&format!(
                    "\n{}\n{}",
                    e.title.clone().unwrap_or_default(),
                    e.description.clone().unwrap_or_default()
                ));
            }
            assert!(seen.contains(want), "{what}: {seen}");
            assert!(!has_thai(&seen), "{what} has Thai: {seen}");
            println!("batch5 read back [{what}]: {}", seen.replace('\n', " | "));
            out.delete(MessageRef {
                channel,
                message: id,
            })
            .await
            .expect("delete");
        }
    });
    println!("{:.1} s", started.elapsed().as_secs_f64());
}

/// Batch 6 (docs/i18n.md Phases): pinned En, the `!help` text (first chunk), the profile panel's
/// remove-confirm card and the auto follow-up "chain done" line are posted to the test channel;
/// read back English, no Thai char; deleted. Unverified: a real client click on the card buttons.
#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn batch6_texts_render_in_english() {
    let started = Instant::now();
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
    let channel: Id<twilight_model::id::marker::ChannelMarker> =
        Id::new(channel.trim().parse().expect("test channel id"));
    let _en = i18n::scoped(Lang::En);
    let has_thai = |s: &str| s.chars().any(|c| ('\u{0E00}'..='\u{0E7F}').contains(&c));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let before = client
            .channel_messages(channel)
            .limit(1)
            .await
            .expect("list")
            .models()
            .await
            .expect("decode")
            .first()
            .map(|m| m.id);
        let help = bot::out::chunk_text(
            &bot::dispatch::help_text(true),
            bot::out::DISCORD_CHUNK_SIZE,
        )
        .remove(0);
        let panel = bot::profile_panel::card(
            &common::config::profiles::Catalog::default(),
            None,
            Some(&bot::profile_panel::Target::Profile("smoke".into())),
        );
        let chain = bot::out::Message {
            content: bot::jobs::followup::chain_done().to_owned(),
            ..bot::out::Message::default()
        };
        let help = bot::out::Message {
            content: help,
            ..bot::out::Message::default()
        };
        for message in [&help, &panel, &chain] {
            out.send(channel, message).await.expect("send");
        }
        let mut posted = Vec::new();
        for _ in 0..20 {
            posted = client
                .channel_messages(channel)
                .limit(10)
                .await
                .expect("list")
                .models()
                .await
                .expect("decode");
            posted.retain(|m| m.author.bot && before.is_none_or(|b| m.id > b));
            if posted.len() >= 3 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
        assert_eq!(posted.len(), 3, "help + panel + chain posted: {posted:?}");
        let mut seen = String::new();
        for message in &posted {
            seen.push_str(&message.content);
            seen.push('\n');
            v2_text(&message.components, &mut seen);
        }
        for expected in [
            "**How to use:**",
            "Type a message in this channel",
            "`!anvil` (Recommend)",
            "Remove profile `smoke`?",
            "Cancel",
            "Auto check stopped",
        ] {
            assert!(seen.contains(expected), "{expected} missing in {seen}");
        }
        assert!(!has_thai(&seen), "Thai left in the read-back: {seen}");
        println!(
            "read back (En): {}",
            seen.chars()
                .take(400)
                .collect::<String>()
                .replace('\n', " | ")
        );
        for message in &posted {
            out.delete(MessageRef {
                channel,
                message: message.id,
            })
            .await
            .expect("delete");
        }
    });
    println!("{:.1} s", started.elapsed().as_secs_f64());
}
