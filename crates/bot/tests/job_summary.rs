//! The job summary card (docs/jobs.md "Job summary"): the embed posted before the answer.

use bot::claude::usage::Limits;
use bot::jobs::summary::{DONE_COLOR, ERROR_COLOR, Summary, limit_bar, summary_embed};
use bot::turn_usage::TurnStats;
use common::usage::cost::Tokens;

fn harness_cc() -> Summary {
    Summary {
        error: false,
        job_id: "269c5140".into(),
        secs: 17,
        backend: "anvil".into(),
        model: Some("Claude · Opus 5.5".into()),
        effort: Some("medium".into()),
        account: Some("own...one@example.com - .claude-2".into()),
        limits: Some(Limits {
            five_hour: Some(1),
            seven_day: Some(16),
            month: None,
            scoped: None,
            resets: Default::default(),
        }),
        stats: Some(TurnStats {
            tokens: Tokens {
                input: 3_800,
                output: 1_200,
                cache_read: 135_100,
                cache_write_5m: 2_100,
                ..Tokens::default()
            },
            cost: Some((0.065, 0.2552)),
        }),
        output_keys: None,
        mode: Default::default(),
    }
}

#[test]
fn a_harness_cc_card_groups_model_account_tokens_limits_and_cost() {
    let card = summary_embed(&harness_cc());
    assert_eq!(card.title.as_deref(), Some("✅ Job 269c5140"));
    assert_eq!(card.color, Some(DONE_COLOR));
    assert_eq!(
        card.description.as_deref(),
        Some(
            "🤖 Anvil ▸ Claude ▸ Opus 5.5 ▸ 🎚️ Medium\n\
             👤 own...one@example.com · 📁 .claude-2 · ⏱️ 17s\n\n\
             ⬆️🔥 `3.8k` · ⬆️💾 `\u{a0}\u{a0}2.1k`\n\
             ⬇️🔥 `1.2k` · ⬇️💾 `135.1k`\n\
             ⚡ 70.6 tok/s\n\n\
             ⏳ 5h ▰▱▱▱▱▱▱▱▱▱ 1%\n\
             📅 7d ▰▰▱▱▱▱▱▱▱▱ 16%\n\
             💵 $0.0650 · Σ $0.2552"
        )
    );
}

#[test]
fn a_bare_error_card_keeps_only_the_lines_it_has_data_for() {
    let card = summary_embed(&Summary {
        error: true,
        job_id: "ab12cd34".into(),
        secs: 65,
        backend: "claude".into(),
        model: Some("opus".into()),
        ..Summary::default()
    });
    assert_eq!(card.title.as_deref(), Some("❌ Job ab12cd34"));
    assert_eq!(card.color, Some(ERROR_COLOR));
    assert_eq!(
        card.description.as_deref(),
        Some("🤖 Claude ▸ Opus 5.5\n⏱️ 1m5s")
    );
}

#[test]
fn partial_stats_drop_the_cache_weekly_and_cost_lines() {
    let card = summary_embed(&Summary {
        job_id: "j1".into(),
        secs: 3,
        backend: "anvil".into(),
        model: Some("DeepSeek · DeepSeek-V4.1-Flash-1017".into()),
        account: Some(".claude-2".into()),
        limits: Some(Limits {
            five_hour: Some(0),
            seven_day: None,
            month: None,
            scoped: None,
            resets: Default::default(),
        }),
        stats: Some(TurnStats {
            tokens: Tokens {
                input: 950,
                output: 50,
                ..Tokens::default()
            },
            cost: None,
        }),
        ..Summary::default()
    });
    assert_eq!(
        card.description.as_deref(),
        Some(
            "🤖 Anvil ▸ DeepSeek ▸ DeepSeek-V4.1-Flash-1017\n\
             📁 .claude-2 · ⏱️ 3s\n\n\
             ⬆️🔥 `950` · ⬆️💾 —\n\
             ⬇️🔥 `\u{a0}50`\n\
             ⚡ 16.7 tok/s\n\n\
             ⏳ 5h ▱▱▱▱▱▱▱▱▱▱ 0%"
        )
    );
}

#[test]
fn a_plan_without_a_five_hour_window_still_shows_the_weekly_bar() {
    let card = summary_embed(&Summary {
        job_id: "j1".into(),
        backend: "claude".into(),
        limits: Some(Limits {
            five_hour: None,
            seven_day: Some(34),
            month: None,
            scoped: None,
            resets: Default::default(),
        }),
        ..Summary::default()
    });
    assert_eq!(
        card.description.as_deref(),
        Some("🤖 Claude\n⏱️ 0s\n\n📅 7d ▰▰▰▱▱▱▱▱▱▱ 34%")
    );
}

