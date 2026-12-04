//! Auto follow-up chips (owner 2026-11-22): `!auto` runs a thread's follow-up chips unattended.
//! After every finished turn the chips that name no commit/merge/push/test/coverage work go out as
//! ONE next turn — the card's own multi-select prompt (`cards::multi_prompt`), so the model ranks
//! them and decides the order, or the single chip verbatim, exactly as a single pick does. When
//! every chip left is one of those the loop stops and the card goes to the owner, who decides. A
//! turn that brought no chip (the model forgot the block, or wrote a shape the parser cannot read)
//! is asked once with the follow-up rule and its example.
//!
//! State is per thread (`auto_chip` table in bot.db): `on` survives a restart, `reminded` belongs
//! to the running chain and resets when the owner writes in the thread or re-arms the loop. Doc:
//! docs/auto-chip.md.

use std::sync::LazyLock;

use regex::Regex;
use rusqlite::{Connection, params};
use unicode_normalization::UnicodeNormalization;

use crate::cards::Chip;
use crate::t;

/// One bot migration step (appended to [`crate::MIGRATIONS`]).
pub const SCHEMA: &str = "CREATE TABLE auto_chip (
    channel_id INTEGER PRIMARY KEY,
    enabled INTEGER NOT NULL DEFAULT 0,
    reminded INTEGER NOT NULL DEFAULT 0
);";

/// Owner 2026-11-23 (ROADMAP §5.1 decision 4, option C): the running chain's turn count and
/// start (unix s, 0 = no auto turn yet), so the loop stops at the goal loop's caps.
pub const LIMIT_SCHEMA: &str = "ALTER TABLE auto_chip ADD COLUMN turns INTEGER NOT NULL DEFAULT 0;
ALTER TABLE auto_chip ADD COLUMN started INTEGER NOT NULL DEFAULT 0;";

/// ROADMAP4 M2 (owner gate A 2026-11-24, D2 whole chain): the chain's ledger of chips it already
/// queued, keyed by [`label_norm`], so a repeat is dropped instead of queued again. Cleared with
/// the chain ([`reset_chain`], [`set`]) and with the thread ([`forget`]).
pub const SEEN_SCHEMA: &str = "CREATE TABLE auto_chip_seen (
    channel_id INTEGER NOT NULL,
    label_norm TEXT NOT NULL,
    first_turn INTEGER NOT NULL DEFAULT 0,
    times INTEGER NOT NULL DEFAULT 1,
    outcome TEXT NOT NULL,
    PRIMARY KEY (channel_id, label_norm)
);";

/// `SAENGHARNESS_AUTO_CHIP_MAX_TURNS` / `_MAX_HOURS` (`[saengharness] auto_chip_max_turns|hours`):
/// the goal loop's defaults and clamps (`goal::LOOP_CAP_*`, `goal::LOOP_HOURS_*`); 0 = no cap
/// (owner 2026-11-24).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_turns: u32,
    pub max_hours: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_turns: crate::goal::LOOP_CAP_DEFAULT,
            max_hours: crate::goal::LOOP_HOURS_DEFAULT,
        }
    }
}

impl Limits {
    /// Clamped like the goal loop's settings: turns `0..=LOOP_CAP_MAX`, hours
    /// `0..=LOOP_HOURS_MAX`; 0 = no cap.
    pub fn new(max_turns: u32, max_hours: u32) -> Self {
        Self {
            max_turns: max_turns.min(crate::goal::LOOP_CAP_MAX),
            max_hours: max_hours.min(crate::goal::LOOP_HOURS_MAX),
        }
    }
}

/// The thread's running chain, read once per finish.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Chain {
    /// The chain already sent its one reminder.
    pub reminded: bool,
    /// Auto turns this chain started.
    pub turns: u32,
    /// Unix s of its first auto turn; 0 = none yet.
    pub started: i64,
}

