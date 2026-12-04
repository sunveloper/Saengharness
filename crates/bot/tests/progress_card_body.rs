//! Progress card body: numbered activity lines, fence-safe text.

use bot::jobs::summary::Summary;
use bot::live_progress::{Activity, fence_safe, live_text_snippet, numbered, progress_embed};

/// A bare head: job id only (no backend, so no model line), 0s.
fn head(job: &str) -> Summary {
    Summary {
        job_id: job.into(),
        ..Summary::default()
    }
}

/// The card's one `⏳ Job <id>` field value.
fn job_field(embed: &twilight_model::channel::message::Embed) -> String {
    assert_eq!(embed.fields.len(), 1, "{:?}", embed.fields);
    embed.fields[0].value.clone()
}

#[test]
fn numbered_counts_top_to_bottom() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let lines = ["a", "b", "c"].map(str::to_owned);
    assert_eq!(numbered(&lines), ["1. a", "2. b", "3. c"]);
}

#[test]
fn fence_safe_swaps_backticks_keeps_rest() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    assert_eq!(fence_safe("run `pytest -q`"), "run 'pytest -q'");
    assert_eq!(fence_safe("no ticks here"), "no ticks here");
}

#[test]
fn live_snippet_swaps_backticks() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let snippet = live_text_snippet("answer with `code` inside", 100);
    assert!(!snippet.contains('`'));
    assert!(snippet.contains("'code'"));
}

#[test]
fn live_snippet_keeps_the_tail_behind_an_ellipsis() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let snippet = live_text_snippet("one two three four", 9);
    assert_eq!(snippet, "…ree four");
    assert_eq!(live_text_snippet("anything", 0), "");
}

#[test]
fn activity_card_numbers_lines_and_never_breaks_the_fence() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let activity = Activity {
        lines: vec![
            "🔧 edit    `x.py`".to_owned(),
            "💬 thinking about `it`".to_owned(),
        ],
        tool_count: 2,
        file_count: 1,
        usage: None,
    };
    let embed = progress_embed(&head("j1"), Some(&activity), None, &[]);
    let desc = embed.description.clone().unwrap();
    assert!(desc.starts_with("```") && desc.ends_with("```"), "{desc}");
    let inner = &desc[3..desc.len() - 3];
    assert!(
        !inner.contains('`'),
        "a raw backtick inside the body ends the fence early"
    );
    assert!(inner.contains("1. 🔧 edit    'x.py'"), "{inner}");
    assert!(inner.contains("2. 💬 thinking about 'it'"), "{inner}");
    // Owner 2026-11-03: no title, no footer; the counts sit in the job field.
    assert!(embed.title.is_none() && embed.footer.is_none(), "{embed:?}");
    assert_eq!(embed.fields[0].name, "⏳ Job j1");
    assert_eq!(job_field(&embed), "⏱️ 0s\n\n🛠️ 2 · 📝 1");
    assert_eq!(embed.author.unwrap().name, "Working…");
    assert_eq!(embed.color, Some(0x00F0_B232));
}

#[test]
fn startup_card_has_no_zero_footer() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let activity = Activity {
        lines: vec!["⏳ Waiting for CLI…".to_owned()],
        tool_count: 0,
        file_count: 0,
        usage: None,
    };
    let embed = progress_embed(&head("j1"), Some(&activity), None, &[]);
    assert_eq!(job_field(&embed), "⏱️ 0s", "no zero counts line");
}

