//! Live smoke: the coverage gate itself runs on the real repo (docs/dev-scripts.md#check-tests-pass).
//! `coverage_gate_runs_on_the_real_repo`: a clean tree stages no source, so the gate passes without
//! running cargo. `the_gate_runs_a_tiny_package_under_the_caps`: a throwaway git repo with one tiny
//! crate proves the capped `cargo llvm-cov` (job object: 4 cores, 1 build job, 6 GB) really runs a
//! package's tests and gates on its coverage. `a_build_failure_quotes_the_rustc_error`: a staged
//! change that does not compile fails the gate with the real `error[E0425]` line, not a
//! `Compiling thiserror` progress line (2026-11-15).
//!
//! Run: `cargo test --test all smoke_coverage:: -- --ignored --nocapture`.
//! Unverified here: the cap values themselves (a 4-job run needs the `bot` package to blow up -
//! docs/git-hooks-env.md has that measurement); this smoke proves the capped path runs at all.

use std::path::Path;
use std::process::{Command, Stdio};

#[test]
#[ignore = "live: runs the gate on the real repo; run with --ignored"]
fn coverage_gate_runs_on_the_real_repo() {
    let out = Command::new("cargo")
        .args(["xtask", "check-tests-pass"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("run cargo xtask check-tests-pass");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "gate failed: {stdout}{stderr}");
    assert!(
        stdout.contains("check-tests-pass ok"),
        "unexpected output: {stdout}{stderr}"
    );
}

/// A `git` call on the throwaway repo; `GIT_*` cleared so it never touches this checkout
/// (docs/git-hooks-env.md).
fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-C", dir.to_string_lossy().as_ref()])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_WORK_TREE")
        .output()
        .expect("git spawn");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[ignore = "live: builds and runs llvm-cov on a throwaway crate; run with --ignored"]
fn the_gate_runs_a_tiny_package_under_the_caps() {
    let (_tmp, stdout, stderr, ok) = gate_on_mini(
        "pub fn one() -> u8 {\n    1\n}\n\npub fn two() -> u8 {\n    2\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn it_works() {\n        assert_eq!(super::one(), 1);\n        assert_eq!(super::two(), 2);\n    }\n}\n",
    );
    assert!(ok, "the gate failed: {stdout}\n{stderr}");
    assert!(
        stdout.contains("check-tests-pass ok: mini"),
        "the capped run did not gate the package: {stdout}"
    );
    assert!(
        stdout.contains("pass 1/1 (100%)"),
        "the package's tests did not run under coverage: {stdout}"
    );
}

#[test]
#[ignore = "live: builds a throwaway crate that does not compile; run with --ignored"]
fn a_build_failure_quotes_the_rustc_error() {
    let (_tmp, stdout, stderr, ok) = gate_on_mini(
        "pub fn one() -> u8 {\n    missing_value\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn it_works() {\n        assert_eq!(super::one(), 1);\n    }\n}\n",
    );
    let all = format!("{stdout}{stderr}");
    assert!(!ok, "a broken build passed the gate: {all}");
    let line = all
        .lines()
        .find(|l| l.contains("cargo llvm-cov failed"))
        .unwrap_or_else(|| panic!("no cargo failure line: {all}"));
    assert!(line.contains("error[E0425]"), "not the rustc error: {line}");
    assert!(!line.contains("Compiling"), "a progress line: {line}");
}

