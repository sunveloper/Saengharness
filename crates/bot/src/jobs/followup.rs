//! Pure follow-up rules: when a finished answer gets an auto follow-up, its delay, the card
//! text, and when the owner must answer first. Doc: docs/jobs.md "Follow-up chain".

use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{ActionRow, ButtonStyle};

use crate::live_progress::format_elapsed;
use crate::t;

/// Rounds a chain runs before it stops (`FOLLOWUP_MAX_ATTEMPTS`).
pub const FOLLOWUP_MAX: u32 = 3;
/// Delay of round 1; each later round doubles it.
pub const FOLLOWUP_BASE: Duration = Duration::from_secs(120);
/// Custom id prefix of the card buttons: `<prefix>check:<round>` / `<prefix>cancel:<round>`.
pub const AUTOFOLLOW_PREFIX: &str = "saengharness:autofollow:";
pub const NUDGE: &str = "Check the status of the pending job. If it's not done yet, briefly say what it's still waiting on. If it's done, summarize the result clearly.";
pub const REPORT_WHEN_READY: &str = "You said you would report the result when it was ready. Check it now: if it is done, summarize the result; if not, say in one line what it is still waiting on.";
pub const NOT_WORKING_YET: &str = "Your last attempt did not work yet. Find out why, try the next approach, and report what changed.";
pub const GO_AHEAD: &str =
    "Yes, go ahead with what you proposed. Continue the task from where you stopped.";
pub fn chain_done() -> &'static str {
    t!(
        th: "⏹ หยุดเช็กอัตโนมัติ — ครบ 3 รอบแล้ว พิมพ์ถามเองเมื่อพร้อม",
        en: "⏹ Auto check stopped — 3 rounds done; ask again yourself when ready"
    )
}
pub fn skip_running() -> &'static str {
    t!(
        th: "ℹ️ มีงานกำลังรันอยู่แล้ว — ข้าม auto follow-up",
        en: "ℹ️ A job is already running — auto follow-up skipped"
    )
}
pub fn thread_closed() -> &'static str {
    t!(
        th: "🛑 thread ปิดแล้ว — ยกเลิก auto follow-up",
        en: "🛑 Thread closed — auto follow-up cancelled"
    )
}
pub fn replaced() -> &'static str {
    t!(th: "แทนที่ด้วยรอบใหม่", en: "Replaced by a new round")
}
pub fn cancelled() -> &'static str {
    t!(th: "ยกเลิกแล้ว", en: "Cancelled")
}
pub fn by_user() -> &'static str {
    t!(th: "ยกเลิกโดยผู้ใช้", en: "Cancelled by the user")
}
pub fn continue_paused() -> &'static str {
    t!(
        th: "⏸ `!continue` หยุดแล้ว — รอ owner ตอบคำถามก่อน",
        en: "⏸ `!continue` paused — waiting for the owner to answer first"
    )
}
pub fn continue_error() -> &'static str {
    t!(
        th: "⏹ `!continue` ยกเลิกแล้ว — งานล่าสุด error",
        en: "⏹ `!continue` cancelled — the last job errored"
    )
}

const KEYWORDS: [(&str, &str); 3] = [
    // lang-ok: keyword rules match the MODEL's reply text (Thai phrases), never Discord text
    ("จะรายงานผลเมื่อ", REPORT_WHEN_READY),
    // lang-ok: matches the MODEL's reply text, never Discord text
    ("ยังไม่ได้ผล", NOT_WORKING_YET),
    // lang-ok: matches the MODEL's reply text, never Discord text
    ("เอาต่อไหม", GO_AHEAD),
];

static WAITING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        // lang-ok: regex over the MODEL's reply text, never Discord text
        r"(?i)(?:รอผล|กำลังทดสอบ|ให้รอ|รอสักครู่|รออีกหน่อย|รอแป๊บ|รอสัก|ยังไม่เสร็จ|please\s+wait|wait\s+(?:for|a\s+bit|a\s+moment)|i(?:'?ll|\s+will)\s+(?:check\s+back|wait)|check\s+back|(?:still\s+)?(?:running|in\s+progress)|tests?\s+(?:are\s+)?(?:still\s+)?running|coming\s+back\s+(?:with|when)|let\s+me\s+know\s+when)",
    )
    .expect("waiting regex")
});
static QUESTION_END: LazyLock<Regex> =
    // lang-ok: regex over the MODEL's reply text, never Discord text
    LazyLock::new(|| Regex::new(r"(?:[?？]|ไหม|มั้ย|หรือไม่|หรือเปล่า)$").expect("question regex"));
static OPTION_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*\(?[A-Ea-e][).:]\s").expect("option regex"));
static ASKS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        // lang-ok: regex over the MODEL's reply text, never Discord text
        r"(?i)\b(?:which|should i|do you want|would you like|prefer|let me know)\b|เลือก|ต้องการให้",
    )
    .expect("ask regex")
});

