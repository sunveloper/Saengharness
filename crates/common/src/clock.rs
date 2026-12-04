//! Wall-clock reads since the Unix epoch (ROADMAP §5.8). A clock set before 1970 reads 0, as
//! every private copy these replaced did. Saturates instead of wrapping on the (unreachable)
//! overflow of `i64`.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// `at` since the epoch; zero for a time before it.
pub fn since_epoch(at: SystemTime) -> Duration {
    at.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO)
}

/// Whole seconds since the epoch, now.
pub fn secs_i64() -> i64 {
    i64::try_from(since_epoch(SystemTime::now()).as_secs()).unwrap_or(i64::MAX)
}

/// Fractional seconds since the epoch, now.
pub fn secs_f64() -> f64 {
    since_epoch(SystemTime::now()).as_secs_f64()
}

/// Milliseconds since the epoch, now.
pub fn millis_i64() -> i64 {
    i64::try_from(since_epoch(SystemTime::now()).as_millis()).unwrap_or(i64::MAX)
}
