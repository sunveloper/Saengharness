//! Live smoke S11.160 (docs/smoke-checks.md, [claude-accounts](../docs/claude-accounts.md#usage-usagers)):
//! a Claude plan's per-model weekly cap on both cards (owner 2026-11-12). One real `oauth/usage`
//! fetch through the bot's own `UsageFetcher` + `ReqwestUsageHttp` for every account dir that holds
//! credentials (an expired token = 401 = that account skipped); `limits()` must read the shared
//! windows, and when the payload carries an active `weekly_scoped` row (`limits[]`,
//! `scope.model.display_name`) the summary card and the ⏳ progress card both draw
//! `📊 <name> <bar> N%` right after `📅 7d`; a payload without the row draws no `📊` line. The
//! summary card is posted to the Discord test channel, read back and deleted. Then the usage
//! dashboard card (`dashboard::render_embed` of the same payload) is posted, read back and deleted:
//! its `📊 <name> Weekly Limit` field sits right after `Weekly Limit` and says `Used N%` with the
//! N the summary card drew (one `Limits.scoped` resolver); no row = no such field.
//!
//! The scoped row's presence depends on the plan (recorded shape:
//! `tests/fixtures/claude_oauth_usage_weekly_scoped.json`); the smoke prints which case each
//! account hit and passes on either, but fails when no account answered at all. Unverified: a
//! live bot job's card (the same `limits` -> `meter_lines` path, unit-tested in `job_summary`).
//! Needs `.dev/config.toml` with `DISCORD_BOT_TOKEN` and the test channel; refuses env
//! `DISCORD_CHANNEL_ID` (the hosting bot's).
//! Owner 2026-11-19: each `⏳ 5h` / `📅 7d` line also carries `· ↻ <left>` exactly when the
//! payload's `resets_at` for it is still ahead.
//! Run: `cargo test --test all smoke_scoped_limit:: -- --ignored --nocapture`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use bot::claude::usage::dashboard::{Snapshot, render_embed};
use bot::claude::usage::{ReqwestUsageHttp, UsageFetcher, limits, oauth_token};
use bot::jobs::summary::{Summary, summary_embed};
use bot::lifecycle::{CHANNEL_KEY, TOKEN_KEY};
use bot::out::{Message, MessageRef, Out, Twilight};
use common::config;
use common::redact::SharedRedactor;
use twilight_model::id::Id;

/// Every `~/.claude*` dir with a credentials file.
fn account_dirs() -> Vec<PathBuf> {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .expect("HOME/USERPROFILE");
    let home = PathBuf::from(home);
    std::iter::once(home.join(".claude"))
        .chain((1..10).map(|n| home.join(format!(".claude-{n}"))))
        .filter(|dir| dir.join(".credentials.json").is_file())
        .collect()
}

