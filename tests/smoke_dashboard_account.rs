//! Live smoke S9.18 (docs/smoke-checks.md, docs/claude-accounts.md): the dashboard posted to the
//! test channel with two throwaway Claude accounts (temp dirs, guard on, main over its 5h cap);
//! read back, on the backend message (the second; the panel holds no field), the `📧 Claude Account` field (masked guard-resolved account, cached %, profile
//! count, `· spare` status) and, on the control panel, the 👤 `Claude Accounts` button, then the account panel the 👤 button posts (same builders) and
//! its ✅ row naming the same account; then main set to that spare and the field read back again
//! with `⭐ main` (`spare` while a spare runs new threads); both deleted.
//! Owner 2026-11-16: main's cached payload holds a 7-day cap resetting six days out; the 📧 field
//! reads back with its `⛔ ติด cap 7 วัน · resets HH:MM (YYYY-MM-DD)` line under the resolved
//! account, and main's row on the 👤 panel carries the same note (`CapHit::note`, one resolver).
//!
//! Second test: a 23-account panel (3 pages of `account_ui::PAGE`) posts every page; footer and
//! ▶ read back.
//!
//! Unverified: a real client click on 👤, ◀ ▶ and the panel controls (handlers unit-tested in
//! `crates/bot/tests/dashboard.rs`). Refuses env `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Run: `cargo test --test all smoke_dashboard_account:: -- --ignored --nocapture`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bot::claude::account::{AccountHooks, AccountSettings, Accounts};
use bot::claude::account_ui;
use bot::dashboard::{Dashboard, Panel};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::edit_queue::{EditQueue, Timing};
use bot::out::{DeleteButton, Message, MessageRef, Out, Twilight};
use chrono::DurationRound;
use common::config;
use common::redact::SharedRedactor;
use serde_json::json;
use twilight_model::channel::message::Component;
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

/// `(custom id, label)` of every button.
fn buttons(components: &[Component]) -> Vec<(String, String)> {
    components
        .iter()
        .flat_map(|c| match c {
            Component::ActionRow(row) => row.components.clone(),
            _ => Vec::new(),
        })
        .filter_map(|c| match c {
            Component::Button(button) => {
                Some((button.custom_id?, button.label.unwrap_or_default()))
            }
            _ => None,
        })
        .collect()
}

/// Main `a@x.com` over its 5h cap, spare `sunveloper@y.com`: the resolver picks the spare.
fn accounts(tmp: &Path) -> Accounts {
    let d1 = tmp.join("home").join(".claude");
    let d2 = tmp.join("c2");
    for (d, mail) in [(&d1, "a@x.com"), (&d2, "sunveloper@y.com")] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(
            d.join(".claude.json"),
            json!({"oauthAccount": {"emailAddress": mail}}).to_string(),
        )
        .unwrap();
        // The guard skips a spare with no token (needs login), so each dir carries one.
        std::fs::write(
            d.join(".credentials.json"),
            json!({"claudeAiOauth": {"accessToken": format!("tok-{mail}")}}).to_string(),
        )
        .unwrap();
    }
    let main = d1.to_string_lossy().into_owned();
    let hooks = AccountHooks {
        payload: Arc::new(move |d: &str| {
            Some(if d == main {
                json!({"five_hour": {"utilization": 100.0}, "seven_day": {"utilization": 50.0}})
            } else {
                json!({"five_hour": {"utilization": 3.0}, "seven_day": {"utilization": 20.0}})
            })
        }),
        ..AccountHooks::default()
    };
    let settings = AccountSettings {
        config_dirs: vec![d2.to_string_lossy().into_owned()],
        weekly_max_pct: 90,
        session_max_pct: 100,
        ..AccountSettings::default()
    };
    let conn = common::store::open(&tmp.join("acc.db"), &[bot::MIGRATIONS]).unwrap();
    Accounts::new(tmp.join("home"), settings, conn, hooks)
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

