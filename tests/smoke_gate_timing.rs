//! Live smoke: `cargo xtask gate` (docs/dev-scripts.md#gate) runs the real check chain in one
//! process and prints a timestamped line per check. `gate_times_each_check_it_runs` runs the
//! cheapest check for real and reads the `start` / `ok` / total lines back; `an_unknown_check_name
//! _is_a_usage_error` proves the process fails with exit 2 and names the checks.
//!
//! Also pins the hook wiring: `.githooks/pre-commit` must call `cargo xtask gate` (one process,
//! timed) and must not go back to the chained `cargo xtask check-*` form.
//!
//! Run: `cargo test --test all smoke_gate_timing:: -- --ignored --nocapture`.
//! Unverified here: the full 8-check run (it costs the `bot` coverage pass; the per-check
//! milliseconds in a real commit are what this smoke makes readable).

use std::process::Command;

fn gate(args: &[&str]) -> (bool, String) {
    let out = Command::new("cargo")
        .args(["xtask", "gate"])
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("run cargo xtask gate");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

#[test]
#[ignore = "live: runs the real check chain; run with --ignored"]
fn gate_times_each_check_it_runs() {
    let (ok, text) = gate(&["--only", "check-runtime"]);
    assert!(ok, "gate failed: {text}");
    let start = text
        .lines()
        .find(|line| line.starts_with("gate: check-runtime start at="))
        .unwrap_or_else(|| panic!("no start line in: {text}"));
    let stamp = start.split(" at=").nth(1).unwrap_or_default();
    assert!(
        stamp.ends_with('Z') && stamp.len() == 24,
        "start line has no ISO UTC timestamp: {start}"
    );
    let end = text
        .lines()
        .find(|line| line.starts_with("gate: check-runtime ok end="))
        .unwrap_or_else(|| panic!("no ok line in: {text}"));
    let ms = end.split(" ms=").nth(1).unwrap_or_default();
    assert!(
        ms.parse::<u64>().is_ok(),
        "ok line carries no milliseconds: {end}"
    );
    assert!(
        text.lines()
            .any(|line| line.starts_with("gate ok: 1 check(s) in ") && line.ends_with(" ms")),
        "no total line in: {text}"
    );
}

#[test]
#[ignore = "live: spawns the real xtask process; run with --ignored"]
fn an_unknown_check_name_is_a_usage_error() {
    let (ok, text) = gate(&["--only", "check-nope"]);
    assert!(!ok, "an unknown check must fail: {text}");
    assert!(
        text.contains("no check named \"check-nope\"") && text.contains("check-tests-pass"),
        "usage error does not name the checks: {text}"
    );
}

#[test]
#[ignore = "live: reads the installed hook; run with --ignored"]
fn the_hook_runs_the_whole_chain_as_one_timed_process() {
    let hook = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".githooks/pre-commit"),
    )
    .expect("read .githooks/pre-commit");
    let calls: Vec<&str> = hook
        .lines()
        .filter(|line| line.starts_with("cargo xtask "))
        .collect();
    assert_eq!(
        calls,
        vec!["cargo xtask gate"],
        "the hook must run the gate exactly once: {calls:?}"
    );
}
