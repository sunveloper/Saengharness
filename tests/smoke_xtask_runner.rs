//! Live smoke: real `cargo xtask smoke --checks <temp doc>` citing `built_xtask_is_free_to_relink`,
//! which opens the built `target/debug/xtask.exe` for write: Windows refuses that while the image
//! runs (os error 32), as it refuses the relink the install smokes do (S10.5). Passes only when
//! the runner moved its running image to `smoke-runner/` and copied it back
//! (docs/dev-scripts.md#smoke).
//! Run: `cargo test --test all smoke_xtask_runner::smoke_runs_from_a_copy -- --ignored --nocapture`.

use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn built_xtask() -> PathBuf {
    let target =
        std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root().join("target"), PathBuf::from);
    target
        .join("debug")
        .join(format!("xtask{}", std::env::consts::EXE_SUFFIX))
}

/// Inner check, meaningful only under `xtask smoke`; passes alone too.
#[test]
#[ignore = "live: run by smoke_runs_from_a_copy"]
fn built_xtask_is_free_to_relink() {
    let exe = built_xtask();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&exe)
        .unwrap_or_else(|e| panic!("{} held: {e}", exe.display()));
}

#[test]
#[ignore = "live: real cargo xtask smoke"]
fn smoke_runs_from_a_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let doc = tmp.path().join("checks.md");
    std::fs::write(
        &doc,
        "## M10\n- [ ] S10.1 | saengharness/smoke_xtask_runner::built_xtask_is_free_to_relink | inner\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO"))
        .args(["run", "--quiet", "--manifest-path"])
        .arg(root().join("xtask").join("Cargo.toml"))
        .args(["--", "smoke", "--checks"])
        .arg(&doc)
        .current_dir(root())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!("--- xtask smoke: {}\n{text}", out.status);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("S10.1 ok"), "{text}");
    assert!(
        built_xtask()
            .parent()
            .unwrap()
            .join("smoke-runner")
            .join(built_xtask().file_name().unwrap())
            .is_file()
    );
    let ticked = std::fs::read_to_string(&doc).unwrap();
    assert!(ticked.starts_with("## M10\n- [x] S10.1 |"), "{ticked}");
}

/// Real `cargo xtask smoke --checks <temp doc>` over one cheap real smoke row (the `ping` child
/// in the process snapshot) plus a failing-by-absence row: the passing row is ticked with a
/// date, the row citing a test that does not exist stays unticked and fails the run.
#[test]
#[ignore = "live: real cargo xtask smoke over a real smoke row"]
fn smoke_ticks_a_real_row_and_leaves_a_missing_one() {
    let tmp = tempfile::tempdir().unwrap();
    let doc = tmp.path().join("checks.md");
    let real =
        "saengharness/smoke_process::a_real_child_shows_in_the_snapshot_as_a_lowercase_basename";
    std::fs::write(
        &doc,
        format!(
            "## M11\n- [ ] S11.1 | {real} | child in snapshot\n\
             - [ ] S11.2 | saengharness/smoke_process::no_such_smoke | absent\n"
        ),
    )
    .unwrap();
    let out = Command::new(env!("CARGO"))
        .args(["run", "--quiet", "--manifest-path"])
        .arg(root().join("xtask").join("Cargo.toml"))
        .args(["--", "smoke", "--checks"])
        .arg(&doc)
        .current_dir(root())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!("--- xtask smoke: {}\n{text}", out.status);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("S11.1 ok"), "{text}");
    assert!(text.contains("S11.2 FAILED"), "{text}");
    let ticked = std::fs::read_to_string(&doc).unwrap();
    let lines: Vec<&str> = ticked.lines().collect();
    assert!(
        lines[1].starts_with(&format!("- [x] S11.1 | {real} | child in snapshot | 20")),
        "{ticked}"
    );
    assert_eq!(
        lines[2],
        "- [ ] S11.2 | saengharness/smoke_process::no_such_smoke | absent"
    );
}

/// Inner check for `owner_rows_pass_and_a_failed_row_prints_its_panic`: always fails with a
/// marker the runner must print.
#[test]
#[ignore = "live: run by owner_rows_pass_and_a_failed_row_prints_its_panic"]
fn always_panics_with_a_marker() {
    panic!("S11.99 marker panic");
}

/// S11.99 (2026-11-01): a real `cargo xtask smoke --through M9`: an `owner` row lists as
/// `owner` and fails nothing; a failing smoke row prints its own panic (not cargo's
/// `error: test failed`), which the S9.1 sweep failure lacked.
#[test]
#[ignore = "live: real cargo xtask smoke over an owner row and a failing row"]
fn owner_rows_pass_and_a_failed_row_prints_its_panic() {
    let tmp = tempfile::tempdir().unwrap();
    let run = |text: &str| {
        let doc = tmp.path().join("checks.md");
        std::fs::write(&doc, text).unwrap();
        let out = Command::new(env!("CARGO"))
            .args(["run", "--quiet", "--manifest-path"])
            .arg(root().join("xtask").join("Cargo.toml"))
            .args(["--", "smoke", "--through", "M9", "--checks"])
            .arg(&doc)
            .current_dir(root())
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        println!("--- xtask smoke: {}\n{text}", out.status);
        (out.status.code(), text)
    };
    let (code, text) = run("## M9\n- [ ] S9.2 | owner | soak\n");
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("S9.2 owner"), "{text}");
    let (code, text) = run("## M9\n- [ ] S9.2 | owner | soak\n\
         - [ ] S9.9 | saengharness/smoke_xtask_runner::always_panics_with_a_marker | fails\n");
    assert_eq!(code, Some(1), "{text}");
    let printed = text
        .lines()
        .skip_while(|l| !l.starts_with("S9.9 FAILED"))
        .nth(1)
        .unwrap_or_default();
    assert!(
        printed.contains("S11.99 marker panic") && printed.contains("smoke_xtask_runner.rs"),
        "{text}"
    );
}
