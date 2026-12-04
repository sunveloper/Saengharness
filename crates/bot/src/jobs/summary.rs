//! The job summary card (owner, 2026-11-03): one embed posted before the answer, grouping what
//! the old one-line answer header carried. Doc: docs/jobs.md "Job summary".

use twilight_model::channel::message::Embed;

use crate::claude::usage::Limits;
use crate::model_resolve::CLAUDE;
use crate::report::format_tokens;
use crate::t;
use crate::turn_usage::{TurnStats, usd};

/// Discord green / red: the card's side bar.
pub const DONE_COLOR: u32 = 0x57_F2_87;
pub const ERROR_COLOR: u32 = 0xED_42_45;
/// Cells of a limit bar: one per 10%.
const BAR_CELLS: i64 = 10;

/// Everything the card shows; `None` / empty parts drop their line or segment.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub error: bool,
    pub job_id: String,
    pub secs: u64,
    /// Backend key (`claude`, `agy`, `anvil`, `anvil:<profile>`).
    pub backend: String,
    /// `RunBackend::badge_pick` model: claude key, agy id, Anvil `provider · model` display names.
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Masked account label `email - folder` (or the folder alone); claude and harness only.
    pub account: Option<String>,
    pub limits: Option<Limits>,
    pub stats: Option<TurnStats>,
    /// `SAENGHARNESS_OUTPUT` (t3-3): the validated data line's key count this turn stored.
    pub output_keys: Option<usize>,
    /// The thread's mode ([`crate::orchestrator::mode`]); the model line marks `Orchestrator`.
    pub mode: crate::orchestrator::Mode,
}

/// One cell per 10% starting at 5 (owner 2026-11-03): 1-14% = 1, 15-24% = 2, ..., 95-100% = 10;
/// 0% = none, any use shows at least one cell; clamped to 0..=100.
pub fn limit_bar(pct: i64) -> String {
    let pct = pct.clamp(0, 100);
    let full = if pct == 0 {
        0
    } else {
        ((pct + 5) / BAR_CELLS).max(1) as usize
    };
    "▰".repeat(full) + &"▱".repeat(BAR_CELLS as usize - full)
}

/// No-break space: inside an inline code span (monospace) it is as wide as a digit and Discord
/// does not trim it, so padded token columns line up (owner 2026-11-06).
const PAD: char = '\u{a0}';

/// The one body both job cards render: groups head, tokens, limits + cost, then `extra` (the live
/// ⏳ card's counts + status lines; none for the summary card), one blank line between non-empty
/// groups (owner 2026-11-06; was no blank line, 2026-11-03).
pub fn body_lines(s: &Summary, extra: impl IntoIterator<Item = String>) -> Vec<String> {
    let groups = [
        head_lines(s),
        token_lines(s),
        meter_lines(s),
        extra.into_iter().filter(|l| !l.is_empty()).collect(),
    ];
    let mut lines = Vec::new();
    for group in groups.into_iter().filter(|g| !g.is_empty()) {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.extend(group);
    }
    lines
}

/// The card: title `✅ Job <id>`, then [`body_lines`] with the stored output's key count
/// (`SAENGHARNESS_OUTPUT`, t3-3) as the extra group.
pub fn summary_embed(s: &Summary) -> Embed {
    let mark = if s.error {
        super::ERROR_REACTION
    } else {
        super::DONE_REACTION
    };
    let extra = s
        .output_keys
        .map(|n| vec![crate::output_schema::card_line(n)]);
    let lines = body_lines(s, extra.unwrap_or_default()); // silent-ok: no output stored this turn = no extra group, not an error
    Embed {
        author: None,
        color: Some(if s.error { ERROR_COLOR } else { DONE_COLOR }),
        description: Some(lines.join("\n")),
        fields: Vec::new(),
        footer: None,
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title: Some(format!("{mark} Job {}", s.job_id)),
        url: None,
        video: None,
    }
}

