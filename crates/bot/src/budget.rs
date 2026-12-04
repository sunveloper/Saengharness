//! Per-thread token cap: park a thread at its cap, never kill it.
//!
//! `Backends::run` asks [`Budget::check`] before dispatching and [`Budget::account`] after. The
//! unit is billed tokens (input + output + cache writes; cache reads free): claude bills its
//! `result` usage, the harness its peak input + total output, agy reports nothing and adds
//! nothing. At the cap the refusal carries a `kind: "budget"` `SAENGHARNESS_GATE` line; the job
//! consumer's marker pass opens the gate and posts its card; [`GateStore::resolve`] hands the
//! answer back to [`Budget::on_gate_answer`]: raise = one more cap's worth, stop = the next call
//! is refused once without a new gate. The tally is keyed by the id's 12-digit suffix
//! ([`thread_key`]). See `docs/budget.md`.

use common::config::keys::{self, IntKey};
use common::store::Db;
use std::sync::Arc;

use common::config::Settings;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::gate::{Gate, GateStore, MARKER};
use crate::harness::Usage;
use crate::t;

pub const SCHEMA: &str = "CREATE TABLE budget (
    thread_key TEXT PRIMARY KEY,
    used INTEGER NOT NULL DEFAULT 0,
    raises INTEGER NOT NULL DEFAULT 0,
    stopped INTEGER NOT NULL DEFAULT 0
);";
/// The base cap in billed tokens per thread; 0 = off.
pub const CAP_KEY: IntKey = keys::SAENGHARNESS_THREAD_TOKEN_CAP;
pub const KIND: &str = "budget";
/// Carried by every refusal, after the `⚠️` error prefix: how the caller tells a budget refusal
/// from any other error ([`is_budget_refusal`]).
pub const REFUSAL_TAG: &str = "🪙 token cap";
// lang-ok: the Thai arm of the option label, also matched against a stored gate answer
const RAISE_TH: &str = "เพิ่ม cap อีก 1 เท่า แล้วทำต่อ";
const RAISE_EN: &str = "Raise the cap by 1x and continue";
// lang-ok: the Thai arm of the option label, also matched against a stored gate answer
const STOP_TH: &str = "หยุด thread นี้ไว้ก่อน";
const STOP_EN: &str = "Stop this thread for now";

/// The raise option of the gate card (the current display language).
pub fn raise_option() -> &'static str {
    t!(th: RAISE_TH, en: RAISE_EN)
}

/// The stop option of the gate card (the current display language).
pub fn stop_option() -> &'static str {
    t!(th: STOP_TH, en: STOP_EN)
}
/// Synthetic (non-Discord) channel ids start here.
pub const SUB_CHANNEL_BASE: u64 = 8_000_000_000_000_000_000;
const SUFFIX: u64 = 1_000_000_000_000;
/// Usage fields that are billed; cache reads are not.
const BILLED_FIELDS: [&str; 6] = [
    "input_tokens",
    "output_tokens",
    "cache_creation_input_tokens",
    "inputTokens",
    "outputTokens",
    "cacheWriteTokens",
];

/// The tally key: the id's last 12 digits. ponytail: two threads with the same last 12
/// snowflake digits share a tally; snowflake low bits are per-ms counters.
pub fn thread_key(channel_id: u64) -> String {
    (channel_id % SUFFIX).to_string()
}

/// A budget refusal: an `⚠️` error result whose first line holds [`REFUSAL_TAG`].
pub fn is_budget_refusal(text: &str) -> bool {
    text.starts_with("⚠️")
        && text
            .lines()
            .next()
            // silent-ok: Option line; empty text has no first line
            .unwrap_or_default()
            .contains(REFUSAL_TAG)
}

/// Billed tokens of a CLI usage object (claude `result.usage`); not an object = 0.
pub fn billed_tokens(usage: &Value) -> i64 {
    BILLED_FIELDS
        .iter()
        .filter_map(|f| usage.get(f).and_then(Value::as_f64))
        .map(|n| n as i64)
        .sum()
}

