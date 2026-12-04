//! Live smoke for the tool-loop gap rule (docs/watch.md): the same `task_output` call
//! re-issued every 600 s (the documented blocking wait) goes through the real parser
//! (`tool_signature` -> `find_loop` with real epoch times) without a tool finding, while the
//! same six calls seconds apart still trip. Detector only — no bot env, no Discord.
//! Run: `cargo test --test all smoke_repetition_gap:: -- --ignored --nocapture`.

use bot::repetition::{LoopKind, find_loop, tool_signature};

fn sig() -> bot::repetition::ToolSig {
    tool_signature(
        Some("task_output"),
        &serde_json::json!({"task_id": "bg-1", "wait_seconds": 600}),
    )
}

#[test]
#[ignore = "live: the real detector on real epoch times; run with --ignored"]
fn spaced_task_output_waits_are_healthy_seconds_apart_trips() {
    let sig = sig();
    let spaced: Vec<_> = (0..6).map(|i| (sig.clone(), i as f64 * 600.0)).collect();
    assert_eq!(find_loop("", &spaced), None, "600 s waits are healthy");
    let rapid: Vec<_> = (0..6).map(|i| (sig.clone(), i as f64 * 10.0)).collect();
    let found = find_loop("", &rapid).expect("a loop");
    assert_eq!(found.kind, LoopKind::Tool);
}