/// The model line (none without a backend) and the account + `⏱️` duration line; shared by
/// the summary card and the live ⏳ card (`live_progress::progress_embed`).
pub fn head_lines(s: &Summary) -> Vec<String> {
    let mut lines = Vec::new();
    if !s.backend.is_empty() {
        lines.push(model_line(s));
    }
    let mut who = account_parts(s);
    who.push(format!("⏱️ {}", super::format_job_duration(s.secs)));
    lines.push(who.join(" · "));
    lines
}

/// `🤖 Anvil ▸ Claude ▸ Opus 5.5 ▸ 🎚️ Extra`: an Anvil `provider · model` label splits in two, a
/// Claude API id shows as its label; an orchestrator turn adds `🎼 Orchestrator` after the
/// backend (O.M7b, [`crate::orchestrator::mode`]).
fn model_line(s: &Summary) -> String {
    let mut parts = vec![format!("🤖 {}", crate::thread_naming::label(&s.backend))];
    if s.mode == crate::orchestrator::Mode::Orchestrator {
        parts.push(format!("🎼 {}", s.mode.label()));
    }
    if let Some(model) = s.model.as_deref().filter(|m| !m.is_empty()) {
        let label = super::model_label(&s.backend, model);
        parts.extend(label.split(crate::profiles::LABEL_SEP).map(|part| {
            crate::claude::profile::CLAUDE_MODEL_CHOICES
                .iter()
                .find(|spec| spec.api_id == part)
                .map_or_else(|| part.to_owned(), |spec| spec.label.to_owned())
        }));
    }
    if let Some(effort) = s.effort.as_deref().filter(|e| !e.is_empty()) {
        parts.push(format!(
            "🎚️ {}",
            crate::backend_taxonomy::effort_label(effort)
        ));
    }
    parts.join(" ▸ ")
}

/// `👤 email`, `📁 folder` from the masked label; only backends that bill a Claude account.
fn account_parts(s: &Summary) -> Vec<String> {
    let shows = s.backend == CLAUDE || crate::harness::backend_profile(&s.backend).is_some();
    let Some(label) = s.account.as_deref().filter(|a| shows && !a.is_empty()) else {
        return Vec::new();
    };
    match label.rsplit_once(" - ") {
        Some((email, folder)) => vec![format!("👤 {email}"), format!("📁 {folder}")],
        None if label.contains('@') => vec![format!("👤 {label}")],
        None => vec![format!("📁 {label}")],
    }
}

/// Output tokens per second over the turn's own wall clock, i.e. the same `⏱️` figure both cards
/// carry: the one resolver behind the token lines, so the summary card and the live ⏳ card can
/// never disagree (owner 2026-11-21). `None` when either side is unknown: no counted output, or
/// no elapsed clock yet (a card's first tick). A hosted turn reports no per-call `timings`, so
/// this is the turn's average, not the provider's instantaneous rate (the prompt-eval card's
/// `tokens_per_sec` is that other figure, of an eval run).
pub fn tokens_per_sec(output: u64, secs: u64) -> Option<f64> {
    (output > 0 && secs > 0).then(|| output as f64 / secs as f64)
}

/// The cache figures a provider did not count: an em dash in place of the figure (owner
/// 2026-11-21), never a silent drop, so an absent counter is not read as a broken card.
const NO_COUNTER: char = '\u{2014}';