/// The cap the chain reached at `now`, checked before [`decide`]: [`Stop::Cap`] once it started
/// `max_turns` turns, [`Stop::Time`] once `max_hours` passed since its first auto turn. A 0
/// limit never trips (no cap).
pub fn over_limit(chain: &Chain, limits: Limits, now: i64) -> Option<Stop> {
    if limits.max_turns > 0 && chain.turns >= limits.max_turns {
        return Some(Stop::Cap(limits.max_turns));
    }
    (limits.max_hours > 0
        && chain.started > 0
        && now - chain.started >= i64::from(limits.max_hours) * 3600)
        .then_some(Stop::Time(limits.max_hours))
}

/// The one reminder the loop sends for a turn without a readable chip block. English only (a
/// prompt to a backend). It asks for the block alone, never the answer again (ROADMAP §3 P3:
/// the old text said "answer again with the block", so a model could repeat its whole answer).
/// It carries only the block's shape, not a copy of the harness rule (`crates/harness` is not a
/// dependency of this crate and its `FOLLOWUPS` text is private), so the two cannot drift.
pub const REMIND_PROMPT: &str = "Your last answer had no follow-up block I could read. Is there really nothing left to do for this thread's task, or did the block go missing or use the wrong format? Do not repeat or summarize your last answer and do no new work. If steps are left, reply with only the block, in exactly this format:\n<suggest_followups>{\"followups\":[{\"prompt\":\"...\",\"label\":\"...\"}]}</suggest_followups>\nIf nothing is left, reply with one line saying why and an empty block: <suggest_followups>{\"followups\":[]}</suggest_followups>";

/// The work the loop never runs by itself: commit, merge, push, PR, test and coverage steps are
/// the owner's call (owner 2026-11-22: these six families, nothing more). Matched on the chip's
/// **label only** — the heading the owner sees on the card, never the longer prompt behind it.
/// `(?i)` is on, `\b` keeps `test` out of `latest` and `pr` out of `product`, and the Thai words
/// have no word breaks to match on.
static FORBIDDEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        // lang-ok: matches the chip label the MODEL wrote, never Discord text
        r"(?i)\b(?:commit|merge|push|pr|pull[- ]request|test|tests|testing|coverage|cov)\b|คอมมิต|เทสต์|ทดสอบ|ครอบคลุม",
    )
    .expect("forbidden regex")
});

/// Whether `text` names work the loop leaves to the owner.
pub fn forbidden(text: &str) -> bool {
    FORBIDDEN.is_match(text)
}

/// A chip only the owner can act on (confirm, approve, press, choose, "tell me"): ROADMAP4 M2 E1,
/// one such chip rode 53 batches in a row. Label only, like [`FORBIDDEN`].
static OWNER_ACTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        // lang-ok: matches the chip label the MODEL wrote, never Discord text
        r"(?i)\b(?:confirm|approve|press|click|decide|tell me|choose)\b|กดยืนยัน|กด(?:ปุ่ม|การ์ด)|ยืนยัน|ตัดสินใจ|เลือก(?:ทาง|แบบ)|บอกงาน|บอกว่า|ให้คุณ",
    )
    .expect("owner action regex")
});

/// Whether the chip's label asks the owner to act (D6: it goes to the card, never the queue).
pub fn owner_action(label: &str) -> bool {
    OWNER_ACTION.is_match(label)
}

/// Chip-label matchers for [`conditional_pair`] (the MODEL's text, never Discord text).
static CONDITIONAL: LazyLock<Regex> = LazyLock::new(|| {
    // lang-ok: matches the chip label the MODEL wrote, never Discord text
    Regex::new(r"(?i)^\s*(?:ถ้า|if\b|when\b|เมื่อ|unless\b)").expect("if regex")
});
static REVERT: LazyLock<Regex> = LazyLock::new(|| {
    // lang-ok: matches the chip label the MODEL wrote, never Discord text
    Regex::new(r"(?i)\brevert|ย้อน|ถอย").expect("revert regex")
});
static KEEP: LazyLock<Regex> = LazyLock::new(|| {
    // lang-ok: matches the chip label the MODEL wrote, never Discord text
    Regex::new(r"(?i)\bkeep\b|คง").expect("keep regex")
});

