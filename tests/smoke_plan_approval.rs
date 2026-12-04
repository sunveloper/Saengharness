//! Live smoke S11.7 (docs/smoke-checks.md, docs/harness.md#plan-approval): a real DeepSeek
//! harness turn through `Backends::run` (real spawn) is told to plan and present the plan with
//! `ask_user` (the `exit_plan_mode` tool's replacement); the run's ask_user event is stashed
//! (`take_asks`), and `GateStore::from_ask_events` on a real bot.db parks it as an open gate
//! holding the plan with the approve / revise options; the owner's answer resolves it into the
//! resume prompt.
//! Needs what `smoke_harness_rollover` needs (DeepSeek key). No Discord.
//! Module `smoke_plan_approval` in `tests/all.rs` (was `smoke_exit_plan_mode` until plan A1).
//! Run: `cargo test --test all smoke_plan_approval:: -- --ignored --nocapture`.

use bot::gate::{GateStore, Status};

use crate::smoke_harness_rollover::{CID, rig_with};

#[test]
#[ignore = "live: real z.ai GLM turn; run with --ignored"]
fn a_real_plan_turn_parks_an_approval_gate() {
    let rig = rig_with(&[], &[]);
    let reply = rig.turn(
        "smoke-s11-7",
        "Plan (do not implement) adding a README.md with a one-line description to this empty folder: two numbered steps. Present the plan for approval with the ask_user tool: one question holding the plan, options \"Approve\" and \"Revise\". Then end your turn.",
    );
    let asks = rig.backends.take_asks(CID);
    println!("reply {reply:?}\nasks {asks:?}");
    assert_eq!(asks.len(), 1, "no plan ask: {reply}");
    let db = tempfile::tempdir().unwrap();
    let conn = common::store::open(&db.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let store = GateStore::new(conn);
    let gate = store
        .from_ask_events("smoke-repo", CID, &asks)
        .expect("gate opened");
    assert!(gate.question.contains("README"), "{}", gate.question);
    assert_eq!(gate.options.len(), 2, "{:?}", gate.options);
    assert_eq!(gate.status, Status::Open);
    let approve = gate.options[0].clone();
    let resumed = store.resume_prompt_for_reply("smoke-repo", CID, &approve);
    assert!(resumed.contains(&approve), "{resumed}");
    assert!(
        store
            .find("smoke-repo", &gate.id)
            .is_some_and(|g| g.status == Status::Resolved)
    );
}