/// Token lines (owner 2026-11-03): `⬆️🔥 input · ⬆️💾 cache write`, `⬇️🔥 output · ⬇️💾 cache
/// read`, `⚡ tok/s`; each figure an inline code span right-aligned with [`PAD`] (owner
/// 2026-11-06: the proportional font skewed the columns), a zero cache-read part dropped.
///
/// Owner 2026-11-21 (item 7): the cache-write counter is optional per provider — only the bot's
/// own Anthropic routes send `cache_creation_tokens`, so a DeepSeek / GLM / Grok / llama.cpp turn
/// has none to show. Dropping it made the card look broken, so it now says `NO_COUNTER`
/// (`docs/token-usage.md#cache-write-owner-2026-11-21`). The wire has no "reported 0" state
/// either: every route emits the field only when it is non-zero, so 0 and absent are the same
/// fact here.
fn token_lines(s: &Summary) -> Vec<String> {
    let tok = |n: u64| format_tokens(n as i64);
    let mut lines = Vec::new();
    let Some(stats) = &s.stats else {
        return lines;
    };
    let t = &stats.tokens;
    let write = t.cache_write_5m + t.cache_write_1h;
    let fire = padded([tok(t.input), tok(t.output)]);
    let cache = padded([
        if write > 0 { tok(write) } else { String::new() },
        if t.cache_read > 0 {
            tok(t.cache_read)
        } else {
            String::new()
        },
    ]);
    let count = format!("⬆️🔥 `{}`", fire[0]);
    lines.push(if write > 0 {
        format!("{count} · ⬆️💾 `{}`", cache[0])
    } else {
        format!("{count} · ⬆️💾 {NO_COUNTER}")
    });
    let generated = format!("⬇️🔥 `{}`", fire[1]);
    lines.push(if t.cache_read > 0 {
        format!("{generated} · ⬇️💾 `{}`", cache[1])
    } else {
        generated
    });
    if let Some(rate) = tokens_per_sec(t.output, s.secs) {
        lines.push(format!("⚡ {rate:.1} tok/s"));
    }
    lines
}

/// Time left until `reset` (unix s) for a bar suffix, floored at 0 and cut to two units:
/// `3d 14h`, `4h 24m`, `7m` (Thai UI: `3 วัน 14 ชม.`, `4 ชม. 24 นาที`, `7 นาที`).
pub fn reset_left(reset: i64, now: i64) -> String {
    let minutes = ((reset - now).max(0) + 30) / 60;
    let (d, h, m) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    if d > 0 {
        t!(th: format!("{d} วัน {h} ชม."), en: format!("{d}d {h}h"))
    } else if h > 0 {
        t!(th: format!("{h} ชม. {m} นาที"), en: format!("{h}h {m}m"))
    } else {
        t!(th: format!("{m} นาที"), en: format!("{m}m"))
    }
}

/// Limit bars (⏳ 5h, 📅 7d, 📊 <model> for a per-model weekly cap, 🗓 1m — each only when
/// known; a known reset appends `· ↻ <time left>`, owner 2026-11-19), then the 💵 cost line.
fn meter_lines(s: &Summary) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(limits) = &s.limits {
        let now = chrono::Utc::now().timestamp();
        let bar = |icon: &str, window: &str, pct: i64, reset: Option<i64>| {
            // A past reset (Claude's stale 5 h window) says nothing useful: no suffix.
            let left = reset
                .filter(|at| *at > now)
                .map_or_else(String::new, |at| format!(" · ↻ {}", reset_left(at, now)));
            format!("{icon} {window} {} {pct}%{left}", limit_bar(pct))
        };
        let resets = limits.resets;
        if let Some(five) = limits.five_hour {
            lines.push(bar("⏳", "5h", five, resets.five_hour));
        }
        if let Some(week) = limits.seven_day {
            lines.push(bar("📅", "7d", week, resets.seven_day));
        }
        if let Some((model, pct)) = &limits.scoped {
            lines.push(bar("📊", model, *pct, None));
        }
        if let Some(month) = limits.month {
            lines.push(bar("🗓", "1m", month, resets.month));
        }
    }
    if let Some((turn, thread)) = s.stats.and_then(|stats| stats.cost) {
        lines.push(format!("💵 {} · Σ {}", usd(turn), usd(thread)));
    }
    lines
}

/// Left-pads each non-empty cell with [`PAD`] to the widest one; an empty cell stays empty.
fn padded<const N: usize>(cells: [String; N]) -> [String; N] {
    let width = cells.iter().map(|c| c.chars().count()).max().unwrap_or(0);
    cells.map(|c| {
        if c.is_empty() {
            return c;
        }
        let pad = width - c.chars().count();
        std::iter::repeat_n(PAD, pad).chain(c.chars()).collect()
    })
}
