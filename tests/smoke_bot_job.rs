//! Live smoke of the bot-job release path (docs/process.md#bot-job): the real `common`
//! release test under `RUST_TEST_THREADS=1` — the serial mode the coverage gate runs in, which
//! broke the helper's pipe parse (the `pids` text landed mid-line behind libtest's
//! `test <name> ... ` prefix, so the match never fired and the test rode to EOF on the
//! successor ping's whole lifetime). Real ping children, real job, real release.
//! Run: `cargo test -p saengharness --test all smoke_bot_job::release_survives_serial_test_threads -- --ignored --nocapture`.

use std::process::Command;

#[test]
#[ignore = "live: real common JobObject tests, real ping children"]
fn job_object_closes_kill_their_children() {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .args([
            "test",
            "-p",
            "common",
            "--test",
            "all",
            "--",
            "process_job::",
        ])
        .output()
        .expect("spawn cargo test");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "JobObject tests failed:\n{text}");
    assert!(
        text.contains("test result: ok. 6 passed"),
        "expected the 6 process_job tests to run:\n{text}"
    );
}

#[test]
#[ignore = "live: real common bot-job release test, serial"]
fn release_survives_serial_test_threads() {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let status = Command::new(cargo)
        .args([
            "test",
            "-p",
            "common",
            "--test",
            "all",
            "--",
            "--exact",
            "process_bot_job::a_release_kills_the_old_children_and_lets_the_successor_outlive_the_bot",
        ])
        .env("RUST_TEST_THREADS", "1")
        .status()
        .expect("spawn cargo test");
    assert!(
        status.success(),
        "serial bot-job release test failed: {status}"
    );
}
