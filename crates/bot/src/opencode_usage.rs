//! The OpenCode Go windows behind the 5h / 7d / 1m bars (owner 2026-11-11, answer B).
//!
//! The Go lane has no documented usage endpoint, so the bot asks `GET <base>/usage` with the
//! provider's own key first and falls back to its ledger when the gateway answers anything but a
//! JSON payload of percentages (a `404`, a login page, a timeout). Either way the card shows the
//! same three bars Claude (Subscription) shows, from the same [`crate::claude::usage::Limits`].
//!
//! The caps are shares of the monthly allowance ([`crate::common_keys::ALLOWANCE_KEY`]): 5 h =
//! 20 %, 7 d = 50 %, 1 month = 100 % — OpenCode's own published shape of the Go plan.

use serde_json::Value;

use crate::claude::usage::Resets;

/// The three percentages a plan reports; each `None` = that window is unknown this time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Windows {
    pub five_hour: Option<i64>,
    pub seven_day: Option<i64>,
    pub month: Option<i64>,
    /// The gateway's `resetsAt` per window (owner 2026-11-19); the ledger knows none.
    pub resets: Resets,
}

impl Windows {
    /// Whether any window is known (a payload of no numbers is no answer).
    pub fn any(&self) -> bool {
        self.five_hour.is_some() || self.seven_day.is_some() || self.month.is_some()
    }

    /// Records one window's percent and its reset (unix s); a window set twice keeps the last.
    fn set(&mut self, window: Window, pct: i64, reset: Option<i64>) {
        let pct = Some(pct.clamp(0, 100));
        match window {
            Window::FiveHour => (self.five_hour, self.resets.five_hour) = (pct, reset),
            Window::Week => (self.seven_day, self.resets.seven_day) = (pct, reset),
            Window::Month => (self.month, self.resets.month) = (pct, reset),
        }
    }
}

/// One plan window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Window {
    FiveHour,
    Week,
    Month,
}

/// `<base>/usage`: trailing slashes dropped, an empty base answered with `None`.
pub fn endpoint(base_url: &str) -> Option<String> {
    let base = base_url.trim().trim_end_matches('/');
    (!base.is_empty()).then(|| format!("{base}/usage"))
}

/// The percentages a usage payload reports, tolerating every shape a gateway may use: named
/// windows (`five_hour` / `seven_day` / `monthly`, `rolling_5h` / `weekly`, `1m`), a list of
/// `{window, percent}` objects, and the `utilization` / `percent` / `ratio` field names.
pub fn parse(body: &str) -> Option<Windows> {
    let value: Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(error) => {
            tracing::info!(%error, "opencode-usage: payload is not JSON, falling back to the ledger");
            return None;
        }
    };
    let mut windows = Windows::default();
    walk(&value, &mut windows);
    windows.any().then_some(windows)
}