/// Two chips where doing one makes the other wrong (ROADMAP4 M2 E3, D3): both labels open with a
/// condition (`ถ้า|if|when|เมื่อ|unless`), or one reverts and the other keeps. Heuristic, label only.
pub fn conditional_pair(a: &str, b: &str) -> bool {
    (CONDITIONAL.is_match(a) && CONDITIONAL.is_match(b))
        || (REVERT.is_match(a) && KEEP.is_match(b))
        || (KEEP.is_match(a) && REVERT.is_match(b))
}

static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("space regex"));
static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").expect("digit regex"));

/// The ledger key of a chip label: NFC, lower case, whitespace runs to one space, every digit run
/// to `#` (so `ไล่ bullet 36 ตัว` and `… 34 ตัว` are one item), first 60 chars.
pub fn label_norm(label: &str) -> String {
    let lower = label.nfc().collect::<String>().to_lowercase();
    let spaced = SPACES.replace_all(lower.trim(), " ");
    DIGITS.replace_all(&spaced, "#").chars().take(60).collect()
}

/// Why a chip did not go into the batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// One of the six families ([`forbidden`]): carded.
    Forbidden,
    /// [`owner_action`]: carded.
    OwnerAction,
    /// Half of a [`conditional_pair`]: carded.
    Conditional,
    /// Already queued in this chain (the ledger): dropped, not carded.
    Seen,
}

impl Filter {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Forbidden => "forbidden",
            Self::OwnerAction => "owner_action",
            Self::Conditional => "conditional",
            Self::Seen => "seen",
        }
    }
}

/// One turn's chips sorted by the loop (ROADMAP4 M2), every list in card order.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Split {
    /// The chips that run as the next turn.
    pub queue: Vec<Chip>,
    /// The owner's card: forbidden, owner-action and both halves of a conditional pair.
    pub card: Vec<Chip>,
    /// Every chip not queued, with the reason (the log's `reason`, `labels`).
    pub filtered: Vec<(Filter, String)>,
}

/// Sorts `chips` against the chain's ledger `seen` ([`label_norm`] keys): forbidden → card,
/// owner action → card, seen → dropped, then any conditional pair among the rest → card.
pub fn split(chips: &[Chip], seen: &[String]) -> Split {
    let class = |chip: &Chip| {
        if forbidden(&chip.label) {
            Some(Filter::Forbidden)
        } else if owner_action(&chip.label) {
            Some(Filter::OwnerAction)
        } else if seen.contains(&label_norm(&chip.label)) {
            Some(Filter::Seen)
        } else {
            None
        }
    };
    let mut classes: Vec<Option<Filter>> = chips.iter().map(class).collect();
    // ponytail: O(n²) pair scan; n <= BUTTON_LIMIT (12) chips per turn.
    for i in 0..chips.len() {
        for j in i + 1..chips.len() {
            if classes[i].is_none()
                && classes[j].is_none()
                && conditional_pair(&chips[i].label, &chips[j].label)
            {
                classes[i] = Some(Filter::Conditional);
                classes[j] = Some(Filter::Conditional);
            }
        }
    }
    let mut out = Split::default();
    for (chip, class) in chips.iter().zip(classes) {
        match class {
            None => out.queue.push(chip.clone()),
            Some(why) => {
                if why != Filter::Seen {
                    out.card.push(chip.clone());
                }
                out.filtered.push((why, chip.label.clone()));
            }
        }
    }
    out
}

