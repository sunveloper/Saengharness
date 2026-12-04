//! Limit-reply parsing: the reset time a claude session-limit reply names. Pure function; the
//! claude session-limit offer (`claude::session_limit`, `reset_at`) calls it. See `docs/budget.md`.

use std::sync::LazyLock;

use chrono::{Days, Local, NaiveTime, TimeZone};
use regex::Regex;

static RESET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)resets?\s+(?:at\s+)?(\d{1,2})(?::(\d{2}))?\s*([ap]\.?m\.?)?").unwrap()
});

/// Epoch seconds of the next reset named in a limit message ("resets 3:10pm", "resets at
/// 17:30", "resets 11am"), local time today or tomorrow when already past; `None` = no time.
pub fn parse_reset_time(text: &str, now: f64) -> Option<f64> {
    let caps = RESET.captures(text)?;
    // silent-ok: regex-captured digits; overflow means no reset time, None per the doc
    let mut hour: u32 = caps[1].parse().ok()?;
    let minute: u32 = caps.get(2).map_or(Some(0), |m| m.as_str().parse().ok())?;
    let meridiem = caps
        .get(3)
        .map(|m| m.as_str().to_lowercase().replace('.', ""))
        // silent-ok: Option meridiem capture; absent means 24-hour time
        .unwrap_or_default();
    if !meridiem.is_empty() {
        if !(1..=12).contains(&hour) {
            return None;
        }
        hour = hour % 12 + if meridiem == "pm" { 12 } else { 0 };
    }
    let time = NaiveTime::from_hms_opt(hour, minute, 0)?;
    let today = Local.timestamp_opt(now as i64, 0).single()?.date_naive();
    let at = |day: chrono::NaiveDate| {
        Local
            .from_local_datetime(&day.and_time(time))
            .earliest()
            .map(|t| t.timestamp() as f64)
    };
    let first = at(today)?;
    if first > now {
        return Some(first);
    }
    at(today.checked_add_days(Days::new(1))?)
}
