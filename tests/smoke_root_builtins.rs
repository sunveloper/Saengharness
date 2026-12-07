//! Live smoke of the bin's harness-seam unit tests (`harness_builtins::tests`): the
//! real bin unittests binary runs all 15 of them under `RUST_TEST_THREADS=1` — the serial mode the
//! coverage gate runs in, where the adapters' per-turn env scrubbing and the process-global
//! seams behave exactly as gated. Real tool construction, a real wakeup row and a real
//! curated memory add on a temp bot DB; the memory API, REA and agy stay unreachable on
//! purpose (their round trips are the `smoke_memory_*`/`smoke_craft`/`smoke_subagent_tool` lives).
//! Run: `cargo test -p saengharness --test all smoke_root_builtins:: -- --ignored --nocapture`.

use std::process::Command;

const TESTS: [&str; 15] = [
    "harness_builtins::tests::curated_memory_tool_reports_a_store_error_as_a_warning",
    "harness_builtins::tests::curated_memory_tool_saves_an_add_on_the_bot_db",
    "harness_builtins::tests::host_tools_offer_a_tool_per_set_env",
    "harness_builtins::tests::host_tools_stay_inert_without_turn_env",
    "harness_builtins::tests::install_wires_host_tools_and_read_gate_once",
    "harness_builtins::tests::memory_tool_answers_the_api_failure_text",
    "harness_builtins::tests::prompt_hook_appends_the_gate_only_on_a_pressed_review_turn",
    "harness_builtins::tests::prompt_hook_is_silent_when_the_nudge_is_off",
    "harness_builtins::tests::read_gate_fails_open_when_the_context_file_is_missing",
    "harness_builtins::tests::read_gate_fails_open_without_turn_env",
    "harness_builtins::tests::read_gate_passes_paths_to_the_context_when_present",
    "harness_builtins::tests::rea_tool_reports_the_gateway_failure_as_an_answer",
    "harness_builtins::tests::subagent_tool_rejects_an_empty_prompt",
    "harness_builtins::tests::wakeup_tool_reports_a_store_failure_as_a_warning",
    "harness_builtins::tests::wakeup_tool_schedules_into_the_bot_db",
];

#[test]
#[ignore = "live: real builtin-seams unit tests, serial"]
fn builtin_seams_pass_under_serial_test_threads() {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut args = vec![
        "test".to_string(),
        "-p".to_string(),
        "saengharness".to_string(),
        "--bin".to_string(),
        "saengharness".to_string(),
        "--".to_string(),
        "--exact".to_string(),
    ];
    args.extend(TESTS.iter().map(|t| (*t).to_string()));
    let status = Command::new(cargo)
        .args(&args)
        .env("RUST_TEST_THREADS", "1")
        .status()
        .expect("spawn cargo test");
    assert!(
        status.success(),
        "serial builtin-seams tests failed: {status}"
    );
}
