//! Process-wide busy holds (`common::busy`): the idle self-restart reads `active()`.
//! The registry is process-wide and tests run in parallel, so each test owns unique names and
//! reads only those back.

use common::busy::{active, hold};

fn mine(prefix: &str) -> Vec<&'static str> {
    active()
        .into_iter()
        .filter(|n| n.starts_with(prefix))
        .collect()
}

#[test]
fn a_hold_names_its_work_until_dropped() {
    let h = hold("busy_t1_index");
    assert_eq!(mine("busy_t1_"), ["busy_t1_index"]);
    drop(h);
    assert!(mine("busy_t1_").is_empty());
}

#[test]
fn holds_of_one_name_nest_until_both_drop() {
    let a = hold("busy_t2_warmup");
    let b = hold("busy_t2_warmup");
    assert_eq!(mine("busy_t2_"), ["busy_t2_warmup"]);
    drop(a);
    assert_eq!(mine("busy_t2_"), ["busy_t2_warmup"], "one hold still lives");
    drop(b);
    assert!(mine("busy_t2_").is_empty());
}

#[test]
fn active_lists_distinct_names_sorted_and_each_drops_alone() {
    let z = hold("busy_t3_z");
    let a = hold("busy_t3_a");
    let m = hold("busy_t3_m");
    assert_eq!(mine("busy_t3_"), ["busy_t3_a", "busy_t3_m", "busy_t3_z"]);
    drop(m);
    assert_eq!(mine("busy_t3_"), ["busy_t3_a", "busy_t3_z"]);
    drop((a, z));
    assert!(mine("busy_t3_").is_empty());
}

#[test]
fn a_hold_is_released_when_its_thread_panics() {
    // A thread panics while holding: Drop runs during unwinding and releases the name.
    let joined = std::thread::spawn(|| {
        let _h = hold("busy_t4_panic");
        panic!("work failed");
    })
    .join();
    assert!(joined.is_err());
    assert!(mine("busy_t4_").is_empty(), "unwinding released the hold");
    let h = hold("busy_t4_after");
    assert_eq!(mine("busy_t4_"), ["busy_t4_after"]);
    drop(h);
    assert!(mine("busy_t4_").is_empty());
}