#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn the_dashboard_shows_the_resolved_account_and_its_panel() {
    let started = Instant::now();
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let acc = Arc::new(accounts(tmp.path()));
    let backend = Arc::new(Mutex::new("claude".to_owned()));
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let queue = EditQueue::new(out.clone(), Timing::default());
        let conn = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
        let dashboard = Dashboard::new(
            queue,
            conn,
            channel,
            Panel {
                host: "smoke-s9-18".to_owned(),
                help: String::new(),
                backend: Box::new(move || backend.lock().unwrap().clone()),
                set_backend: Box::new(|_| false),
                restart: Box::new(|| {}),
                models: None,
            },
        );
        // What boot wires: the usage cache (the spare's weekly 20%, no 5h data; main at its
        // 7-day cap, resetting six days out) and the idle restart ledger's last restart. The 5h
        // reset is stamped like the real API, 0.28 s before the next whole hour (`…:59:59.72`),
        // and must show as that whole hour.
        let hour = chrono::Utc::now()
            .duration_trunc(chrono::TimeDelta::hours(1))
            .unwrap()
            + chrono::TimeDelta::hours(2);
        let stamp = (hour - chrono::TimeDelta::milliseconds(280)).to_rfc3339();
        let reset = hour
            .with_timezone(&chrono::Local)
            .format("%H:%M")
            .to_string();
        let week = chrono::Utc::now() + chrono::TimeDelta::days(6) + chrono::TimeDelta::minutes(30);
        let week_stamp = week.to_rfc3339();
        let cap_note = format!(
            "`a@x.com - .claude` ⛔ ติด cap 7 วัน · resets {}",
            week.with_timezone(&chrono::Local)
                .format("%H:%M (%Y-%m-%d)")
        );
        dashboard.set_accounts(
            acc.clone(),
            Arc::new(move |d: &str| {
                Some(if d.ends_with("c2") {
                    json!({"five_hour": {"resets_at": stamp}, "seven_day": {"utilization": 20.0}})
                } else {
                    json!({
                        "five_hour": {"utilization": 100.0},
                        "seven_day": {"utilization": 100.0, "resets_at": week_stamp},
                    })
                })
            }),
        );
        dashboard.set_last_restart(Box::new(|| Some(1_792_826_459)));
        dashboard.update().await;
        let main = dashboard.message().expect("panel posted");
        let id = dashboard.backend_message().expect("backend message posted");
        let client = twilight_http::Client::new(token);
        let expect = format!("`sun...per@y.com - c2` · spare · ?%/20% · {reset}/?");
        let mut last = String::new();
        let mut restart = String::new();
        for _ in 0..20 {
            let m = client
                .message(channel, id)
                .await
                .expect("fetch dashboard")
                .model()
                .await
                .expect("decode dashboard");
            let p = client
                .message(channel, main)
                .await
                .expect("fetch panel")
                .model()
                .await
                .expect("decode panel");
            let field = |m: &twilight_model::channel::Message, name: &str| {
                m.embeds
                    .first()
                    .and_then(|e| e.fields.iter().find(|f| f.name == name))
                    .map(|f| f.value.clone())
                    .unwrap_or_default()
            };
            last = field(&m, "📧 Claude Account (2)");
            restart = field(&p, "🔁 Idle restart ล่าสุด");
            if last.starts_with(&expect) {
                assert!(
                    field(&p, "📧 Claude Account (2)").is_empty()
                        && !buttons(&m.components)
                            .iter()
                            .any(|(b, _)| b == "saengharness:main_dashboard:account"),
                    "panel holds no 📧 field, backend message no 👤 button"
                );
                // Owner 2026-10-27: 👤 on the control panel (backend message rows are selects).
                assert!(
                    buttons(&p.components).contains(&(
                        "saengharness:main_dashboard:account".to_owned(),
                        "Claude Accounts".to_owned()
                    )),
                    "👤 Claude Accounts button"
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        assert!(last.starts_with(&expect), "dashboard field: {last}");
        assert!(!last.contains("⭐ main"), "a spare is not main: {last}");
        // Owner 2026-11-16: the capped main is named under the resolved account with the window
        // and the reset's clock + date; the spare (under its caps) gets no ⛔ line.
        assert!(
            last.contains(&format!("\n{cap_note}\n")),
            "📧 field names the 7-day cap with its reset date: {last}"
        );
        assert_eq!(last.matches('⛔').count(), 1, "{last}");
        println!("dashboard read back: {cap_note}");
        assert_eq!(
            restart,
            "<t:1792826459:f> (<t:1792826459:R>)
*ทำ 1 ครั้งต่อช่วง idle; ครั้งต่อไปต้องมีงานใหม่ก่อน"
        );
        println!("dashboard read back: {expect}; idle restart {restart}");
        // The 👤 button's post (`Dashboard::account_panel`), sent the same way.
        let panel = out
            .send(
                channel,
                &Message {
                    embeds: vec![account_ui::panel_embed(&acc, 0)],
                    components: account_ui::panel_components(&acc, 0),
                    delete_button: DeleteButton::Always,
                    ..Message::default()
                },
            )
            .await
            .expect("post panel");
        let m = client
            .message(channel, panel)
            .await
            .expect("fetch panel")
            .model()
            .await
            .expect("decode panel");
        let ticked = m.embeds[0]
            .fields
            .iter()
            .find(|f| f.value.contains("✅ ใช้กับ thread ใหม่"))
            .expect("✅ row");
        assert_eq!(ticked.name, "2. sunveloper@y.com - c2");
        println!("panel read back: ✅ {}", ticked.name);
        // The panel reads the accounts' own payload hook (main 5h 100%, no reset stamp): its
        // row says `⛔ ติด cap 5 ชม.` with no clock; the spare's row has no ⛔.
        let main_row = &m.embeds[0].fields[0];
        assert_eq!(main_row.name, "1. a@x.com - .claude");
        assert!(
            main_row.value.contains("\n⛔ ติด cap 5 ชม.\nmodel:"),
            "panel row 1: {}",
            main_row.value
        );
        assert!(
            !ticked.value.contains('⛔'),
            "panel row 2: {}",
            ticked.value
        );
        println!("panel read back: row 1 ⛔ ติด cap 5 ชม.");
        // The spare made main: the same field now marks it `⭐ main`.
        acc.set_main_dir(&tmp.path().join("c2").to_string_lossy())
            .expect("main = c2");
        dashboard.update().await;
        let expect = format!("`sun...per@y.com - c2` · ⭐ main · ?%/20% · {reset}/?");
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
                .and_then(|e| e.fields.iter().find(|f| f.name == "📧 Claude Account (2)"))
                .map(|f| f.value.clone())
                .unwrap_or_default();
            if last.starts_with(&expect) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        assert!(
            last.starts_with(&expect),
            "dashboard field after main set: {last}"
        );
        println!("dashboard read back: {expect}");
        for message in [id, main, panel] {
            out.delete(MessageRef { channel, message })
                .await
                .expect("delete");
        }
    });
    println!("{:.1} s", started.elapsed().as_secs_f64());
}

