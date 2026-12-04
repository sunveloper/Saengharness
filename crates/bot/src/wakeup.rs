//! `schedule_wakeup` (Claude Code `ScheduleWakeup`): a harness turn asks to be woken in N
//! seconds with a prompt; the bot stores a one-shot `scheduled_tasks` row (`once = 1`) for the
//! turn's thread that waits for the owner's ✅ on the [`card`] posted after the turn (owner
//! 2026-11-09); only then the scheduler fires it as a normal job, then deletes it. ❌ or
//! `!wakeup cancel w<id>` stops it, and the owner's next message in that thread carries a
//! [`notes_block`] to the model (no extra turn). docs/harness.md#schedule_wakeup, docs/lounge.md.
//! The harness runs the tool in-process over bot.db (`src/harness_builtins.rs`); the bot hands it
//! [`harness_env`] per turn.

use std::path::Path;

use serde_json::{Value, json};
use twilight_model::channel::message::component::{ActionRow, Button, ButtonStyle};
use twilight_model::channel::message::{Component, EmojiReactionType};

use crate::cards::PREFIX;
use crate::lounge::{
    Lounge, TASK_MIN_INTERVAL_SECONDS, Task, WAKE_ARMED, WAKE_CANCELLED, WAKE_EXPIRED,
    WAKE_REJECTED, now,
};
use crate::out::Message;

pub const DB_ENV: &str = "SAENGHARNESS_WAKEUP_DB";
pub const CHANNEL_ENV: &str = "SAENGHARNESS_WAKEUP_CHANNEL";
pub const TOOL: &str = "schedule_wakeup";
/// The confirm card's custom id kind: `saengharness:wakeup:<ok|no>:<task id>`.
pub const KIND: &str = "wakeup";
/// The command that lists and cancels wakeups.
pub const COMMAND: &str = "!wakeup";
/// Harness stderr line `SAENGHARNESS_WAKEUP {taskId, runsAt, reason, prompt}` per scheduled wakeup;
/// the bot turns the last one into the reply's ⏰ notice ([`notice`]) and the confirm [`card`].
pub const MARK: &str = "SAENGHARNESS_WAKEUP ";
/// Prompt chars the notice shows when the call gave no `reason`.
const NOTICE_PROMPT_CHARS: usize = 200;
/// Longest delay: one week.
pub const MAX_DELAY_SECONDS: i64 = 7 * 24 * 60 * 60;
/// The scheduler ticks every 30 s, so a wakeup lands up to that late.
const TICK_NOTE: &str = "The scheduler checks every 30 seconds, so it may run up to 30 s late.";

/// The turn's env: the bot DB and the thread. `None` db = no scheduler this boot.
pub fn harness_env(db: Option<&Path>, channel_id: u64) -> Vec<(String, String)> {
    match db {
        Some(db) if channel_id > 0 => vec![
            (DB_ENV.into(), db.to_string_lossy().into_owned()),
            (CHANNEL_ENV.into(), channel_id.to_string()),
        ],
        _ => Vec::new(),
    }
}

/// The tool schema the harness offers.
pub fn schema() -> (String, String, Value) {
    (
        TOOL.into(),
        format!(
            "Schedule this thread to wake you up later: after delay_seconds ({TASK_MIN_INTERVAL_SECONDS} to {MAX_DELAY_SECONDS}) the bot runs `prompt` as a new turn in this same conversation, as if the user sent it. The user must confirm every wakeup on a card first; an unconfirmed wakeup never runs, and if the user rejects or later cancels it you are told in their next message. Use it only when the user asked you to check back later, or something you already started (a deploy, a CI run, a long background job) is still running when this turn ends and its outcome must be reported. A background task or sub-agent of this turn (run_in_background) is killed when the turn ends, so a wakeup cannot check on it: wait for it with task_output in this turn instead. Never schedule a wakeup to wait for the user: the user's next message, a gate card answer or an ask you raised resumes this thread by itself, so a wakeup that only re-checks for it burns one turn and its notice. When unsure, do not schedule. One pending wakeup per thread: a new call replaces the old one. {TICK_NOTE}"
        ),
        json!({
            "type": "object",
            "properties": {
                "delay_seconds": {"type": "integer", "minimum": TASK_MIN_INTERVAL_SECONDS, "maximum": MAX_DELAY_SECONDS, "description": "Seconds from now."},
                "prompt": {"type": "string", "minLength": 1, "description": "What the future turn should do, written to yourself with enough context to act alone (that turn sees this conversation's history too)."},
                "reason": {"type": "string", "description": "One line on why, for the log."}
            },
            "required": ["delay_seconds", "prompt"],
            "additionalProperties": false
        }),
    )
}