#[test]
#[ignore = "live: builds a throwaway crate with macro and const lines; run with --ignored"]
fn a_file_with_macro_and_const_lines_clears_the_region_head() {
    // Owner gate A (2026-11-21) end to end on the real binary: a file carrying the shapes llvm-cov
    // opens extra regions for (a multi-line `const` initializer, a `macro_rules!` invocation in
    // covered code) must clear the region head through `exempt_lines`. The artifact itself is
    // measured on the real tree, not here: `crates/bot/src/backends/harness_turn.rs` was 77.3%
    // raw regions against 80.9% lines at `main` 2026-11-21 (54% of the misses on `tracing::`
    // lines that a log-capturing test proves run), a mini crate reproduces neither shape's miss.
    let (_tmp, stdout, stderr, ok) = gate_on_mini(
        "const TABLE: &[u8] = &[\n    1,\n    2,\n];\n\nmacro_rules! level {\n    ($n:expr) => {\n        match $n {\n            0 => \"off\",\n            1 => \"on\",\n            _ => \"other\",\n        }\n    };\n}\n\npub fn one() -> &'static str {\n    level!(0)\n}\n\npub fn two() -> u8 {\n    TABLE.len() as u8\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn it_works() {\n        assert_eq!(super::one(), \"off\");\n        assert_eq!(super::two(), 2);\n    }\n}\n",
    );
    let all = format!("{stdout}{stderr}");
    assert!(ok, "const-only misses failed the gate: {all}");
    assert!(stdout.contains("check-tests-pass ok: mini"), "{all}");
    assert!(
        !all.contains("regions (stmts, macro/const misses excluded) coverage"),
        "the region head still failed: {all}"
    );
}

#[test]
#[ignore = "live: builds a throwaway crate with multi-line macro invocation lines; run with --ignored"]
fn a_file_whose_misses_are_macro_invocation_lines_clears_the_line_head() {
    // Owner 2026-11-22, same rule as the region head: a file whose only misses are the
    // invocation lines of a multi-line macro call (llvm-cov reports them at 0 while the
    // statement runs; `crates/bot/src/worktree_handoff.rs` was ~85 such lines) must clear the
    // LINE head through `exempt_lines`. A gate that still counted them would print the line
    // head's failure; the fixed gate prints `check-tests-pass ok`.
    let (_tmp, stdout, stderr, ok) = gate_on_mini(
        "pub fn loud(n: u8) -> u8 {\n    println!(\n        \"n = {}\",\n        n\n    );\n    n\n}\n\npub fn two() -> u8 {\n    2\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn it_works() {\n        assert_eq!(super::loud(1), 1);\n        assert_eq!(super::two(), 2);\n    }\n}\n",
    );
    let all = format!("{stdout}{stderr}");
    assert!(ok, "macro-invocation-line misses failed the gate: {all}");
    assert!(stdout.contains("check-tests-pass ok: mini"), "{all}");
    assert!(
        !all.contains(" line coverage "),
        "the line head still failed: {all}"
    );
}

/// Commits a tiny `mini` crate in a throwaway repo, stages `lib_after` as its new `src/lib.rs`,
/// and runs this checkout's `check-tests-pass` there: (repo guard, stdout, stderr, success).
fn gate_on_mini(lib_after: &str) -> (tempfile::TempDir, String, String, bool) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname = \"mini\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/lib.rs"),
        "pub fn one() -> u8 {\n    1\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn it_works() {\n        assert_eq!(super::one(), 1);\n    }\n}\n",
    )
    .unwrap();
    git(dir, &["init", "-q"]);
    git(dir, &["add", "Cargo.toml", "src/lib.rs"]);
    git(
        dir,
        &[
            "-c",
            "user.email=smoke@example.com",
            "-c",
            "user.name=smoke",
            "commit",
            "-qm",
            "init",
        ],
    );
    // A staged source change is what the gate looks for.
    std::fs::write(dir.join("src/lib.rs"), lib_after).unwrap();
    git(dir, &["add", "src/lib.rs"]);

    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = Command::new(env!("CARGO"))
        .args([
            "run",
            "-q",
            "--manifest-path",
            repo.join("Cargo.toml").to_string_lossy().as_ref(),
            "-p",
            "xtask",
            "--",
            "check-tests-pass",
        ])
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .expect("cargo run for the gate");
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    println!("--- gate\n{stdout}\n{stderr}");
    (tmp, stdout, stderr, out.status.success())
}