/// S9.37: guard off (`[claude] main_guard = false`, the default): the 👤 panel posted to the test
/// channel reads back with no `📏` rule field and no confirm hint, and a switch to the spare
/// applies at once.
#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn a_guard_off_panel_shows_no_rule() {
    let started = Instant::now();
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let mut acc = accounts(tmp.path());
    acc.settings.weekly_max_pct = 0;
    let spare = tmp.path().join("c2").to_string_lossy().into_owned();
    assert_eq!(acc.request_switch(&spare).unwrap(), (true, None));
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let panel = out
            .send(
                channel,
                &Message {
                    embeds: vec![account_ui::panel_embed(&acc, 0)],
                    components: account_ui::panel_components(&acc, 0),
                    delete_button: DeleteButton::Always,
                    ..Message::default()
                },
            )
            .await
            .expect("post panel");
        let m = twilight_http::Client::new(token)
            .message(channel, panel)
            .await
            .expect("fetch panel")
            .model()
            .await
            .expect("decode panel");
        let names: Vec<&str> = m.embeds[0].fields.iter().map(|f| f.name.as_str()).collect();
        println!("panel read back: {names:?}");
        assert!(!names.iter().any(|n| n.starts_with('📏')), "{names:?}");
        assert!(
            !m.embeds[0]
                .fields
                .iter()
                .any(|f| f.value.contains("เตือนก่อน"))
        );
        let ticked = m.embeds[0]
            .fields
            .iter()
            .find(|f| f.value.contains("✅ ใช้กับ thread ใหม่"))
            .expect("✅ row");
        assert_eq!(ticked.name, "2. sunveloper@y.com - c2");
        out.delete(MessageRef {
            channel,
            message: panel,
        })
        .await
        .expect("delete");
    });
    println!("{:.1} s", started.elapsed().as_secs_f64());
}

