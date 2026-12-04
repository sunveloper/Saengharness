//! `process::metrics` (docs/process.md): this test process's own resident memory and CPU time.
//! Only relative facts are asserted, never absolute values.

use std::time::{Duration, Instant};

use common::process::{cpu_time_s, rss_mb};

#[test]
fn rss_is_positive_and_bounded() {
    let rss = rss_mb();
    assert!(
        rss > 1.0,
        "a running test binary holds more than 1 MB: {rss}"
    );
    assert!(rss < 64.0 * 1024.0, "implausible resident set: {rss} MB");
}

#[test]
fn rss_counts_touched_memory() {
    // 128 MiB written page by page is resident while the buffer lives, whatever other tests do.
    let mut buf = vec![0u8; 128 * 1024 * 1024];
    for page in buf.chunks_mut(4096) {
        page[0] = 1;
    }
    let held = rss_mb();
    assert!(held >= 128.0, "128 MiB touched but rss is {held} MB");
    assert_eq!(std::hint::black_box(&buf).len(), 128 * 1024 * 1024);
}

#[cfg(windows)]
#[test]
fn cpu_time_grows_after_busy_work() {
    let before = cpu_time_s();
    assert!(before >= 0.0, "cpu time is never negative: {before}");
    // The Windows process clock ticks coarsely (~15 ms): spin until it moves, bounded by 10 s.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut acc = 0u64;
    let mut after = before;
    while after <= before && Instant::now() < deadline {
        for i in 0..2_000_000u64 {
            acc = std::hint::black_box(acc.wrapping_add(i * i));
        }
        after = cpu_time_s();
    }
    assert!(
        after > before,
        "cpu time {before} -> {after} after busy work (acc {acc})"
    );
    assert!(cpu_time_s() >= after, "cpu time never goes backwards");
}

#[cfg(not(windows))]
#[test]
fn cpu_time_is_zero_off_windows() {
    assert_eq!(cpu_time_s(), 0.0);
}