/// One call over `env` (the bot's [`harness_env`]); the model-visible JSON. Errors are
/// results (`errorMessage`), never a crash.
pub fn call(input: &Value, env: &dyn Fn(&str) -> Option<String>, at: f64) -> Value {
    let fail = |m: String| json!({"errorMessage": m});
    let Some(db) = env(DB_ENV).filter(|d| !d.trim().is_empty()) else {
        return fail("schedule_wakeup is not available in this turn (no scheduler)".into());
    };
    let Some(channel) = env(CHANNEL_ENV).and_then(|c| c.trim().parse::<i64>().ok()) else {
        return fail("schedule_wakeup is not available in this turn (no thread)".into());
    };
    let Some(delay) = input
        .get("delay_seconds")
        .and_then(|d| d.as_i64().or_else(|| d.as_f64().map(|f| f.round() as i64)))
    else {
        return fail("delay_seconds must be an integer".into());
    };
    if !(TASK_MIN_INTERVAL_SECONDS..=MAX_DELAY_SECONDS).contains(&delay) {
        return fail(format!(
            "delay_seconds must be between {TASK_MIN_INTERVAL_SECONDS} and {MAX_DELAY_SECONDS}"
        ));
    }
    let prompt = input
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default(); // silent-ok: missing prompt is the error below
    if prompt.is_empty() {
        return fail("prompt is required".into());
    }
    let store = match Lounge::open(Path::new(&db)) {
        Ok(store) => store,
        Err(e) => return fail(format!("scheduler store unavailable: {e}")),
    };
    match store.create_wakeup(channel, prompt, delay, at) {
        Ok(task) => json!({
            "taskId": task.id,
            "runsAt": task.next_run_at,
            "inSeconds": delay,
            "message": format!("Wakeup w{} requested for {delay} s from now. It runs only after the user confirms it on the card the bot posts after this turn; it replaces this thread's earlier wakeup once confirmed. Tell the user it awaits their confirmation. {TICK_NOTE}", task.id),
        }),
        Err(e) => fail(format!("scheduler store failed: {e}")),
    }
}

/// The [`MARK`] line for one call: `None` when it scheduled nothing (an `errorMessage` result).
pub fn marker(input: &Value, out: &Value) -> Option<String> {
    let runs_at = out.get("runsAt").and_then(Value::as_f64)?;
    let text = |k| input.get(k).and_then(Value::as_str).map_or("", str::trim);
    Some(format!(
        "{MARK}{}",
        json!({"taskId": out.get("taskId"), "runsAt": runs_at, "reason": text("reason"), "prompt": text("prompt")})
    ))
}

/// The turn's last [`MARK`] line (a newer wakeup replaces the older): `(task id, runsAt,
/// why)`, why = the reason, else the prompt's head. `None` = none set or a broken line.
pub fn last_marker(stderr: &str) -> Option<(i64, f64, String)> {
    let line = stderr
        .lines()
        .rev()
        .find_map(|l| l.trim().strip_prefix(MARK))?;
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        tracing::warn!(line = %crate::log_preview(line), "wakeup: bad marker");
        return None;
    };
    let runs_at = v.get("runsAt").and_then(Value::as_f64)?;
    let id = v.get("taskId").and_then(Value::as_i64).unwrap_or_default(); // silent-ok: an old marker has no id: no card
    let text = |k| v.get(k).and_then(Value::as_str).unwrap_or_default(); // silent-ok: a missing field reads empty
    let why = match text("reason") {
        "" => text("prompt").chars().take(NOTICE_PROMPT_CHARS).collect(),
        reason => reason.to_string(),
    };
    Some((id, runs_at, why))
}

/// The reply notice for the turn's last [`MARK`] line: local run time, span from `now`, why, and
/// that it waits for the owner's ✅. `None` = none set.
pub fn notice(stderr: &str, now: f64) -> Option<String> {
    let (_, runs_at, why) = last_marker(stderr)?;
    let at = crate::live_progress::clock(runs_at);
    let span = crate::live_progress::span(runs_at - now);
    Some(crate::t!(
        th: format!("⏰ ขอตั้ง wakeup — รันตอน {at} (อีก {span}) หลังคุณกด ✅ บนการ์ดเท่านั้น: {why}"),
        en: format!("⏰ Wakeup requested — runs at {at} (in {span}) only after you press ✅ on the card: {why}"),
    ))
}