/// One INFO `auto-chip: chips dropped` per reason the loop kept chips out of the batch
/// (`owner_action`, `seen`, `conditional`; the forbidden ones log as held-back at the seam).
pub fn log_filtered(job: &str, channel: u64, split: &Split) {
    for why in [Filter::OwnerAction, Filter::Seen, Filter::Conditional] {
        let labels: Vec<&str> = split
            .filtered
            .iter()
            .filter(|(w, _)| *w == why)
            .map(|(_, label)| label.as_str())
            .collect();
        if !labels.is_empty() {
            tracing::info!(
                job,
                channel,
                reason = why.as_str(),
                carded = why != Filter::Seen,
                ?labels,
                "auto-chip: chips dropped"
            );
        }
    }
}

/// What the loop does after one finished turn.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Queue these chip prompts as the next turns, in order.
    Queue(Vec<String>),
    /// Ask the model once for the block it did not send, or sent in a shape that did not read.
    Remind,
    /// Stop the chain ([`Stop`] says why).
    Stop(Stop),
}

/// Why the chain stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// Every chip left names commit/merge/test/coverage work: the owner decides.
    OnlyForbidden,
    /// Every chip left needs the owner (confirm/choose, a keep-or-revert pair, or commit/test
    /// work): the card is the owner's (ROADMAP4 M2).
    OwnerOnly,
    /// Every chip was already queued in this chain (ROADMAP4 M2 ledger): nothing new to run.
    Repeats,
    /// A second turn in a row brought no chip: the model has nothing left to suggest.
    Nothing,
    /// An error turn, an open gate or an ask card: the thread waits on the owner or a retry.
    Paused,
    /// The chain started this many auto turns (`auto_chip_max_turns`).
    Cap(u32),
    /// The chain ran this many hours (`auto_chip_max_hours`).
    Time(u32),
    /// The chain's state could not be stored (ROADMAP §3 P3: an unstored reminder flag would
    /// remind on every empty turn), so it stops rather than loop.
    Store,
}

/// The chips the loop leaves to the owner (ROADMAP §3 P1): posted as their own card while the
/// allowed ones run, so a commit/test step is never lost.
pub fn held_back(chips: &[Chip]) -> Vec<Chip> {
    chips
        .iter()
        .filter(|chip| forbidden(&chip.label))
        .cloned()
        .collect()
}

/// The heading the goal loop's prompt puts over the allowed chips (English: a prompt to a backend).
pub const GOAL_CHIPS_HEAD: &str = "Suggested next steps from your last turn (your own follow-up chips; work them in where they serve the goal, skip the ones that do not):";

/// ROADMAP4 M3: the most recent ledger labels a batch prompt names (oldest dropped), so the
/// block stays under ~1.5 k chars (60-char keys).
pub const LEDGER_MAX: usize = 20;

/// ROADMAP4 M3 (owner gate A 2026-11-24): the rule every chip batch ends with. English only (a
/// prompt to a backend). Document-then-drop (E7), main task only, no padding (E4).
pub const LEDGER_RULE: &str = "For any task you skip or cannot finish: write the reason and the unblocking step into the repo's docs/ (the page that owns the topic) in this turn, then do not suggest it again. Suggest only steps that bring the main task to its close; a shorter list is better than a padded one.";

/// The block a chip batch ends with: the chain's ledger (`(label_norm, outcome)` as [`seen`]
/// returns it, the last [`LEDGER_MAX`] only) under "Already offered …", then [`LEDGER_RULE`].
/// An empty ledger = the rule alone.
pub fn ledger_block(ledger: &[(String, String)]) -> String {
    if ledger.is_empty() {
        return LEDGER_RULE.to_owned();
    }
    let skip = ledger.len().saturating_sub(LEDGER_MAX);
    let items: Vec<String> = ledger[skip..]
        .iter()
        .map(|(label, outcome)| format!("{label} ({outcome})"))
        .collect();
    format!(
        "Already offered in this chain and not to be re-offered: {}.\n{LEDGER_RULE}",
        items.join("; ")
    )
}

