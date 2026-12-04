//! The DeepSeek balance report: `!balance`. Doc: `docs/dispatch.md#balance`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::Value;

use crate::claude::usage::{Clock, HttpReply, UsageHttp};
use crate::t;

pub const URL: &str = "https://api.deepseek.com/user/balance";
/// A good report is reused this long (`DEEPSEEK_BALANCE_CACHE_TTL_S`).
pub const CACHE_TTL_S: f64 = 60.0;
pub fn no_key_text() -> &'static str {
    t!(
        th: "⚠️ หา DeepSeek API key ไม่เจอ — ใส่ `api_key` ใน `[provider_deepseek]` ของ `config.toml` (หรือ `!key deepseek`) ก่อน",
        en: "⚠️ DeepSeek API key not found — put `api_key` in `[provider_deepseek]` of `config.toml` (or `!key deepseek`) first"
    )
}
pub fn failed_text() -> &'static str {
    t!(
        th: "⚠️ ดึง DeepSeek balance ไม่สำเร็จ (API หรือ auth ล้มเหลว)",
        en: "⚠️ Could not fetch the DeepSeek balance (API or auth failed)"
    )
}
pub fn empty_text() -> &'static str {
    t!(th: "⚠️ ไม่มีข้อมูล balance", en: "⚠️ No balance data")
}

/// Where the key comes from.
enum KeySource {
    Fixed(String),
    /// `config.toml`, reread per report ([`crate::profiles::deepseek_key`]).
    Config(PathBuf),
}

/// The report source: the API key and a 60 s cache of the last good report.
pub struct Balance {
    http: Arc<dyn UsageHttp>,
    key: KeySource,
    clock: Clock,
    /// (expires at, report).
    cache: Mutex<Option<(f64, String)>>,
}

impl Balance {
    pub fn new(http: Arc<dyn UsageHttp>, key: String, clock: Clock) -> Self {
        Self {
            http,
            key: KeySource::Fixed(key.trim().to_owned()),
            clock,
            cache: Mutex::new(None),
        }
    }

    /// The bot's source: the DeepSeek provider key of `config_file`, read per report so a
    /// `!key` save applies without a restart.
    pub fn from_config(http: Arc<dyn UsageHttp>, config_file: PathBuf, clock: Clock) -> Self {
        Self {
            http,
            key: KeySource::Config(config_file),
            clock,
            cache: Mutex::new(None),
        }
    }

    /// The report text; blocking (one GET on a cache miss). Failures are not cached.
    pub fn report(&self) -> String {
        let now = (self.clock)();
        if let Some((until, report)) = &*self.cache.lock().unwrap_or_else(PoisonError::into_inner)
            && now < *until
        {
            tracing::info!(outcome = "cached", "balance: report");
            return report.clone();
        }
        let key = match &self.key {
            KeySource::Fixed(key) => key.clone(),
            KeySource::Config(path) => crate::profiles::deepseek_key(path),
        };
        if key.is_empty() {
            tracing::warn!(
                outcome = "no key",
                reason = "no [provider_*] api_key on api.deepseek.com",
                "balance: report"
            );
            return no_key_text().to_owned();
        }
        let reply = self
            .http
            .get(URL, &[("Authorization", format!("Bearer {key}"))]);
        let status = reply.status;
        let Some(info) = first_info(reply) else {
            tracing::warn!(status, outcome = "failed", "balance: report");
            return failed_text().to_owned();
        };
        let report = format_report(&info);
        tracing::info!(status, outcome = "fetched", "balance: report");
        *self.cache.lock().unwrap_or_else(PoisonError::into_inner) =
            Some((now + CACHE_TTL_S, report.clone()));
        report
    }
}

/// `balance_infos[0]` of a 200 reply (`_fetch_deepseek_balance`).
fn first_info(reply: HttpReply) -> Option<Value> {
    if reply.status != 200 {
        return None;
    }
    let first = reply.body?.get("balance_infos")?.get(0)?.clone();
    first.is_object().then_some(first)
}

/// The report text: topped-up, total, granted, each when it parses as a number.
/// A blank currency leaves no space inside the backticks.
pub fn format_report(data: &Value) -> String {
    let currency = match data.get("currency") {
        Some(Value::String(c)) => c.trim().to_owned(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    let amount = |key: &str| {
        let n = match data.get(key)? {
            Value::Number(n) => n.as_f64()?,
            // silent-ok: an unparseable amount reads as missing (None) and is left out of the reply
            Value::String(s) => s.trim().parse::<f64>().ok()?,
            _ => return None,
        };
        Some(format!("{n:.2} {currency}").trim_end().to_owned())
    };
    let lines: Vec<String> = [
        amount("topped_up_balance").map(|a| format!("💳 Topped-up balance: `{a}`")),
        amount("total_balance").map(|a| format!("{}: `{a}`", t!(th: "รวมทั้งหมด", en: "Total"))),
        amount("granted_balance").map(|a| format!("(granted: `{a}`)")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if lines.is_empty() {
        empty_text().to_owned()
    } else {
        lines.join("\n")
    }
}