/// The short id the owner types: `w<task id>`.
pub fn short_id(id: i64) -> String {
    format!("w{id}")
}

/// `w7` / `W7` / `7` -> 7.
pub fn parse_id(text: &str) -> Option<i64> {
    let t = text.trim();
    let t = t.strip_prefix(['w', 'W']).unwrap_or(t);
    t.parse().ok().filter(|id: &i64| *id > 0) // silent-ok: not an id = None, the caller says so
}

fn custom_id(action: &str, id: i64) -> String {
    format!("{PREFIX}{KIND}:{action}:{id}")
}

/// `saengharness:wakeup:ok:7` -> `(true, 7)`, `:no:7` -> `(false, 7)`, else `None`.
pub fn click_action(custom_id: &str) -> Option<(bool, i64)> {
    let rest = custom_id.strip_prefix(PREFIX)?.strip_prefix(KIND)?;
    let (ok, id) = match rest.strip_prefix(":ok:") {
        Some(id) => (true, id),
        None => (false, rest.strip_prefix(":no:")?),
    };
    // silent-ok: a non-numeric id is not our click; the router logs the skip
    Some((ok, id.parse().ok()?))
}

fn head(prompt: &str) -> String {
    common::text::clip_chars(prompt, NOTICE_PROMPT_CHARS).to_owned()
}

/// The confirm card for an unconfirmed wakeup: when, what, ✅ arm / ❌ reject.
pub fn card(task: &Task, why: &str, now: f64) -> Message {
    let at = crate::live_progress::clock(task.next_run_at);
    let span = crate::live_progress::span(task.next_run_at - now);
    let id = short_id(task.id);
    let why = if why.trim().is_empty() {
        head(&task.prompt)
    } else {
        why.trim().to_owned()
    };
    let text = crate::t!(
        th: format!("⏰ **agent ขอตั้ง wakeup `{id}`** — รันตอน {at} (อีก {span})\n> {why}\nต้องกด ✅ ก่อนถึงจะรัน · ไม่กดก่อนถึงเวลา = ไม่รัน"),
        en: format!("⏰ **The agent asks for wakeup `{id}`** — runs at {at} (in {span})\n> {why}\nRuns only after ✅ · not confirmed by then = never runs"),
    );
    Message {
        content: text,
        components: vec![Component::ActionRow(ActionRow {
            id: None,
            components: [
                (
                    "ok",
                    "✅",
                    crate::t!(th: "ยืนยัน", en: "Confirm"),
                    ButtonStyle::Success,
                ),
                (
                    "no",
                    "❌",
                    crate::t!(th: "ไม่ตั้ง", en: "Reject"),
                    ButtonStyle::Danger,
                ),
            ]
            .into_iter()
            .map(|(action, emoji, label, style)| {
                Component::Button(Button {
                    id: None,
                    custom_id: Some(custom_id(action, task.id)),
                    disabled: false,
                    emoji: Some(EmojiReactionType::Unicode {
                        name: emoji.to_owned(),
                    }),
                    label: Some(label.to_owned()),
                    style,
                    url: None,
                    sku_id: None,
                })
            })
            .collect(),
        })],
        ..Message::default()
    }
}

/// The card text after a click: what happened, and for an armed one how to cancel it.
pub fn answered_text(task: Option<&Task>, armed: bool, id: i64) -> String {
    let sid = short_id(id);
    match (task, armed) {
        (Some(task), true) => {
            let at = crate::live_progress::clock(task.next_run_at);
            crate::t!(
                th: format!("⏰ ตั้ง wakeup `{sid}` แล้ว — รันตอน {at}: {}\nยกเลิกได้ตลอดด้วย `{COMMAND} cancel {sid}` · ดูทั้งหมด `{COMMAND}`", head(&task.prompt)),
                en: format!("⏰ Wakeup `{sid}` set — runs at {at}: {}\nCancel any time with `{COMMAND} cancel {sid}` · list all with `{COMMAND}`", head(&task.prompt)),
            )
        }
        (Some(task), false) => crate::t!(
            th: format!("⏰ ไม่ตั้ง wakeup `{sid}`: {} — agent จะรู้ตอนคุณส่งข้อความถัดไปในเธรดนี้", head(&task.prompt)),
            en: format!("⏰ Wakeup `{sid}` rejected: {} — the agent learns it with your next message in this thread", head(&task.prompt)),
        ),
        (None, _) => crate::t!(
            th: format!("⏰ wakeup `{sid}` ไม่รออยู่แล้ว (ตอบไปแล้ว ยกเลิก หรือเลยเวลา)"),
            en: format!("⏰ Wakeup `{sid}` is no longer waiting (answered, cancelled or past its time)"),
        ),
    }
}

