//! One test binary per package (docs/dev-scripts.md#test-layout): every `tests/*.rs` is a
//! module here; `cargo xtask check-tests` fails when one is missing.

/// The process-wide switches this binary's tests read or set — `SAENGHARNESS_ORCH_MAIN_ONLY(_REPOS)`,
/// `SAENGHARNESS_ORCH_MERGE_APPROVED`, `SAENGHARNESS_ORCH_MERGE_MAIN` — are shared by every test in this
/// binary, which runs them in parallel: every test that sets or reads one holds this lock for its
/// whole run, so no test sees another test's value. Every `merge_main` test holds it (through
/// `call_main`, `call_main_repo`, `call_approved` or its own guard), so no two `merge_main` calls
/// overlap and none overlaps a test setting these values; a main-only test's seam is thread-local,
/// so a `merge_main` test on another thread cannot observe it (reviewer W5/R1 D1).
pub static MAIN_ONLY_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// [`MAIN_ONLY_ENV_LOCK`], poison-tolerantly. The holders are async tests, so each carries
/// `#[allow(clippy::await_holding_lock, reason = ..)]`.
pub fn main_only_lock() -> std::sync::MutexGuard<'static, ()> {
    MAIN_ONLY_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Main-only mode for one test through the thread-local seam
/// ([`harness::shell_guard::main_only_for_test`]), cleared on drop (also on a panic: libtest reuses
/// the thread for the next test). Prefer it to setting `SAENGHARNESS_ORCH_MAIN_ONLY`: that flag is
/// process-wide, so a set window puts every test running beside it in main-only mode. No test in
/// this binary uses `flavor = "multi_thread"`, so a test future cannot migrate to another thread:
/// the seam can neither leak onto one nor be read from one (reviewer W5/R1 D1).
pub struct MainOnly;

impl Drop for MainOnly {
    fn drop(&mut self) {
        harness::shell_guard::main_only_for_test(None);
    }
}

/// Main-only on for this test's thread: bind it (`let _mo = main_only_seam();`).
pub fn main_only_seam() -> MainOnly {
    harness::shell_guard::main_only_for_test(Some(true));
    MainOnly
}

/// In-place workspace for one test through the thread-local seam
/// ([`harness::shell_guard::in_place_for_test`]), cleared on drop like [`MainOnly`].
pub struct InPlace;

impl Drop for InPlace {
    fn drop(&mut self) {
        harness::shell_guard::in_place_for_test(None);
    }
}

/// In-place on for this test's thread: bind it (`let _ip = in_place_seam();`).
pub fn in_place_seam() -> InPlace {
    harness::shell_guard::in_place_for_test(Some(true));
    InPlace
}

mod agent_loop;
mod approval;
mod brief;
mod brief_wiring;
mod compact_history;
mod efficiency;
mod headless;
mod host_tools;
mod language_guard;
mod merge;
mod notebook;
mod policy_guard;
mod policy_strikes;
mod providers;
mod read_gate;
mod roles;
mod shell_guard;
mod sub_agent_models;
mod system_prompt;
mod tools_agents;
mod tools_browser;
mod tools_exec;
mod tools_files;
mod tools_image;
mod tools_listing;
mod tools_session;
mod tools_surf;
mod tools_web;
mod tools_worktree;