/// 23 accounts with long Thai status rows overflowed one embed's 6000 bytes, so Discord refused
/// the 👤 panel (live log 2026-10-25 `embed at index 0 is invalid`). Every page now posts.
#[test]
#[ignore = "live: Discord test channel; run with --ignored"]
fn a_many_account_panel_posts_every_page() {
    let started = Instant::now();
    let (token, channel) = test_channel();
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let mut dirs = vec![home.join(".claude")];
    dirs.extend((2..=23).map(|n| tmp.path().join(format!("claude-account-folder-{n:02}"))));
    for (n, d) in dirs.iter().enumerate() {
        std::fs::create_dir_all(d).unwrap();
        let mail = format!("owner.account.number.{n:02}@example-workspace.com");
        std::fs::write(
            d.join(".claude.json"),
            json!({"oauthAccount": {"emailAddress": mail}}).to_string(),
        )
        .unwrap();
        std::fs::write(
            d.join(".credentials.json"),
            json!({"claudeAiOauth": {"accessToken": format!("tok-{n}"), "expiresAt": 1}})
                .to_string(),
        )
        .unwrap();
    }
    let hooks = AccountHooks {
        payload: Arc::new(|_: &str| {
            Some(json!({"five_hour": {"utilization": 55.0}, "seven_day": {"utilization": 66.0}}))
        }),
        ..AccountHooks::default()
    };
    let settings = AccountSettings {
        config_dirs: dirs[1..]
            .iter()
            .map(|d| d.to_string_lossy().into_owned())
            .collect(),
        ..AccountSettings::default()
    };
    let conn = common::store::open(&tmp.path().join("acc.db"), &[bot::MIGRATIONS]).unwrap();
    let acc = Accounts::new(home, settings, conn, hooks);
    let pages = account_ui::pages(&acc);
    assert_eq!(pages, 3, "23 accounts at {} per page", account_ui::PAGE);
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let mut posted = Vec::new();
        for page in 0..pages {
            let message = out
                .send(
                    channel,
                    &Message {
                        embeds: vec![account_ui::panel_embed(&acc, page)],
                        components: account_ui::panel_components(&acc, page),
                        delete_button: DeleteButton::Always,
                        ..Message::default()
                    },
                )
                .await
                .unwrap_or_else(|e| panic!("post page {page}: {e}"));
            posted.push(message);
            let m = client
                .message(channel, message)
                .await
                .expect("fetch panel")
                .model()
                .await
                .expect("decode panel");
            let embed = &m.embeds[0];
            let first = &embed.fields[0].name;
            assert!(
                first.starts_with(&format!("{}. ", page * account_ui::PAGE + 1)),
                "page {page} first row: {first}"
            );
            let footer = embed
                .footer
                .as_ref()
                .map(|f| f.text.clone())
                .unwrap_or_default();
            assert_eq!(
                footer,
                format!("หน้า {}/{pages} — ทั้งหมด 23 account", page + 1)
            );
            let nav = buttons(&m.components);
            assert!(
                nav.contains(&(
                    format!("saengharness:claude_account:page:{}", page + 1),
                    "ถัดไป".to_owned()
                )),
                "▶ on page {page}: {nav:?}"
            );
            println!(
                "page {} read back: first {first}; footer {footer}",
                page + 1
            );
        }
        for message in posted {
            out.delete(MessageRef { channel, message })
                .await
                .expect("delete");
        }
    });
    println!("{:.1} s", started.elapsed().as_secs_f64());
}