/// A harness turn whose first event is `usage` parses to no lines: the block says `Thinking…`
/// (plus the live text) instead of two blank lines (owner, 2026-10-29); the usage field stays.
#[test]
fn an_activity_with_no_lines_shows_thinking_not_a_blank_block() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let activity = Activity {
        lines: Vec::new(),
        tool_count: 0,
        file_count: 0,
        usage: Some(bot::live_progress::CardUsage {
            input: 1200,
            output: 0,
            cache_read: 0,
            cache_write: 0,
            cost_usd: None,
            ..bot::live_progress::CardUsage::default()
        }),
    };
    let embed = progress_embed(&head("j3"), Some(&activity), None, &[]);
    assert_eq!(
        embed.description.as_deref(),
        Some(
            "```
Thinking…
```"
        )
    );
    assert!(
        job_field(&embed).contains("⬆️🔥 `1.2k` · ⬆️💾 —\n⬇️🔥 `\u{a0}\u{a0}\u{a0}0`"),
        "{:?}",
        embed.fields
    );
    let embed = progress_embed(&head("j3"), Some(&activity), Some("hi"), &[]);
    assert_eq!(
        embed.description.as_deref(),
        Some(
            "```
Thinking…

hi
```"
        )
    );
}

#[test]
fn fallback_card_shows_the_clock_and_live_text() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let embed = progress_embed(&head("j2"), None, Some("hello `there`"), &[]);
    assert_eq!(embed.fields[0].name, "⏳ Job j2");
    assert_eq!(
        embed.description.as_deref(),
        Some("```\nThinking…\n\nhello 'there'\n```")
    );
}

#[test]
fn status_lines_join_the_job_field_blanks_dropped_and_fit_discord() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let long = "x".repeat(2000);
    let embed = progress_embed(&head("j3"), None, None, &["🟢 watch", "", &long]);
    let value = job_field(&embed);
    assert!(value.starts_with("⏱️ 0s\n\n🟢 watch\nxxx"), "{value}");
    assert_eq!(value.chars().count(), 1024);
    let bare = progress_embed(&head("j3"), None, None, &["", ""]);
    assert_eq!(job_field(&bare), "⏱️ 0s");
}

#[test]
fn huge_live_text_keeps_the_description_under_discords_cap() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let text = "word ".repeat(3000);
    let embed = progress_embed(&head("j4"), None, Some(&text), &[]);
    assert!(embed.description.unwrap().chars().count() <= 4000);
}

/// Owner 2026-11-03: the ⏳ card's job field mirrors the job summary card, live: model line,
/// account + elapsed, tokens, limits, cost, then counts and status lines; one blank line between
/// groups and monospace token figures (owner 2026-11-06).
#[test]
fn the_job_field_lays_out_like_the_summary_card_with_counts_and_status() {
    let _en = bot::i18n::scoped(bot::i18n::Lang::En);
    let head = Summary {
        job_id: "269c5140".into(),
        secs: 72,
        backend: "anvil".into(),
        model: Some("Claude · Opus 5.5".into()),
        effort: Some("medium".into()),
        account: Some("own...one@example.com - .claude-2".into()),
        limits: Some(bot::claude::usage::Limits {
            five_hour: Some(1),
            seven_day: Some(16),
            month: None,
            scoped: None,
            resets: Default::default(),
        }),
        ..Summary::default()
    };
    let activity = Activity {
        lines: vec!["🔧 Read a.rs".into()],
        tool_count: 12,
        file_count: 3,
        usage: Some(bot::live_progress::CardUsage {
            input: 3_800,
            output: 1_200,
            cache_read: 135_100,
            cache_write: 2_100,
            cost_usd: Some(0.065),
            thread_usd: Some(0.2552),
        }),
    };
    let status = ["🤖 System: Waiting for backend"];
    let embed = progress_embed(&head, Some(&activity), None, &status);
    assert_eq!(
        embed.description.as_deref(),
        Some("```\n1. 🔧 Read a.rs\n```")
    );
    assert_eq!(embed.fields[0].name, "⏳ Job 269c5140");
    assert_eq!(
        job_field(&embed),
        "🤖 Anvil ▸ Claude ▸ Opus 5.5 ▸ 🎚️ Medium\n\
         👤 own...one@example.com · 📁 .claude-2 · ⏱️ 1m12s\n\n\
         ⬆️🔥 `3.8k` · ⬆️💾 `\u{a0}\u{a0}2.1k`\n\
         ⬇️🔥 `1.2k` · ⬇️💾 `135.1k`\n\
         ⚡ 16.7 tok/s\n\n\
         ⏳ 5h ▰▱▱▱▱▱▱▱▱▱ 1%\n\
         📅 7d ▰▰▱▱▱▱▱▱▱▱ 16%\n\
         💵 $0.0650 · Σ $0.2552\n\n\
         🛠️ 12 · 📝 3\n\
         🤖 System: Waiting for backend"
    );
    // One renderer (owner 2026-11-03): the field starts with the summary card's exact body.
    let done = bot::jobs::summary::summary_embed(&Summary {
        stats: activity.usage.as_ref().map(|u| u.stats()),
        ..head.clone()
    });
    let body = done.description.unwrap();
    assert!(
        job_field(&embed).starts_with(&format!("{body}\n\n🛠️ ")),
        "{body}"
    );
}
