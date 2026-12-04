//! The peak gate: during a provider's busy hours (`[provider_*] peak` / `peak_<day>`, M10.7) a
//! harness message on a profile of that provider waits for the owner's `!ok` before anything
//! reaches the backend. Doc: `docs/dispatch.md#peak-gate`.

use common::config::keys::{self, BoolKey};
use common::config::profiles::{Provider, Window};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Datelike, Timelike, Utc};
use tokio::sync::oneshot;

use crate::t;

/// `[anvil] peak_confirm`; default on.
pub const SETTING: BoolKey = keys::ANVIL_PEAK_CONFIRM;
pub const TIMEOUT: Duration = Duration::from_secs(120);
/// Replies that confirm, compared trimmed and lowercased.
pub const CONFIRM_WORDS: [&str; 1] = ["!ok"];
const ICT_OFFSET_H: i64 = 7;

pub type Now = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// `provider`'s windows on `now`'s Thai (UTC+7) weekday; empty without a peak key.
pub fn windows_today(provider: &Provider, now: DateTime<Utc>) -> &[Window] {
    let local = now + chrono::Duration::hours(ICT_OFFSET_H);
    let day = local.weekday().num_days_from_monday() as usize;
    provider.peak.as_ref().map_or(&[], |week| &week[day])
}

/// `now` falls in one of `provider`'s windows for today (ICT).
pub fn in_peak(provider: &Provider, now: DateTime<Utc>) -> bool {
    let local = now + chrono::Duration::hours(ICT_OFFSET_H);
    let minute = (local.hour() * 60 + local.minute()) as u16;
    windows_today(provider, now)
        .iter()
        .any(|&(start, end)| start <= minute && minute < end)
}

/// The confirm-required check: on, a harness profile's provider (`None` = not a harness run),
/// inside one of its windows now.
pub fn confirm_required(enabled: bool, provider: Option<&Provider>, now: DateTime<Utc>) -> bool {
    enabled && provider.is_some_and(|p| in_peak(p, now))
}

/// Today's windows as `08:00–11:00 / 13:00–17:00`.
fn windows_text(provider: &Provider, now: DateTime<Utc>) -> String {
    let hm = |m: u16| format!("{:02}:{:02}", m / 60, m % 60);
    windows_today(provider, now)
        .iter()
        .map(|&(start, end)| format!("{}–{}", hm(start), hm(end)))
        .collect::<Vec<_>>()
        .join(" / ")
}

pub fn ask_text(provider: &Provider, now: DateTime<Utc>, timeout: Duration) -> String {
    t!(
        th: format!(
            "⏰ ตอนนี้เป็นช่วงพีคของ `{}` ({} เวลาไทย) คิวอาจยาวและทำงานช้ากว่าปกติ — จะให้ Anvil อ่านข้อความนี้และทำงานต่อไหม? พิมพ์ `!ok` ภายใน {} วินาที ไม่ตอบหรือตอบอย่างอื่น = ยกเลิก (ยังไม่ส่งอะไรให้ backend เลย)",
            provider.name,
            windows_text(provider, now),
            timeout.as_secs()
        ),
        en: format!(
            "⏰ It is peak time for `{}` ({} Thai time): the queue may be long and slower than usual — should Anvil read this message and carry on? Type `!ok` within {} seconds; no answer or any other answer = cancel (nothing has been sent to the backend yet)",
            provider.name,
            windows_text(provider, now),
            timeout.as_secs()
        )
    )
}

pub fn cancel_text(provider: &Provider, now: DateTime<Utc>) -> String {
    t!(
        th: format!(
            "🚫 ยกเลิกแล้ว — ไม่ได้ส่งข้อความให้ backend ระหว่างช่วงพีคของ `{}` ({} เวลาไทย) ลองใหม่นอกช่วงพีค หรือส่งซ้ำแล้วพิมพ์ `!ok`",
            provider.name,
            windows_text(provider, now)
        ),
        en: format!(
            "🚫 Cancelled — the message was not sent to the backend during the peak time of `{}` ({} Thai time). Try again outside peak time, or send it again and type `!ok`",
            provider.name,
            windows_text(provider, now)
        )
    )
}

/// The open questions: channel -> (asker, where the reply goes).
type Pending = HashMap<u64, (u64, oneshot::Sender<String>)>;

/// The gate's switch, clock and open questions. One question per channel; while it is open
/// every message in that channel is the answer (the asker's) or swallowed (anyone else's).
pub struct PeakGate {
    enabled: bool,
    now: Now,
    timeout: Duration,
    pending: Mutex<Pending>,
}

impl PeakGate {
    pub fn new(enabled: bool, now: Now, timeout: Duration) -> Self {
        Self {
            enabled,
            now,
            timeout,
            pending: Mutex::default(),
        }
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// The gate's clock.
    pub fn now(&self) -> DateTime<Utc> {
        (self.now)()
    }

    /// [`confirm_required`] now.
    pub fn required(&self, provider: Option<&Provider>) -> bool {
        confirm_required(self.enabled, provider, self.now())
    }

    /// Opens the question in `channel` for `author`; call before sending [`ask_text`] so the
    /// reply cannot slip past.
    pub fn arm(&self, channel: u64, author: u64) -> oneshot::Receiver<String> {
        let (tx, rx) = oneshot::channel();
        self.lock().insert(channel, (author, tx));
        rx
    }

    /// An incoming message; `true` = it belonged to an open question and is used up.
    pub fn consume(&self, channel: u64, author: u64, content: &str) -> bool {
        let mut pending = self.lock();
        let Some((asker, _)) = pending.get(&channel) else {
            return false;
        };
        if *asker != author {
            tracing::info!(channel, author, "peak: reply swallowed");
            return true;
        }
        if let Some((_, tx)) = pending.remove(&channel) {
            tracing::info!(channel, "peak: reply consumed");
            let _ = tx.send(content.to_owned());
        }
        true
    }

    /// Waits for the reply to [`Self::arm`]'s question; `true` = a confirm word in time.
    pub async fn answer(&self, channel: u64, reply: oneshot::Receiver<String>) -> bool {
        let got = tokio::time::timeout(self.timeout, reply).await;
        // Our receiver is gone now, so our sender reads closed; a newer question stays.
        self.lock()
            .retain(|c, (_, tx)| *c != channel || !tx.is_closed());
        match got {
            Ok(Ok(text)) => {
                let ok = CONFIRM_WORDS.contains(&text.trim().to_lowercase().as_str());
                tracing::info!(
                    channel,
                    outcome = if ok { "confirmed" } else { "declined" },
                    "peak: answer"
                );
                ok
            }
            _ => {
                tracing::info!(channel, outcome = "timeout", "peak: answer");
                false
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