#[test]
#[ignore = "live: a real oauth/usage fetch per account + the Discord test channel"]
fn a_scoped_weekly_cap_from_the_real_usage_api_draws_its_bar_on_both_cards() {
    let started = Instant::now();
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
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);

    let tmp = tempfile::tempdir().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let fetcher = UsageFetcher::new(
        Arc::new(ReqwestUsageHttp::new(rt.handle().clone())),
        common::store::open(&tmp.path().join("u.db"), &[bot::MIGRATIONS]).unwrap(),
        UsageFetcher::monotonic(),
    );

    let mut answered = 0;
    let mut scoped_seen = None;
    let mut first_payload = None;
    for dir in account_dirs() {
        let leaf = dir.file_name().unwrap().to_string_lossy().into_owned();
        let Some(oauth) = oauth_token(&dir.to_string_lossy()) else {
            println!("{leaf}: no OAuth token (logged out), skipped");
            continue;
        };
        let data = match fetcher.fetch(&oauth) {
            Ok(data) => data,
            Err(err) => {
                println!("{leaf}: usage fetch failed ({err}), skipped");
                continue;
            }
        };
        answered += 1;
        let limits = limits(&data).expect("a usage payload has a weekly or 5h window");
        first_payload.get_or_insert_with(|| (leaf.clone(), data.clone()));
        println!(
            "{leaf}: 5h={:?} 7d={:?} scoped={:?}",
            limits.five_hour, limits.seven_day, limits.scoped
        );
        let summary = Summary {
            job_id: format!("smoke-{leaf}"),
            backend: "anvil".into(),
            model: Some("Claude · Fable 5.2".into()),
            account: Some(leaf.clone()),
            limits: Some(limits.clone()),
            ..Default::default()
        };
        let body = summary_embed(&summary).description.unwrap_or_default();
        let progress = bot::live_progress::progress_embed(&summary, None, None, &[]);
        let field = progress.fields.last().expect("job field").value.clone();
        // Owner 2026-11-19: a window whose real `resets_at` is still ahead carries `· ↻ <left>`
        // on both cards; a past or missing one carries none.
        let now = chrono::Utc::now().timestamp();
        for (bar, reset) in [
            ("⏳ 5h ", limits.resets.five_hour),
            ("📅 7d ", limits.resets.seven_day),
        ] {
            for card in [&body, &field] {
                let Some(line) = card.lines().find(|l| l.starts_with(bar)) else {
                    continue;
                };
                let ahead = reset.is_some_and(|at| at > now);
                assert_eq!(
                    line.contains(" · ↻ "),
                    ahead,
                    "{leaf} {line:?} reset={reset:?}"
                );
                println!("{leaf}: {line}");
            }
        }
        match &limits.scoped {
            Some((name, pct)) => {
                let line = format!("📊 {name} {} {pct}%", bot::jobs::summary::limit_bar(*pct));
                let after_7d = body
                    .find("📅 7d")
                    .zip(body.find(&line))
                    .is_some_and(|(week, scoped)| week < scoped);
                assert!(after_7d, "summary card lacks `{line}` after 7d:\n{body}");
                assert!(
                    field.contains(&line),
                    "progress card lacks `{line}`:\n{field}"
                );
                scoped_seen = Some((leaf.clone(), summary_embed(&summary), data.clone()));
            }
            None => {
                assert!(
                    !body.contains("📊"),
                    "no scoped row, yet a 📊 line:\n{body}"
                );
                assert!(
                    !field.contains("📊"),
                    "no scoped row, yet a 📊 line:\n{field}"
                );
            }
        }
    }
    assert!(
        answered > 0,
        "no account answered oauth/usage: nothing verified"
    );

    // The first card with a scoped bar goes through real Discord; without one, the plain card
    // of the first account does (the smoke then verifies the absent case end to end).
    let (leaf, card, data) = scoped_seen.unwrap_or_else(|| {
        let (leaf, data) = first_payload.expect("an account answered");
        let summary = Summary {
            job_id: format!("smoke-{leaf}"),
            backend: "anvil".into(),
            limits: limits(&data),
            ..Default::default()
        };
        (leaf, summary_embed(&summary), data)
    });
    let scoped = limits(&data).and_then(|l| l.scoped);
    let want_scoped = card
        .description
        .as_deref()
        .is_some_and(|d| d.contains("📊"));
    assert_eq!(want_scoped, scoped.is_some());
    // The usage dashboard card of the same payload (owner 2026-11-12: the 📊 bar per account
    // after Weekly, from the same resolver).
    let dash_card = render_embed(
        &Snapshot {
            data: Some(data),
            plan: Some("smoke".into()),
            fetched_at: Some(chrono::Utc::now().timestamp()),
            error: None,
        },
        Some(&leaf),
    );
    let (back, dash_back) = rt.block_on(async {
        let out = Out::new(
            Arc::new(Twilight::new(token.clone())),
            SharedRedactor::default(),
        );
        let client = twilight_http::Client::new(token);
        let mut read = Vec::new();
        for embed in [card, dash_card] {
            let sent = out
                .send(
                    channel,
                    &Message {
                        embeds: vec![embed],
                        ..Message::default()
                    },
                )
                .await
                .expect("post card");
            let back = client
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
            read.push(back.embeds[0].clone());
        }
        let dash = read.pop().unwrap();
        (read.pop().unwrap(), dash)
    });
    let back = back.description.unwrap_or_default();
    println!("read back ({leaf}, scoped bar {want_scoped}):\n{back}");
    assert_eq!(back.contains("📊"), want_scoped, "{back}");
    let names: Vec<&str> = dash_back.fields.iter().map(|f| f.name.as_str()).collect();
    println!("dashboard read back: {names:?}");
    match &scoped {
        Some((name, pct)) => {
            let title = format!("📊 {name} Weekly Limit");
            let at = names.iter().position(|n| *n == title);
            assert_eq!(at, Some(2), "{title} must follow Weekly Limit: {names:?}");
            let value = &dash_back.fields[2].value;
            println!("dashboard {title}: {value}");
            assert!(value.contains(&format!("Used {pct}%")), "{value}");
            assert!(back.contains(&format!("📊 {name} ")), "{back}");
        }
        None => assert!(names.iter().all(|n| !n.contains("📊")), "{names:?}"),
    }
    println!("--- total {:.1}s", started.elapsed().as_secs_f64());
}