#[test]
fn a_backend_without_accounts_never_shows_one() {
    let card = summary_embed(&Summary {
        job_id: "j1".into(),
        backend: "agy".into(),
        account: Some("som...lse@example.com - .claude-2".into()),
        ..Summary::default()
    });
    assert_eq!(card.description.as_deref(), Some("🤖 Gemini\n⏱️ 0s"));
}

/// Owner 2026-11-21: the cache-write counter is optional per provider — only the bot's own
/// Anthropic routes send `cache_creation_tokens` — so an absent one now says `—` instead of
/// vanishing (it read like a broken card), and the rate line needs both a counted output and a
/// clock (a turn with no elapsed time yet, or no output, gets no `⚡` line).
#[test]
fn a_card_without_a_write_counter_says_so_and_the_rate_needs_a_clock() {
    let head = Summary {
        job_id: "j1".into(),
        backend: "anvil".into(),
        model: Some("DeepSeek · DeepSeek-V4.1-Flash-1017".into()),
        stats: Some(TurnStats {
            tokens: Tokens {
                input: 900,
                output: 100,
                cache_read: 400,
                ..Tokens::default()
            },
            cost: None,
        }),
        ..Summary::default()
    };
    let no_clock = summary_embed(&Summary {
        secs: 0,
        ..head.clone()
    })
    .description
    .unwrap_or_default();
    assert!(no_clock.contains("⬆️🔥 `900` · ⬆️💾 —"), "{no_clock}");
    assert!(!no_clock.contains('⚡'), "no clock, no rate: {no_clock}");
    let timed = summary_embed(&Summary {
        secs: 8,
        ..head.clone()
    })
    .description
    .unwrap_or_default();
    assert!(timed.contains("⚡ 12.5 tok/s"), "{timed}");
    let no_output = summary_embed(&Summary {
        secs: 5,
        stats: Some(TurnStats {
            tokens: Tokens {
                input: 900,
                ..Tokens::default()
            },
            cost: None,
        }),
        ..head
    })
    .description
    .unwrap_or_default();
    assert!(!no_output.contains('⚡'), "nothing generated: {no_output}");
}

#[test]
fn the_limit_bar_fills_one_cell_per_ten_percent_from_five() {
    // owner 2026-11-03: 1-14% = 1 cell, 15-24% = 2, ... 85-94% = 9, 95-100% = 10; 0% = none
    let cases = [
        (-3, "▱▱▱▱▱▱▱▱▱▱"),
        (0, "▱▱▱▱▱▱▱▱▱▱"),
        (1, "▰▱▱▱▱▱▱▱▱▱"),
        (14, "▰▱▱▱▱▱▱▱▱▱"),
        (15, "▰▰▱▱▱▱▱▱▱▱"),
        (24, "▰▰▱▱▱▱▱▱▱▱"),
        (25, "▰▰▰▱▱▱▱▱▱▱"),
        (54, "▰▰▰▰▰▱▱▱▱▱"),
        (55, "▰▰▰▰▰▰▱▱▱▱"),
        (84, "▰▰▰▰▰▰▰▰▱▱"),
        (94, "▰▰▰▰▰▰▰▰▰▱"),
        (95, "▰▰▰▰▰▰▰▰▰▰"),
        (100, "▰▰▰▰▰▰▰▰▰▰"),
        (130, "▰▰▰▰▰▰▰▰▰▰"),
    ];
    for (pct, want) in cases {
        assert_eq!(limit_bar(pct), want, "{pct}%");
    }
}

/// Owner 2026-11-11 (OpenCode Go): the third window is the month, drawn only when a plan reports
/// one — the Claude payload never does, so its card keeps two bars.
/// Owner 2026-11-12: a Claude plan with a per-model weekly cap (the API's `weekly_scoped` row,
/// named by its `display_name`) draws that bar right after `📅 7d` on the summary card and, since
/// the ⏳ card renders the same `body_lines`, on the progress card too; a payload without the row
/// draws nothing extra.
#[test]
fn a_scoped_weekly_bar_follows_the_7d_one_on_both_cards_and_is_absent_without_the_row() {
    let mut fable = harness_cc();
    fable.limits = Some(Limits {
        five_hour: Some(1),
        seven_day: Some(36),
        month: None,
        scoped: Some(("Fable".into(), 72)),
        resets: Default::default(),
    });
    let body = summary_embed(&fable).description.unwrap_or_default();
    let bars = [
        "⏳ 5h ▰▱▱▱▱▱▱▱▱▱ 1%",
        "📅 7d ▰▰▰▰▱▱▱▱▱▱ 36%",
        "📊 Fable ▰▰▰▰▰▰▰▱▱▱ 72%",
        "💵 $0.0650 · Σ $0.2552",
    ]
    .join("\n");
    assert!(body.contains(&bars), "{body}");
    let progress = bot::live_progress::progress_embed(&fable, None, None, &[]);
    let field = progress.fields.last().expect("job field").value.clone();
    assert!(field.contains("📊 Fable ▰▰▰▰▰▰▰▱▱▱ 72%"), "{field}");
    let plain = summary_embed(&harness_cc()).description.unwrap_or_default();
    assert!(!plain.contains("📊"), "{plain}");
}