/// `!wakeup` in a thread: its live wakeups and how to cancel; none = says so.
pub fn list_text(tasks: &[Task], now: f64) -> String {
    if tasks.is_empty() {
        return crate::t!(th: "⏰ ไม่มี wakeup ค้างในเธรดนี้", en: "⏰ No pending wakeup in this thread").to_owned();
    }
    let mut lines = vec![
        crate::t!(th: "⏰ **wakeup ของเธรดนี้**", en: "⏰ **This thread's wakeups**").to_owned(),
    ];
    for task in tasks {
        let at = crate::live_progress::clock(task.next_run_at);
        let span = crate::live_progress::span(task.next_run_at - now);
        let state = if task.state == WAKE_ARMED {
            crate::t!(th: "ตั้งแล้ว", en: "set")
        } else {
            crate::t!(th: "รอ ✅", en: "awaiting ✅")
        };
        lines.push(format!(
            "- `{}` {state} · {at} ({span}) · {}",
            short_id(task.id),
            head(&task.prompt)
        ));
    }
    lines.push(crate::t!(
        th: format!("ยกเลิก: `{COMMAND} cancel w<id>`"),
        en: format!("Cancel: `{COMMAND} cancel w<id>`"),
    ));
    lines.join("\n")
}

/// The reply to `!wakeup cancel <id>`.
pub fn cancel_text(arg: &str, cancelled: Option<&Task>) -> String {
    match (parse_id(arg), cancelled) {
        (None, _) => crate::t!(
            th: format!("❌ ใช้ `{COMMAND} cancel w<id>` (ดู id ด้วย `{COMMAND}`)"),
            en: format!("❌ Use `{COMMAND} cancel w<id>` (see ids with `{COMMAND}`)"),
        ),
        (Some(id), None) => crate::t!(
            th: format!("❌ ไม่มี wakeup `{}` ค้างในเธรดนี้", short_id(id)),
            en: format!("❌ No pending wakeup `{}` in this thread", short_id(id)),
        ),
        (Some(id), Some(task)) => crate::t!(
            th: format!("⏰ ยกเลิก wakeup `{}` แล้ว: {} — agent จะรู้ตอนคุณส่งข้อความถัดไปในเธรดนี้", short_id(id), head(&task.prompt)),
            en: format!("⏰ Wakeup `{}` cancelled: {} — the agent learns it with your next message in this thread", short_id(id), head(&task.prompt)),
        ),
    }
}

/// The English block the owner's next message carries for the thread's stopped wakeups
/// (owner 2026-11-09, gate B: no extra turn); `None` = none.
pub fn notes_block(notes: &[Task]) -> Option<String> {
    if notes.is_empty() {
        return None;
    }
    let mut lines = vec!["[Wakeup update — the owner stopped wakeups you scheduled; do not reschedule them unless asked]".to_owned()];
    for note in notes {
        let what = match note.state {
            WAKE_REJECTED => "rejected on the confirm card",
            WAKE_CANCELLED => "cancelled by the owner",
            WAKE_EXPIRED => "not confirmed before its run time, so it never ran",
            _ => "stopped",
        };
        lines.push(format!(
            "- {}: {what}. Its prompt was: {}",
            short_id(note.id),
            head(&note.prompt)
        ));
    }
    Some(lines.join("\n"))
}

/// `text` with the thread's wakeup notes in front (taken: shown once); a store error keeps
/// `text` as it is (WARN).
pub fn with_notes(store: &Lounge, channel_id: i64, text: String) -> String {
    match store.take_wakeup_notes(channel_id) {
        Ok(notes) => match notes_block(&notes) {
            Some(block) => {
                tracing::info!(
                    channel = channel_id,
                    notes = notes.len(),
                    "wakeup: notes carried to the model"
                );
                format!("{block}\n\n{text}")
            }
            None => text,
        },
        Err(error) => {
            tracing::warn!(channel = channel_id, %error, outcome = "kept for the next message", "wakeup: notes not read");
            text
        }
    }
}

/// [`call`] at the current time.
pub fn call_now(input: &Value, env: &dyn Fn(&str) -> Option<String>) -> Value {
    call(input, env, now())
}
