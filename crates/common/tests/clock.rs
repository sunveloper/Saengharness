use std::time::{Duration, SystemTime, UNIX_EPOCH};

use common::clock::{millis_i64, secs_f64, secs_i64, since_epoch};

#[test]
fn a_time_before_the_epoch_reads_zero() {
    assert_eq!(
        since_epoch(UNIX_EPOCH - Duration::from_secs(5)),
        Duration::ZERO
    );
    assert_eq!(since_epoch(UNIX_EPOCH), Duration::ZERO);
}

#[test]
fn a_time_after_the_epoch_reads_its_offset() {
    let at = UNIX_EPOCH + Duration::from_millis(1_700_000_000_123);
    assert_eq!(since_epoch(at).as_millis(), 1_700_000_000_123);
}

#[test]
fn the_three_reads_agree_with_the_system_clock() {
    let before = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let (s, f, ms) = (secs_i64(), secs_f64(), millis_i64());
    let after = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    assert!(before.as_secs() as i64 <= s && s <= after.as_secs() as i64);
    assert!(before.as_secs_f64() <= f && f <= after.as_secs_f64());
    assert!(before.as_millis() as i64 <= ms && ms <= after.as_millis() as i64);
    assert_eq!(ms / 1000, s);
}