#[test]
fn an_opencode_go_card_adds_the_month_bar_and_a_claude_one_never_shows_it() {
    let mut opencode = harness_cc();
    opencode.limits = Some(Limits {
        five_hour: Some(20),
        seven_day: Some(50),
        month: Some(100),
        scoped: None,
        resets: Default::default(),
    });
    let body = summary_embed(&opencode).description.unwrap_or_default();
    assert!(body.contains("⏳ 5h"), "{body}");
    assert!(body.contains("📅 7d"), "{body}");
    assert!(body.contains("🗓 1m ▰▰▰▰▰▰▰▰▰▰ 100%"), "{body}");
    let claude = summary_embed(&harness_cc()).description.unwrap_or_default();
    assert!(!claude.contains("1m"), "{claude}");
}

/// Owner 2026-11-19: the Go bars show when each window resets (`resetsAt`), on the summary card
/// and the ⏳ card alike; a bar with no known reset (the ledger, Claude) stays as it was.
#[test]
fn opencode_bars_show_the_time_left_to_each_reset_on_both_cards() {
    let now = chrono::Utc::now().timestamp();
    let mut opencode = harness_cc();
    opencode.limits = Some(Limits {
        five_hour: Some(5),
        seven_day: Some(69),
        month: None,
        scoped: None,
        resets: bot::claude::usage::Resets {
            five_hour: Some(now + 4 * 3600 + 24 * 60),
            seven_day: Some(now + 3 * 86_400 + 14 * 3600 + 10),
            month: None,
        },
    });
    let body = summary_embed(&opencode).description.unwrap_or_default();
    let progress = bot::live_progress::progress_embed(&opencode, None, None, &[]);
    let field = progress.fields.last().expect("job field").value.clone();
    for card in [&body, &field] {
        assert!(card.contains("⏳ 5h ▰▱▱▱▱▱▱▱▱▱ 5% · ↻ "), "{card}");
        assert!(card.contains("📅 7d ▰▰▰▰▰▰▰▱▱▱ 69% · ↻ "), "{card}");
    }
    let plain = summary_embed(&harness_cc()).description.unwrap_or_default();
    assert!(!plain.contains('↻'), "{plain}");
}

/// Owner 2026-11-19: Claude (Subscription) bars show their `resets_at` too, read from the real
/// payload shape; a reset already past (a stale 5 h window) shows no suffix.
#[test]
fn claude_bars_show_the_payloads_resets_and_skip_a_past_one() {
    let now = chrono::Utc::now();
    let iso = |secs: i64| (now + chrono::Duration::seconds(secs)).to_rfc3339();
    let data = serde_json::json!({
        "five_hour": {"utilization": 12.0, "resets_at": iso(2 * 3600 + 600)},
        "seven_day": {"utilization": 36.0, "resets_at": iso(-60)},
    });
    let limits = bot::claude::usage::limits(&data).expect("limits");
    assert!(limits.resets.five_hour.is_some() && limits.resets.seven_day.is_some());
    let mut claude = harness_cc();
    claude.limits = Some(limits);
    let body = summary_embed(&claude).description.unwrap_or_default();
    let five = body.lines().find(|l| l.starts_with("⏳ 5h")).unwrap();
    let week = body.lines().find(|l| l.starts_with("📅 7d")).unwrap();
    assert!(five.contains(" · ↻ "), "{five}");
    assert!(!week.contains('↻'), "{week}");
}

#[test]
fn reset_left_cuts_to_two_units_and_floors_at_zero() {
    use bot::jobs::summary::reset_left;
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    assert_eq!(reset_left(4 * 3600 + 24 * 60, 0), "4h 24m");
    assert_eq!(reset_left(3 * 86_400 + 14 * 3600 + 59 * 60, 0), "3d 14h");
    assert_eq!(reset_left(89, 0), "1m");
    assert_eq!(reset_left(0, 100), "0m");
    drop(_en);
    let _th = bot::i18n::scoped(bot::i18n::Lang::Th);
    assert_eq!(reset_left(4 * 3600 + 24 * 60, 0), "4 ชม. 24 นาที");
}