/// The one builder of a bot turn made from chips (owner 2026-11-23, ROADMAP §5.1 option A), so
/// `!auto` and the goal loop filter and shape chips the same way. Only allowed chips ride the
/// prompt ([`forbidden`] ones go to the owner's card, [`held_back`]). Every batch ends with
/// [`ledger_block`]`(ledger)` (ROADMAP4 M3); a single verbatim chip and a chip-less goal prompt
/// carry none.
/// - `base` empty (`!auto`): one allowed chip verbatim, two or more as `cards::multi_prompt` +
///   the block, none = `None`.
/// - `base` set (the goal loop's `GOAL_LOOP_PROMPT`): `base`, then [`GOAL_CHIPS_HEAD`], the
///   numbered allowed chips and the block; no allowed chip = `base` alone.
pub fn next_prompt(base: &str, chips: &[Chip], ledger: &[(String, String)]) -> Option<String> {
    let mut allowed: Vec<String> = chips
        .iter()
        .filter(|chip| !forbidden(&chip.label))
        .map(|chip| chip.prompt.clone())
        .collect();
    match (base.is_empty(), allowed.len()) {
        (true, 0) => None,
        (true, 1) => allowed.pop(),
        (true, _) => Some(format!(
            "{}\n\n{}",
            crate::cards::multi_prompt(&allowed, false),
            ledger_block(ledger)
        )),
        (false, 0) => Some(base.to_owned()),
        (false, _) => {
            let list: Vec<String> = allowed
                .iter()
                .enumerate()
                .map(|(i, step)| format!("{}. {step}", i + 1))
                .collect();
            Some(format!(
                "{base}\n\n{GOAL_CHIPS_HEAD}\n{}\n\n{}",
                list.join("\n"),
                ledger_block(ledger)
            ))
        }
    }
}

/// The next step with an empty ledger ([`decide_with`]).
pub fn decide(reminded: bool, chips: &[Chip]) -> Step {
    decide_with(reminded, chips, &[])
}

/// The next step: the chips [`split`] queues, the one reminder, or the stop. Nothing left to
/// queue: only forbidden chips → [`Stop::OnlyForbidden`]; any other carded chip →
/// [`Stop::OwnerOnly`]; only repeats → [`Stop::Repeats`].
pub fn decide_with(reminded: bool, chips: &[Chip], seen: &[String]) -> Step {
    if chips.is_empty() {
        return match reminded {
            true => Step::Stop(Stop::Nothing),
            false => Step::Remind,
        };
    }
    let split = split(chips, seen);
    if !split.queue.is_empty() {
        return Step::Queue(split.queue.into_iter().map(|chip| chip.prompt).collect());
    }
    let carded = || {
        split
            .filtered
            .iter()
            .filter(|(why, _)| *why != Filter::Seen)
    };
    Step::Stop(match carded().next() {
        None => Stop::Repeats,
        Some(_) if carded().all(|(why, _)| *why == Filter::Forbidden) => Stop::OnlyForbidden,
        Some(_) => Stop::OwnerOnly,
    })
}

/// Writes `labels` (raw chip labels) into the chain's ledger with `outcome`; `first_turn` is the
/// chain's turn count at the first write, `times` counts the writes. `false` = not stored (WARN
/// `auto-chip: ledger not written`; the caller still queues).
pub fn record_seen(conn: &Connection, channel: u64, labels: &[String], outcome: &str) -> bool {
    let write = || -> rusqlite::Result<()> {
        let mut stmt = conn.prepare_cached(
            "INSERT INTO auto_chip_seen (channel_id, label_norm, first_turn, times, outcome)
             VALUES (?1, ?2, COALESCE((SELECT turns FROM auto_chip WHERE channel_id = ?1), 0), 1, ?3)
             ON CONFLICT(channel_id, label_norm) DO UPDATE SET times = times + 1,
             outcome = excluded.outcome",
        )?;
        for label in labels {
            stmt.execute(params![channel as i64, label_norm(label), outcome])?;
        }
        Ok(())
    };
    write().map(|()| true).unwrap_or_else(|error| {
        tracing::warn!(channel, %error, count = labels.len(), "auto-chip: ledger not written");
        false
    })
}