/// The prompt an answer's follow-up sends: a keyword rule first, then the waiting nudge.
pub fn resolve_followup_prompt(result: &str) -> Option<&'static str> {
    if result.trim().is_empty() {
        return None;
    }
    KEYWORDS
        .iter()
        .find(|(word, _)| result.contains(word))
        .map(|(_, prompt)| *prompt)
        .or_else(|| WAITING.is_match(result).then_some(NUDGE))
}

/// Last 800 chars, `*` / `_` stripped, trimmed.
fn ask_tail(result: &str) -> String {
    let chars: Vec<char> = result.chars().collect();
    let start = chars.len().saturating_sub(800);
    chars[start..]
        .iter()
        .filter(|c| !matches!(c, '*' | '_'))
        .collect::<String>()
        .trim()
        .to_owned()
}

/// The answer ends on lettered options (two or more `A)` / `(b)` / `c.` lines).
pub fn offers_options(result: &str) -> bool {
    OPTION_LINE.find_iter(&ask_tail(result)).count() >= 2
}

/// The answer waits on the owner: a closing question, options, or an ask in its last 2 lines.
pub fn asks_owner(result: &str) -> bool {
    let tail = ask_tail(result);
    let lines: Vec<&str> = tail
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let Some(last) = lines.last() else {
        return false;
    };
    QUESTION_END.is_match(last)
        || offers_options(result)
        || lines.iter().rev().take(2).any(|l| ASKS.is_match(l))
}

/// The text the follow-up rules read: none while a question is out (an `ask_user` event, an
/// open owner gate, lettered options), so a keyword rule never answers the owner's question.
pub fn followup_source(result: &str, asked: bool, gate_open: bool) -> &str {
    if asked || gate_open || offers_options(result) {
        ""
    } else {
        result
    }
}

/// `!continue` stops here: an open gate or a reply that asks the owner.
pub fn owner_must_answer(result: &str, gate_open: bool) -> bool {
    gate_open || asks_owner(result)
}

/// Wait before round `attempt` (1-based): 120s, 240s, 480s.
pub fn followup_delay(attempt: u32) -> Duration {
    FOLLOWUP_BASE * 2u32.pow(attempt.saturating_sub(1))
}

/// The round after `completed` rounds; `None` once [`FOLLOWUP_MAX`] ran.
pub fn next_attempt(completed: u32) -> Option<u32> {
    let next = completed + 1;
    (next <= FOLLOWUP_MAX).then_some(next)
}

pub fn card_status(attempt: u32, remaining_s: f64) -> String {
    let left = format_elapsed(remaining_s);
    t!(
        th: format!(
            "พบสัญญาณว่างานยังรอผล\nจะเช็กอัตโนมัติใน **{left}** (รอบ {attempt}/{FOLLOWUP_MAX})\nกดปุ่มเช็กเลย หรือยกเลิก"
        ),
        en: format!(
            "The job looks like it is still waiting on a result\nAuto check in **{left}** (round {attempt}/{FOLLOWUP_MAX})\nPress the button to check now, or cancel"
        )
    )
}

pub fn card_text(status: &str) -> String {
    format!("### 🔄 Auto follow-up\n{status}")
}

/// The note a card shows once its round fires: by click or by timer.
pub fn checking_note(attempt: u32, clicked: bool) -> String {
    let how = if clicked {
        t!(th: "กดเช็กผล", en: "Check pressed")
    } else {
        t!(th: "หมดเวลานับถอยหลัง", en: "Countdown ended")
    };
    t!(
        th: format!("⏳ {how} — กำลังเช็ก… (รอบ {attempt}/{FOLLOWUP_MAX})"),
        en: format!("⏳ {how} — checking… (round {attempt}/{FOLLOWUP_MAX})")
    )
}

fn button(id: String, label: &str, emoji: &str, style: ButtonStyle, disabled: bool) -> Component {
    crate::components::button(id, label, Some(emoji), style, disabled)
}

/// เช็กผล / ยกเลิก for round `attempt`.
pub fn card_buttons(attempt: u32, disabled: bool) -> Vec<Component> {
    vec![Component::ActionRow(ActionRow {
        id: None,
        components: vec![
            button(
                format!("{AUTOFOLLOW_PREFIX}check:{attempt}"),
                t!(th: "เช็กผล", en: "Check"),
                "🔄",
                ButtonStyle::Primary,
                disabled,
            ),
            button(
                format!("{AUTOFOLLOW_PREFIX}cancel:{attempt}"),
                t!(th: "ยกเลิก", en: "Cancel"),
                "🛑",
                ButtonStyle::Secondary,
                disabled,
            ),
        ],
    })]
}

/// A card button's action: `(check, round)`; `None` for any other custom id.
pub fn parse_click(custom_id: &str) -> Option<(bool, u32)> {
    let rest = custom_id.strip_prefix(AUTOFOLLOW_PREFIX)?;
    let (action, round) = rest.split_once(':')?;
    let check = match action {
        "check" => true,
        "cancel" => false,
        _ => return None,
    };
    // silent-ok: user callback text: non-numeric round yields None, caller ignores the click
    Some((check, round.parse().ok()?))
}