/// Billed tokens of a harness run: the peak single-call input + every call's output.
pub fn harness_billed(usage: &Usage) -> i64 {
    (usage.peak_input + usage.output) as i64
}

/// `SAENGHARNESS_THREAD_TOKEN_CAP`, default 0 (off), floored at 0.
pub fn cap_setting(settings: &Settings) -> i64 {
    settings.int(CAP_KEY, 0, i64::MAX)
}

/// `1234567` as `1,234,567`.
fn grouped(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

fn gate_line(spent: i64, cap: i64) -> String {
    let payload = json!({
        "question": t!(
            th: format!(
                "thread นี้ใช้ billed tokens ไป {} ถึง cap {} แล้ว — เพิ่ม cap หรือหยุด?",
                grouped(spent),
                grouped(cap)
            ),
            en: format!(
                "This thread has used {} billed tokens, reaching the cap of {} — raise the cap or stop?",
                grouped(spent),
                grouped(cap)
            )
        ),
        "options": [raise_option(), stop_option()],
        "resume_when": t!(
            th: "เพิ่ม cap แล้วส่งงานเดิมต่อ",
            en: "Raise the cap and the original task continues"
        ),
        "kind": KIND,
    });
    format!("{MARKER} {payload}")
}

#[derive(Default)]
struct Entry {
    used: i64,
    raises: i64,
    stopped: bool,
}

/// The `budget` table plus the configured base cap. A failing DB logs a WARN and reads as an
/// empty tally (the turn runs).
pub struct Budget {
    db: Db,
    cap: i64,
}

impl Budget {
    /// `conn` must carry [`crate::MIGRATIONS`]; `cap` <= 0 = off.
    pub fn new(conn: Connection, cap: i64) -> Self {
        Self {
            db: Db::new(conn),
            cap: cap.max(0),
        }
    }

    /// [`Self::new`] with the cap from `SAENGHARNESS_THREAD_TOKEN_CAP`.
    pub fn from_settings(conn: Connection, settings: &Settings) -> Self {
        let budget = Self::new(conn, cap_setting(settings));
        tracing::info!(cap = budget.cap, "budget: ready");
        budget
    }

    /// The configured base cap; 0 = off.
    pub fn cap(&self) -> i64 {
        self.cap
    }

    fn entry(&self, channel_id: u64) -> Entry {
        let key = thread_key(channel_id);
        let row = self
            .db
            .conn()
            .query_row(
                "SELECT used, raises, stopped FROM budget WHERE thread_key = ?1",
                params![key],
                |r| {
                    Ok(Entry {
                        used: r.get(0)?,
                        raises: r.get(1)?,
                        stopped: r.get::<_, i64>(2)? != 0,
                    })
                },
            )
            .optional();
        match row {
            Ok(entry) => entry.unwrap_or_default(),
            Err(error) => {
                tracing::warn!(channel = channel_id, %error, "budget: read failed");
                Entry::default()
            }
        }
    }

    /// Upsert the thread's row, then apply `set` (a `SET` clause binding `?2` = `arg`).
    fn update(&self, channel_id: u64, set: &str, arg: i64) {
        let key = thread_key(channel_id);
        let conn = self.db.conn();
        let done = conn
            .execute(
                "INSERT INTO budget (thread_key) VALUES (?1) ON CONFLICT(thread_key) DO NOTHING",
                params![key],
            )
            .and_then(|_| {
                conn.execute(
                    &format!("UPDATE budget SET {set} WHERE thread_key = ?1"),
                    params![key, arg],
                )
            });
        if let Err(error) = done {
            tracing::warn!(channel = channel_id, %error, "budget: tally not saved");
        }
    }

    /// Billed tokens the thread spent so far.
    pub fn used(&self, channel_id: u64) -> i64 {
        self.entry(channel_id).used
    }

    /// This thread's cap: base × (1 + raises); 0 = off.
    pub fn cap_for(&self, channel_id: u64) -> i64 {
        if self.cap <= 0 {
            return 0;
        }
        self.cap.saturating_mul(1 + self.entry(channel_id).raises)
    }

    /// Add the billed tokens one call reported; cap off or nothing reported adds nothing.
    pub fn account(&self, channel_id: u64, billed: i64) {
        if self.cap <= 0 || billed <= 0 {
            return;
        }
        self.update(channel_id, "used = used + ?2", billed);
        tracing::info!(
            channel = channel_id,
            thread = %thread_key(channel_id),
            billed,
            used = self.used(channel_id),
            "budget: accounted"
        );
    }

    /// `None` = the call may run; otherwise the refusal to return instead of dispatching.
    pub fn check(&self, channel_id: u64) -> Option<String> {
        let cap = self.cap_for(channel_id);
        if cap <= 0 {
            return None;
        }
        let entry = self.entry(channel_id);
        let spent = entry.used;
        if spent < cap {
            return None;
        }
        if entry.stopped {
            self.update(channel_id, "stopped = ?2", 0);
            tracing::info!(
                channel = channel_id,
                spent,
                cap,
                outcome = "stopped",
                "budget: run refused"
            );
            return Some(t!(
                th: format!(
                    "⚠️ {REFUSAL_TAG}: หยุด thread นี้ไว้ตามที่สั่ง ({} / {} billed tokens) — ข้อความถัดไปจะถามเรื่อง cap อีกครั้ง",
                    grouped(spent),
                    grouped(cap)
                ),
                en: format!(
                    "⚠️ {REFUSAL_TAG}: this thread is stopped as ordered ({} / {} billed tokens) — the next message asks about the cap again",
                    grouped(spent),
                    grouped(cap)
                )
            ));
        }
        tracing::info!(
            channel = channel_id,
            spent,
            cap,
            outcome = "gate",
            "budget: run refused"
        );
        Some(t!(
            th: format!(
                "⚠️ {REFUSAL_TAG}: thread นี้ใช้ไป {} / {} billed tokens — ยังไม่ได้ส่งงานให้ backend\n{}",
                grouped(spent),
                grouped(cap),
                gate_line(spent, cap)
            ),
            en: format!(
                "⚠️ {REFUSAL_TAG}: this thread has used {} / {} billed tokens — nothing was sent to the backend\n{}",
                grouped(spent),
                grouped(cap),
                gate_line(spent, cap)
            )
        ))
    }

    /// Apply the owner's answer to a `kind: "budget"` gate; other kinds are ignored. A button
    /// sends the option text; a typed reply may be just its letter.
    pub fn on_gate_answer(&self, gate: &Gate) {
        if gate.kind != KIND {
            return;
        }
        let mut picked = gate
            .answer
            .as_deref()
            // silent-ok: Option answer; an unanswered gate reads as empty
            .unwrap_or_default()
            .trim()
            .to_string();
        let mut chars = picked.chars();
        if let (Some(c), None) = (chars.next(), chars.next())
            && c.is_ascii_alphabetic()
            && let Some(option) = gate
                .options
                .get((c.to_ascii_uppercase() as u8 - b'A') as usize)
        {
            picked = option.clone();
        }
        let channel = gate.channel_id;
        // Either language: the card may have been posted before a language switch.
        if picked == RAISE_TH || picked == RAISE_EN {
            self.update(channel, "raises = raises + ?2, stopped = 0", 1);
            tracing::info!(channel, gate = %gate.id, cap = self.cap_for(channel), "budget: cap raised");
        } else if picked == STOP_TH || picked == STOP_EN {
            self.update(channel, "stopped = ?2", 1);
            tracing::info!(channel, gate = %gate.id, "budget: thread stopped");
        } else {
            tracing::warn!(channel, gate = %gate.id, answer = %picked, "budget: answer not an option");
        }
    }

    /// Route `gates`' resolved `kind: "budget"` answers to [`Self::on_gate_answer`].
    pub fn attach(self: &Arc<Self>, gates: &GateStore) {
        let me = self.clone();
        gates.set_answer_hook(Arc::new(move |gate: &Gate| me.on_gate_answer(gate)));
    }
}
