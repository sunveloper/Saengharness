//! The peak gate (peak-time, confirm-required and confirm-run functions). These pin the per-provider windows
//! (M10.7: `[provider_*] peak` / `peak_<day>`) and the reply rules.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bot::peak::{self, PeakGate};
use chrono::{DateTime, TimeZone, Utc};
use common::config::profiles::{self, Provider};

/// `h:m` ICT (UTC+7) on 2026-10-19 + `day` days; 2026-10-19 is a Monday.
fn ict(day: u32, h: u32, m: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 19 + day, h, m, 0).unwrap() - chrono::Duration::hours(7)
}

/// Provider `ds` with the peak `lines` (`""` = no peak key).
fn provider(lines: &str) -> Provider {
    let text = format!(
        "[provider_ds]
base_url = \"http://x\"
{lines}
"
    );
    profiles::parse(Path::new("config.toml"), &text)
        .unwrap()
        .providers
        .remove(0)
}

/// The windows boot writes for DeepSeek: weekdays 08-11 / 13-17.
fn deepseek() -> Provider {
    provider(
        &["mon", "tue", "wed", "thu", "fri"]
            .map(|d| {
                format!(
                    "peak_{d} = \"08:00-11:00,13:00-17:00\"
"
                )
            })
            .concat(),
    )
}

#[test]
fn peak_windows_are_the_providers_own_in_ict() {
    let ds = deepseek();
    for (day, h, m, peak) in [
        (0, 7, 59, false),
        (0, 8, 0, true),
        (0, 10, 59, true),
        (0, 11, 0, false),
        (0, 12, 30, false),
        (0, 13, 0, true),
        (4, 16, 59, true),
        (4, 17, 0, false),
        (5, 9, 0, false),
        (6, 14, 0, false),
    ] {
        assert_eq!(
            peak::in_peak(&ds, ict(day, h, m)),
            peak,
            "day {day} {h}:{m}"
        );
    }
}

/// Monday 08:30 ICT is Monday 01:30 UTC; Saturday 00:30 ICT is Friday 17:30 UTC.
#[test]
fn the_weekday_is_the_thai_one() {
    let every_day = provider(
        "peak = \"00:00-09:00\"
peak_sat = \"\"",
    );
    assert!(peak::in_peak(
        &every_day,
        Utc.with_ymd_and_hms(2026, 10, 19, 1, 30, 0).unwrap()
    ));
    assert!(!peak::in_peak(
        &every_day,
        Utc.with_ymd_and_hms(2026, 10, 23, 17, 30, 0).unwrap()
    ));
}

#[test]
fn peak_is_every_day_and_a_day_key_overrides_it() {
    let p = provider(
        "peak = \"09:00-10:00\"
peak_sat = \"\"
peak_sun = \"23:00-24:00\"",
    );
    assert!(peak::in_peak(&p, ict(2, 9, 30)));
    assert!(!peak::in_peak(&p, ict(5, 9, 30)), "saturday off");
    assert!(!peak::in_peak(&p, ict(6, 9, 30)), "sunday overridden");
    assert!(peak::in_peak(&p, ict(6, 23, 59)), "24:00 closes the day");
}

#[test]
fn only_a_provider_with_a_window_now_needs_a_confirm() {
    let now = ict(0, 9, 0);
    let ds = deepseek();
    assert!(peak::confirm_required(true, Some(&ds), now));
    assert!(!peak::confirm_required(false, Some(&ds), now), "switch off");
    assert!(
        !peak::confirm_required(true, None, now),
        "no harness profile"
    );
    assert!(
        !peak::confirm_required(true, Some(&provider("")), now),
        "no peak key"
    );
    assert!(
        !peak::confirm_required(true, Some(&provider("peak = \"\"")), now),
        "peak = \"\" = never"
    );
    assert!(!peak::confirm_required(true, Some(&ds), ict(0, 12, 0)));
}

#[test]
fn ask_and_cancel_texts_name_the_provider_todays_windows_and_the_timeout() {
    let now = ict(0, 9, 0);
    let ask = peak::ask_text(&deepseek(), now, Duration::from_secs(120));
    assert!(ask.contains("ช่วงพีคของ `ds`"), "{ask}");
    assert!(ask.contains("08:00–11:00 / 13:00–17:00 เวลาไทย"), "{ask}");
    assert!(ask.contains("พิมพ์ `!ok` ภายใน 120 วินาที"), "{ask}");
    let cancel = peak::cancel_text(&deepseek(), now);
    assert!(cancel.starts_with("🚫 ยกเลิกแล้ว"), "{cancel}");
    assert!(
        cancel.contains("`ds` (08:00–11:00 / 13:00–17:00 เวลาไทย)"),
        "{cancel}"
    );
}

fn gate(timeout_ms: u64) -> Arc<PeakGate> {
    Arc::new(PeakGate::new(
        true,
        Arc::new(|| ict(0, 9, 0)),
        Duration::from_millis(timeout_ms),
    ))
}

#[tokio::test]
async fn ok_from_the_asker_confirms_and_is_consumed() {
    let gate = gate(5_000);
    let reply = gate.arm(7, 42);
    assert!(
        !gate.consume(8, 42, "!ok"),
        "another channel is not waited on"
    );
    assert!(gate.consume(7, 99, "!ok"), "another author is swallowed");
    assert!(gate.consume(7, 42, "  !OK "));
    assert!(gate.answer(7, reply).await);
    assert!(!gate.consume(7, 42, "!ok"), "the wait is over");
}

#[tokio::test]
async fn any_other_reply_declines() {
    let gate = gate(5_000);
    let reply = gate.arm(7, 42);
    assert!(gate.consume(7, 42, "go"));
    assert!(!gate.answer(7, reply).await);
}

#[tokio::test(start_paused = true)]
async fn silence_declines_after_the_timeout() {
    let gate = gate(120_000);
    let reply = gate.arm(7, 42);
    assert!(!gate.answer(7, reply).await);
    assert!(!gate.consume(7, 42, "!ok"));
}

#[test]
fn the_gate_reads_its_clock_and_switch() {
    assert!(gate(1).required(Some(&deepseek())));
    assert!(!gate(1).required(Some(&provider(""))));
    let off = PeakGate::new(false, Arc::new(|| ict(0, 9, 0)), Duration::from_secs(1));
    assert!(!off.required(Some(&deepseek())));
}