/// The chain's ledger, `(label_norm, outcome)` in write order; a read error is WARN and empty
/// (nothing is dropped as a repeat).
pub fn seen(conn: &Connection, channel: u64) -> Vec<(String, String)> {
    let read = || -> rusqlite::Result<Vec<(String, String)>> {
        conn.prepare_cached(
            "SELECT label_norm, outcome FROM auto_chip_seen WHERE channel_id = ?1 ORDER BY rowid",
        )?
        .query_map([channel as i64], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
    };
    read().unwrap_or_else(|error| {
        tracing::warn!(channel, %error, "auto-chip: ledger not read");
        Vec::new()
    })
}

/// Empties the chain's ledger; `false` = not stored.
fn clear_seen(conn: &Connection, channel: u64) -> bool {
    conn.execute(
        "DELETE FROM auto_chip_seen WHERE channel_id = ?1",
        [channel as i64],
    )
    .map(|_| true)
    .unwrap_or_else(|error| {
        tracing::warn!(channel, %error, "auto-chip: ledger not cleared");
        false
    })
}

/// Whether the loop is on for `channel`; a store error is WARN and reads as off (the after-turn
/// path, where off is the safe side). The `!auto` command reads [`state`] instead.
pub fn enabled(conn: &Connection, channel: u64) -> bool {
    conn.query_row(
        "SELECT enabled FROM auto_chip WHERE channel_id = ?1",
        [channel as i64],
        |row| row.get::<_, i64>(0),
    )
    .map(|on| on != 0)
    .unwrap_or_else(|error| {
        tracing::warn!(channel, %error, "auto-chip: state not read");
        false
    })
}

/// `!auto`'s state for `channel`: no row = off; a store that cannot be read is `Err` with the
/// cause (ROADMAP §3 P3: [`enabled`] reads it as off, and a bare `!auto` then turned the loop on
/// blindly).
pub fn state(conn: &Connection, channel: u64) -> Result<bool, String> {
    match conn.query_row(
        "SELECT enabled FROM auto_chip WHERE channel_id = ?1",
        [channel as i64],
        |row| row.get::<_, i64>(0),
    ) {
        Ok(on) => Ok(on != 0),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

/// `!auto` could not read the thread's state: nothing was changed.
pub fn read_failed(error: &str) -> String {
    t!(
        th: format!("⚠️ `!auto` อ่านสถานะของเธรดนี้ไม่ได้ — ไม่ได้เปลี่ยนอะไร (ใช้ `!auto on` / `!auto off` ตั้งตรง ๆ ได้): {error}"),
        en: format!("⚠️ `!auto` could not read this thread's state — nothing changed (`!auto on` / `!auto off` set it directly): {error}")
    )
}

/// The thread's chain when `!auto` is on; `None` = off (a store error is WARN and reads as off).
pub fn chain(conn: &Connection, channel: u64) -> Option<Chain> {
    conn.query_row(
        "SELECT enabled, reminded, turns, started FROM auto_chip WHERE channel_id = ?1",
        [channel as i64],
        |row| {
            Ok((
                row.get::<_, i64>(0)? != 0,
                Chain {
                    reminded: row.get::<_, i64>(1)? != 0,
                    turns: u32::try_from(row.get::<_, i64>(2)?).unwrap_or(u32::MAX),
                    started: row.get(3)?,
                },
            ))
        },
    )
    .map(|(on, chain)| on.then_some(chain))
    .unwrap_or_else(|error| {
        if !matches!(error, rusqlite::Error::QueryReturnedNoRows) {
            tracing::warn!(channel, %error, "auto-chip: chain not read");
        }
        None
    })
}

/// The chain won the next turn: one more auto turn, its start stamped on the first;
/// `false` = not stored.
pub fn count_turn(conn: &Connection, channel: u64, now: i64) -> bool {
    conn.execute(
        "UPDATE auto_chip SET turns = turns + 1,
         started = CASE WHEN started = 0 THEN ?2 ELSE started END WHERE channel_id = ?1",
        params![channel as i64, now],
    )
    .map(|_| true)
    .unwrap_or_else(|error| {
        tracing::warn!(channel, %error, "auto-chip: turn not counted");
        false
    })
}

/// A new chain (the owner wrote, or the chain stopped): clears the reminder, the count, the
/// start and the ledger; `false` = not stored.
pub fn reset_chain(conn: &Connection, channel: u64) -> bool {
    let reset = conn
        .execute(
            "UPDATE auto_chip SET reminded = 0, turns = 0, started = 0 WHERE channel_id = ?1",
            [channel as i64],
        )
        .map(|_| true)
        .unwrap_or_else(|error| {
            tracing::warn!(channel, %error, "auto-chip: chain not reset");
            false
        });
    clear_seen(conn, channel) && reset
}

/// Whether this chain already sent its one reminder.
pub fn reminded(conn: &Connection, channel: u64) -> bool {
    conn.query_row(
        "SELECT reminded FROM auto_chip WHERE channel_id = ?1",
        [channel as i64],
        |row| row.get::<_, i64>(0),
    )
    .map(|on| on != 0)
    .unwrap_or_else(|error| {
        tracing::warn!(channel, %error, "auto-chip: reminder flag not read");
        false
    })
}

/// Turns the loop on or off and starts a new chain (reminder, count, start cleared);
/// `false` = not stored.
pub fn set(conn: &Connection, channel: u64, on: bool) -> bool {
    conn.execute(
        "INSERT INTO auto_chip (channel_id, enabled, reminded) VALUES (?1, ?2, 0)
         ON CONFLICT(channel_id) DO UPDATE SET enabled = excluded.enabled, reminded = 0,
         turns = 0, started = 0",
        params![channel as i64, on as i64],
    )
    .map(|_| clear_seen(conn, channel))
    .unwrap_or_else(|error| {
        tracing::warn!(channel, %error, "auto-chip: state not stored");
        false
    })
}

/// Sets the chain's reminder flag; `false` = not stored.
pub fn set_reminded(conn: &Connection, channel: u64, on: bool) -> bool {
    conn.execute(
        "UPDATE auto_chip SET reminded = ?2 WHERE channel_id = ?1",
        params![channel as i64, on as i64],
    )
    .map(|_| true)
    .unwrap_or_else(|error| {
        tracing::warn!(channel, %error, "auto-chip: reminder flag not stored");
        false
    })
}

/// `!clear` deletes the thread: its row goes too.
pub fn forget(conn: &Connection, channel: u64) {
    if let Err(error) = conn.execute(
        "DELETE FROM auto_chip WHERE channel_id = ?1",
        [channel as i64],
    ) {
        tracing::warn!(channel, %error, "auto-chip: row not forgotten");
    }
    clear_seen(conn, channel);
}

/// `!auto`'s answer when the state is known.
pub fn status_line(on: bool) -> String {
    t!(
        th: format!(
            "🤖 `!auto` — {}",
            match on {
                true => "เปิด: follow-up ที่ไม่ใช่ commit/merge/push/PR/เทสต์/coverage จะถูกรันต่ออัตโนมัติ",
                false => "ปิด: กลับไปโพสต์การ์ด follow-up ตามปกติ",
            }
        ),
        en: format!(
            "🤖 `!auto` — {}",
            match on {
                true => "on: follow-ups that are not commit/merge/push/PR/test/coverage work run by themselves",
                false => "off: the follow-up card is posted as before",
            }
        )
    )
}

/// `!auto` with an argument it does not know.
pub fn usage() -> String {
    t!(
        th: "ใช้: `!auto` (สลับเปิด/ปิด), `!auto on`, `!auto off`",
        en: "Usage: `!auto` (toggle), `!auto on`, `!auto off`"
    )
    .to_owned()
}

/// No bot db: nothing to store the state in.
pub fn no_db() -> String {
    t!(
        th: "⚠️ `!auto` เก็บสถานะไม่ได้ (ไม่มี bot.db)",
        en: "⚠️ `!auto` cannot store its state (no bot.db)"
    )
    .to_owned()
}

/// `count` chips go out as one turn.
pub fn queued(count: usize) -> String {
    t!(
        th: format!("🤖 `!auto` — คิวต่อ {count} ข้อในเทิร์นเดียว"),
        en: format!("🤖 `!auto` — {count} next step(s) go out as one turn")
    )
}

/// The one reminder goes out.
pub fn reminding() -> String {
    t!(
        th: "🤖 `!auto` — ไม่มี follow-up กลับมา: ถามโมเดลอีกรอบพร้อมรูปแบบที่ถูก",
        en: "🤖 `!auto` — no follow-up came back: asking the model once with the exact shape"
    )
    .to_owned()
}

/// The chain stopped; `line` names why.
pub fn stopped(why: Stop) -> String {
    let reason = match why {
        Stop::OnlyForbidden => t!(
            th: "เหลือแต่ commit/merge/push/PR/เทสต์/coverage — ให้ owner กดเอง",
            en: "only commit/merge/push/PR/test/coverage steps are left — the card is the owner's"
        )
        .to_owned(),
        Stop::OwnerOnly => t!(
            th: "เหลือแต่ขั้นที่ owner ต้องทำเอง (ยืนยัน/เลือก, คู่ถ้า-คง-หรือ-ย้อน, commit/เทสต์) — ให้ owner กดเอง",
            en: "only steps the owner must take are left (confirm/choose, a keep-or-revert pair, commit/test) — the card is the owner's"
        )
        .to_owned(),
        Stop::Repeats => t!(
            th: "ทุก follow-up เคยคิวไปแล้วในรอบนี้ — ไม่มีงานใหม่ ตรวจงานแล้วพิมพ์ในเธรดเพื่อเริ่มรอบใหม่",
            en: "every follow-up was already queued in this run — nothing new; review, then write in the thread to start a new run"
        )
        .to_owned(),
        Stop::Nothing => t!(
            th: "โมเดลไม่มีขั้นต่อไปแล้ว",
            en: "the model has nothing left to suggest"
        )
        .to_owned(),
        Stop::Paused => t!(
            th: "พักไว้ — turn นี้ error หรือมีคำถาม/gate รอ owner ตอบ; จะเดินต่อหลัง turn ถัดไปของ owner",
            en: "paused — this turn failed or a question/gate waits on the owner; it goes on after the owner's next turn"
        )
        .to_owned(),
        Stop::Cap(turns) => t!(
            th: format!("ครบ {turns} turn อัตโนมัติแล้ว (`auto_chip_max_turns`) — ตรวจงานแล้วพิมพ์ในเธรดเพื่อเริ่มรอบใหม่"),
            en: format!("it ran {turns} automatic turns (`auto_chip_max_turns`) — review, then write in the thread to start a new run")
        ),
        Stop::Time(hours) => t!(
            th: format!("ครบ {hours} ชม. แล้ว (`auto_chip_max_hours`) — ตรวจงานแล้วพิมพ์ในเธรดเพื่อเริ่มรอบใหม่"),
            en: format!("it ran for {hours} h (`auto_chip_max_hours`) — review, then write in the thread to start a new run")
        ),
        Stop::Store => t!(
            th: "เก็บสถานะลง bot.db ไม่ได้ — หยุดก่อนจะวนถามซ้ำ ดู log `auto-chip: reminder flag not stored`",
            en: "its state could not be stored in bot.db — stopped before it loops; see the log `auto-chip: reminder flag not stored`"
        )
        .to_owned(),
    };
    let icon = if why == Stop::Paused { "⏸" } else { "⏹" };
    format!("{icon} `!auto` — {reason}")
}