fn walk(value: &Value, out: &mut Windows) {
    match value {
        Value::Object(map) => {
            // A list entry that names its window (`{"window": "5h", "percent": 12}`).
            if let Some(pct) = percent_of(map)
                && let Some(window) = map
                    .get("window")
                    .and_then(Value::as_str)
                    .and_then(window_of)
            {
                out.set(window, pct, reset_of(map));
            }
            for (key, child) in map {
                if let Some(window) = window_of(key)
                    && let Some(pct) = percent_of_value(child)
                {
                    out.set(window, pct, child.as_object().and_then(reset_of));
                }
                walk(child, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| walk(item, out)),
        _ => {}
    }
}

/// The window a key names; `None` = not a window (`plan`, `resets_at`, …).
fn window_of(name: &str) -> Option<Window> {
    let key: String = name
        .chars()
        .filter(|c| !matches!(c, '_' | '-' | ' '))
        .flat_map(char::to_lowercase)
        .collect();
    if key.contains("5h")
        || key.contains("h5")
        || key.contains("fivehour")
        || key.contains("rolling5")
    {
        return Some(Window::FiveHour);
    }
    if key.contains("7d") || key.contains("sevenday") || key.contains("week") {
        return Some(Window::Week);
    }
    if key.contains("1m")
        || key.contains("30d")
        || key.contains("30day")
        || key.contains("month")
        || key.contains("thirtyday")
    {
        return Some(Window::Month);
    }
    // The Go gateway's own name for the 5 h window (recorded 2026-11-19:
    // `{"usage": {"rolling": {..}, "weekly": {..}, "monthly": {..}}}`); checked after the week
    // and month names, so a `rolling_7d` stays a week.
    if key.starts_with("rolling") {
        return Some(Window::FiveHour);
    }
    None
}

/// A window object's reset as unix seconds: `resetsAt` / `resets_at` / `reset_at` / `resetAt`,
/// an ISO-8601 string or an epoch number (seconds, or milliseconds when past year 5000 in s).
fn reset_of(map: &serde_json::Map<String, Value>) -> Option<i64> {
    const FIELDS: [&str; 4] = ["resetsAt", "resets_at", "reset_at", "resetAt"];
    let value = FIELDS.iter().find_map(|field| map.get(*field))?;
    match value {
        Value::String(text) => crate::claude::usage::parse_iso(text).map(|at| at.timestamp()),
        Value::Number(number) => {
            let n = number.as_f64()? as i64;
            Some(if n > 100_000_000_000 { n / 1000 } else { n })
        }
        _ => None,
    }
}

/// The percentage of one window value: an object with a percent field, or the bare number.
fn percent_of_value(value: &Value) -> Option<i64> {
    match value {
        Value::Object(map) => percent_of(map),
        Value::Number(number) => number.as_f64().map(|n| n.round() as i64),
        _ => None,
    }
}

/// The first percent-like field of a window object. A `ratio` (0..1) becomes a percentage.
fn percent_of(map: &serde_json::Map<String, Value>) -> Option<i64> {
    const FIELDS: [&str; 7] = [
        "utilization",
        "percent",
        "usage_percent",
        "usagePercent",
        "used_percent",
        "usedPercent",
        "ratio",
    ];
    FIELDS.iter().find_map(|field| {
        let number = map.get(*field)?.as_f64()?;
        Some(if *field == "ratio" {
            (number * 100.0).round() as i64
        } else {
            number.round() as i64
        })
    })
}

/// The ledger fallback: what the turns of `model` cost inside each window, over that window's
/// share of `allowance_usd`. `rows` are `(unix seconds, usd)`; `None` = no allowance configured.
pub fn from_ledger(rows: &[(i64, f64)], now: i64, allowance_usd: f64) -> Option<Windows> {
    // `!(x > 0.0)` is also true for NaN, which `<=` would not be
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    let no_allowance = !(allowance_usd > 0.0);
    if no_allowance {
        return None;
    }
    let spent = |seconds: i64| -> f64 {
        rows.iter()
            .filter(|(ts, _)| *ts >= now - seconds)
            .map(|(_, usd)| usd)
            .sum()
    };
    let pct = |usd: f64, share: f64| (usd / (allowance_usd * share) * 100.0).clamp(0.0, 100.0);
    Some(Windows {
        five_hour: Some(pct(spent(FIVE_HOURS), FIVE_SHARE).round() as i64),
        seven_day: Some(pct(spent(SEVEN_DAYS), WEEK_SHARE).round() as i64),
        month: Some(pct(spent(THIRTY_DAYS), 1.0).round() as i64),
        resets: Resets::default(),
    })
}

/// The windows the two sources give, per window: the gateway's number first (it is the plan's own
/// count), the ledger's for whatever the gateway left out — a payload that reports only `7d` and
/// `1m` still draws a 5 h bar (owner 2026-11-12: the 5 h bar was missing).
pub fn merge(probed: Option<Windows>, ledger: Option<Windows>) -> Option<Windows> {
    match (probed, ledger) {
        // A reset belongs to the source whose number is shown; the ledger has none.
        (Some(probed), Some(ledger)) => Some(Windows {
            five_hour: probed.five_hour.or(ledger.five_hour),
            seven_day: probed.seven_day.or(ledger.seven_day),
            month: probed.month.or(ledger.month),
            resets: probed.resets,
        }),
        (probed, ledger) => probed.or(ledger),
    }
}

/// 5 h, 7 d and 30 d in seconds.
const FIVE_HOURS: i64 = 5 * 3600;
const SEVEN_DAYS: i64 = 7 * 86_400;
const THIRTY_DAYS: i64 = 30 * 86_400;
/// The published shares of the monthly allowance.
const FIVE_SHARE: f64 = 0.20;
const WEEK_SHARE: f64 = 0.50;

/// `GET <endpoint>` with the provider's key, `Accept: application/json`, 5 s to answer; a JSON
/// body of percentages, else `None` (the caller falls back to the ledger).
pub async fn fetch(endpoint: &str, key: &str) -> Option<Windows> {
    let Ok(client) = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
    else {
        // silent-ok: a client that cannot be built is the same "no usage answer" as a timeout
        return None;
    };
    let mut request = client.get(endpoint).header("accept", "application/json");
    if !key.trim().is_empty() {
        request = request.bearer_auth(key.trim());
    }
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            tracing::info!(endpoint, %error, "opencode-usage: probe failed, falling back to the ledger");
            return None;
        }
    };
    let status = response.status();
    let body = match response.text().await {
        Ok(body) => body,
        Err(error) => {
            tracing::info!(endpoint, %error, "opencode-usage: body unreadable, falling back to the ledger");
            return None;
        }
    };
    if matches!(status.as_u16(), 401 | 403) {
        crate::auth_alert::global().raise("opencode_go", "probe");
    }
    let windows = (status.is_success()).then(|| parse(&body)).flatten();
    tracing::info!(
        endpoint,
        status = status.as_u16(),
        known = windows.is_some(),
        "opencode-usage: probe answered"
    );
    windows
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The percentages alone (resets checked in their own test).
    fn percents(windows: Windows) -> Windows {
        Windows {
            resets: Resets::default(),
            ..windows
        }
    }

    #[test]
    fn the_endpoint_follows_the_provider_base() {
        assert_eq!(
            endpoint("https://opencode.ai/zen/go/v1").as_deref(),
            Some("https://opencode.ai/zen/go/v1/usage")
        );
        assert_eq!(
            endpoint("https://opencode.ai/zen/go/v1//").as_deref(),
            Some("https://opencode.ai/zen/go/v1/usage")
        );
        assert_eq!(endpoint("  "), None);
    }

    #[test]
    fn the_named_windows_come_out_as_percentages() {
        let body = r#"{
            "five_hour": {"utilization": 12, "resets_at": "2026-11-11T18:00:00Z"},
            "seven_day": {"percent": 34.6},
            "monthly": {"used_percent": 51}
        }"#;
        assert_eq!(
            parse(body).map(percents),
            Some(Windows {
                five_hour: Some(12),
                seven_day: Some(35),
                month: Some(51),
                ..Default::default()
            })
        );
    }

    #[test]
    fn the_go_gateways_own_payload_reads_rolling_as_the_five_hour_window() {
        // Owner 2026-11-19: the card showed 5h 73 % (the ledger) while the plan page said ~5 %:
        // the gateway names the 5 h window `rolling`, which no name matched.
        let body = include_str!("../../../tests/fixtures/opencode_go_usage.json");
        assert_eq!(
            parse(body).map(percents),
            Some(Windows {
                five_hour: Some(5),
                seven_day: Some(69),
                month: Some(84),
                ..Default::default()
            })
        );
        let ledger = Windows {
            five_hour: Some(73),
            seven_day: Some(68),
            month: Some(84),
            ..Default::default()
        };
        assert_eq!(merge(parse(body), Some(ledger)).unwrap().five_hour, Some(5));
        assert_eq!(window_of("rolling_7d"), Some(Window::Week));
    }

    #[test]
    fn each_window_carries_the_gateways_reset_time() {
        // Owner 2026-11-19: the plan page shows "Resets in 4h 24m"; the payload's `resetsAt`.
        let body = include_str!("../../../tests/fixtures/opencode_go_usage.json");
        let at = |text: &str| {
            Some(
                chrono::DateTime::parse_from_rfc3339(text)
                    .unwrap()
                    .timestamp(),
            )
        };
        let windows = parse(body).unwrap();
        assert_eq!(
            windows.resets,
            Resets {
                five_hour: at("2026-11-19T07:17:11Z"),
                seven_day: at("2026-11-23T00:00:00Z"),
                month: at("2026-12-11T05:31:23Z"),
            }
        );
        // The merge keeps the gateway's resets; the ledger alone has none.
        let ledger = from_ledger(&[], 0, 20.0);
        assert_eq!(merge(Some(windows), ledger).unwrap().resets, windows.resets);
        assert_eq!(ledger.unwrap().resets, Resets::default());
        // Epoch seconds and milliseconds read the same instant; junk is no reset.
        let epoch = parse(r#"{"5h": {"percent": 1, "resets_at": 1763536631}, "7d": {"percent": 1, "resetAt": 1763536631000}, "1m": {"percent": 1, "resetsAt": "soon"}}"#).unwrap();
        assert_eq!(epoch.resets.five_hour, Some(1_763_536_631));
        assert_eq!(epoch.resets.seven_day, Some(1_763_536_631));
        assert_eq!(epoch.resets.month, None);
        assert_eq!(window_of("resetsAt"), None);
    }

    #[test]
    fn the_alternate_names_and_a_ratio_still_parse() {
        let body = r#"{"rolling_5h": 3, "weekly": {"ratio": 0.25}, "plan": {"window_1m": {"usagePercent": 99}}}"#;
        assert_eq!(
            parse(body),
            Some(Windows {
                five_hour: Some(3),
                seven_day: Some(25),
                month: Some(99),
                ..Default::default()
            })
        );
    }

    #[test]
    fn a_list_of_named_windows_parses_and_junk_answers_nothing() {
        let body = r#"{"windows": [{"window": "5h", "percent": 7}, {"window": "7d", "percent": 8}, {"window": "1m", "percent": 9}]}"#;
        assert_eq!(
            parse(body),
            Some(Windows {
                five_hour: Some(7),
                seven_day: Some(8),
                month: Some(9),
                ..Default::default()
            })
        );
        // A login page, an empty object, a window with no number: no answer at all.
        assert_eq!(parse("<html>sign in</html>"), None);
        assert_eq!(parse("{}"), None);
        assert_eq!(parse(r#"{"five_hour": {"resets_at": "soon"}}"#), None);
        // An out-of-range percent is clamped, never shown past a full bar.
        assert_eq!(
            parse(r#"{"seven_day": {"percent": 140}}"#)
                .unwrap()
                .seven_day,
            Some(100)
        );
    }

    #[test]
    fn the_ledger_fallback_prices_each_window_over_its_share() {
        let now = 1_000_000;
        let rows = [
            (now - 60, 1.0),          // inside 5 h: $1 of a $4 5-hour cap (20 % of $20)
            (now - 8 * 3600, 1.0),    // inside 7 d only
            (now - 10 * 86_400, 2.0), // inside the month only
            (now - 40 * 86_400, 9.0), // outside every window
        ];
        assert_eq!(
            from_ledger(&rows, now, 20.0),
            Some(Windows {
                five_hour: Some(25),
                seven_day: Some(20),
                month: Some(20),
                ..Default::default()
            })
        );
        // No allowance, no bars.
        assert_eq!(from_ledger(&rows, now, 0.0), None);
        // More than the cap never reads past 100 %.
        let spent = [(now - 60, 500.0)];
        assert_eq!(from_ledger(&spent, now, 20.0).unwrap().five_hour, Some(100));
    }
}

/// Owner 2026-11-12: the gateway reported only `7d` and `1m`, so the 5 h bar vanished; the
/// ledger fills the window the payload leaves out.
#[test]
fn a_partial_gateway_answer_keeps_the_ledger_windows() {
    let probed = Windows {
        five_hour: None,
        seven_day: Some(3),
        month: Some(1),
        ..Default::default()
    };
    let now = chrono::Utc::now().timestamp();
    let ledger = from_ledger(&[(now, 2.0)], now, 20.0);
    let merged = merge(Some(probed), ledger).expect("windows");
    assert_eq!(merged.seven_day, Some(3), "the gateway's own count wins");
    assert_eq!(merged.month, Some(1));
    assert_eq!(merged.five_hour, Some(50), "$2 of the $4 5-hour share");
    // No gateway answer at all: the ledger alone.
    assert_eq!(merge(None, Some(probed)), Some(probed));
    assert_eq!(merge(None, None), None);
}
