//! Per-thread token cap (`bot::budget`): the tally, the refusal, the `kind: "budget"` gate and
//! its answer hook, restart survival. The
//! `run_backend` cases (dispatch refused / accounted) live in `tests/backends.rs`.

use std::path::Path;
use std::sync::Arc;

use bot::budget::{
    self, Budget, KIND, billed_tokens, harness_billed, is_budget_refusal, raise_option,
    stop_option, thread_key,
};
use bot::gate::{GateStore, MARKER};
use bot::harness::Usage;
use bot::kill_job::is_error_result;
use serde_json::json;
use tempfile::TempDir;

const THREAD: u64 = 1_400_000_000_000_000_123;
const KEY: &str = "github.com/sunveloper/example";

fn db(dir: &Path) -> rusqlite::Connection {
    common::store::open(&dir.join("bot.db"), &[bot::MIGRATIONS]).expect("open bot.db")
}

/// A budget (cap 1000) attached to a gate store on one bot.db.
fn wired() -> (TempDir, Arc<Budget>, GateStore) {
    let tmp = tempfile::tempdir().unwrap();
    let budget = Arc::new(Budget::new(db(tmp.path()), 1000));
    let gates = GateStore::new(db(tmp.path()));
    budget.attach(&gates);
    (tmp, budget, gates)
}

#[test]
fn usage_is_summed_per_thread() {
    let (_tmp, b, _g) = wired();
    b.account(THREAD, 300);
    b.account(THREAD, 300);
    assert_eq!(b.used(THREAD), 600);
    assert_eq!(b.used(THREAD + 1), 0);
}

#[test]
fn the_tally_key_is_the_id_suffix() {
    assert_eq!(thread_key(THREAD), "123");
    assert_eq!(thread_key(THREAD + 1), "124");
    assert_eq!(thread_key(42), "42");
}

#[test]
fn call_that_reports_nothing_adds_nothing() {
    let (_tmp, b, _g) = wired();
    b.account(THREAD, 400);
    b.account(THREAD, 0);
    assert_eq!(b.used(THREAD), 400);
}

#[test]
fn cap_off_counts_and_refuses_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let b = Budget::new(db(tmp.path()), 0);
    b.account(THREAD, 5000);
    b.account(THREAD, 5000);
    assert_eq!(b.used(THREAD), 0);
    assert_eq!(b.cap_for(THREAD), 0);
    assert_eq!(b.check(THREAD), None);
}

#[test]
fn at_cap_check_returns_a_refusal_with_the_gate_marker() {
    let (_tmp, b, _g) = wired();
    b.account(THREAD, 999);
    assert_eq!(b.check(THREAD), None, "under the cap runs");
    b.account(THREAD, 1);
    let refusal = b.check(THREAD).expect("at the cap refuses");
    assert!(is_error_result(&refusal), "{refusal}");
    assert!(is_budget_refusal(&refusal), "{refusal}");
    assert!(refusal.contains(MARKER), "{refusal}");
    assert!(refusal.contains("1,000 / 1,000"), "{refusal}");
    assert!(!is_budget_refusal("⚠️ something else\n🪙 token cap"));
    assert!(!is_budget_refusal("done 🪙 token cap"));
}

#[test]
fn refusal_opens_a_budget_gate_and_raise_lifts_the_cap() {
    let (_tmp, b, gates) = wired();
    b.account(THREAD, 1000);
    let refusal = b.check(THREAD).unwrap();
    let (text, gate) = gates.apply_markers(&refusal, KEY, THREAD);
    let gate = gate.expect("budget gate opened");
    assert_eq!(gate.kind, KIND);
    assert_eq!(
        gate.options,
        vec![raise_option().to_string(), stop_option().to_string()]
    );
    assert!(!text.contains(MARKER), "{text}");
    assert!(is_budget_refusal(&text), "{text}");
    gates
        .resolve(KEY, &gate.id, raise_option())
        .expect("resolved");
    assert_eq!(b.cap_for(THREAD), 2000);
    assert_eq!(b.check(THREAD), None);
}

#[test]
fn typed_letter_answer_counts() {
    let (_tmp, b, gates) = wired();
    b.account(THREAD, 1000);
    let (_, gate) = gates.apply_markers(&b.check(THREAD).unwrap(), KEY, THREAD);
    gates
        .resolve(KEY, &gate.unwrap().id, "a")
        .expect("resolved");
    assert_eq!(b.cap_for(THREAD), 2000);
}

#[test]
fn stop_answer_refuses_once_without_a_new_gate() {
    let (_tmp, b, gates) = wired();
    b.account(THREAD, 1000);
    let (_, gate) = gates.apply_markers(&b.check(THREAD).unwrap(), KEY, THREAD);
    gates
        .resolve(KEY, &gate.unwrap().id, stop_option())
        .expect("resolved");
    let first = b.check(THREAD).expect("still refused");
    assert!(is_budget_refusal(&first), "{first}");
    assert!(
        !first.contains(MARKER),
        "stop refuses without a new gate: {first}"
    );
    let later = b.check(THREAD).expect("still refused");
    assert!(
        later.contains(MARKER),
        "the next message asks again: {later}"
    );
}

#[test]
fn ordinary_gate_answer_does_not_touch_the_budget() {
    let (_tmp, b, gates) = wired();
    b.account(THREAD, 1000);
    let gate = gates
        .open(
            KEY,
            THREAD,
            "deploy?",
            &[raise_option().to_string()],
            "",
            "",
        )
        .unwrap();
    gates
        .resolve(KEY, &gate.id, raise_option())
        .expect("resolved");
    assert_eq!(b.cap_for(THREAD), 1000);
    assert!(b.check(THREAD).is_some());
}

#[test]
fn tally_survives_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    Budget::new(db(tmp.path()), 1000).account(THREAD, 700);
    assert_eq!(Budget::new(db(tmp.path()), 1000).used(THREAD), 700);
}

#[test]
fn billed_tokens_sum_input_output_and_cache_writes_not_reads() {
    let usage = json!({
        "input_tokens": 10, "output_tokens": 20, "cache_creation_input_tokens": 30,
        "cache_read_input_tokens": 9999, "outputTokens": 5, "service_tier": "standard"
    });
    assert_eq!(billed_tokens(&usage), 65);
    assert_eq!(billed_tokens(&json!(null)), 0);
    let u = Usage {
        calls: 3,
        input: 900,
        output: 40,
        cache_hit: 0,
        cache_write: 0,
        peak_input: 400,
    };
    assert_eq!(harness_billed(&u), 440, "peak input + total output");
}

#[test]
fn cap_setting_reads_the_key_and_floors_at_zero() {
    let s = |v: &str| {
        let v = v.to_string();
        let dir = tempfile::tempdir().unwrap();
        common::config::load(&dir.path().join("config.toml"), move |k| {
            (k == budget::CAP_KEY.name).then(|| v.clone())
        })
        .unwrap()
    };
    assert_eq!(budget::cap_setting(&s("5000")), 5000);
    assert_eq!(budget::cap_setting(&s("-3")), 0);
    assert_eq!(budget::cap_setting(&s("")), 0);
}
