//! Elapsed time: seconds always show, past the hour too.
//! Plus the card's wall clock (`clock_in`) and the compact `span` of the `Status` lines.

use bot::live_progress::{clock_in, format_elapsed, span};

#[test]
fn under_a_minute() {
    assert_eq!(format_elapsed(12.0), "12s");
}

#[test]
fn minutes_keep_seconds() {
    assert_eq!(format_elapsed(65.0), "1m 5s");
}

#[test]
fn over_an_hour_still_shows_seconds() {
    assert_eq!(format_elapsed(3723.0), "1h 2m 3s");
}

#[test]
fn just_under_two_hours() {
    assert_eq!(format_elapsed(7199.9), "1h 59m 59s");
}

#[test]
fn negative_clamps_to_zero() {
    assert_eq!(format_elapsed(-5.0), "0s");
}

#[test]
fn span_is_compact_and_reaches_days() {
    assert_eq!(span(9.0), "9s");
    assert_eq!(span(239.0), "3m59s");
    assert_eq!(span(3605.0), "1h0m5s");
    assert_eq!(span(172_799.9), "1d23h59m59s");
    assert_eq!(span(-5.0), "0s");
}

#[test]
fn clock_is_wall_time_in_the_zone() {
    let bangkok = chrono::FixedOffset::east_opt(7 * 3600).unwrap();
    // 2026-10-24T14:13:59Z
    assert_eq!(clock_in(1_792_851_239.4, &bangkok), "21:13:59");
    assert_eq!(clock_in(1_792_851_239.4, &chrono::Utc), "14:13:59");
}
