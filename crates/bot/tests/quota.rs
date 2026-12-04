//! The limit reset time parsed from a limit reply (`bot::quota::parse_reset_time`).

use bot::quota::parse_reset_time;
use chrono::{Local, TimeZone};

const NOW: f64 = 1_800_000_000.0;

fn local(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> f64 {
    Local
        .with_ymd_and_hms(y, mo, d, h, mi, 0)
        .earliest()
        .unwrap()
        .timestamp() as f64
}

#[test]
fn reset_12h_clock_later_today() {
    let now = local(2026, 9, 24, 14, 0);
    assert_eq!(
        parse_reset_time(
            "You've hit your session limit · resets 3:10pm (Asia/Bangkok)",
            now
        ),
        Some(local(2026, 9, 24, 15, 10))
    );
}

#[test]
fn reset_24h_clock_and_hour_only() {
    let now = local(2026, 9, 24, 9, 0);
    assert_eq!(
        parse_reset_time("limit reached, resets at 17:30", now),
        Some(local(2026, 9, 24, 17, 30))
    );
    assert_eq!(
        parse_reset_time("resets 11am", now),
        Some(local(2026, 9, 24, 11, 0))
    );
}

#[test]
fn reset_time_already_past_means_tomorrow() {
    let now = local(2026, 9, 24, 23, 0);
    assert_eq!(
        parse_reset_time("resets 1:05am", now),
        Some(local(2026, 9, 25, 1, 5))
    );
}

#[test]
fn unparseable_reset_is_none() {
    assert_eq!(parse_reset_time("usage limit reached", NOW), None);
    assert_eq!(parse_reset_time("resets 27:99", NOW), None);
    assert_eq!(parse_reset_time("resets 13pm", NOW), None);
    assert_eq!(parse_reset_time("", NOW), None);
}
