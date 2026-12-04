//! Live smoke S11.17 (docs/smoke-checks.md): `saengharness ctx` (docs/ctx.md#saengharness-ctx-ctxclirs)
//! on real output. The built exe runs `git log` over this real checkout (far over the intent size)
//! with an intent naming a real commit subject; then `ctx search` finds the same commit by source
//! id, and `ctx file` sandboxes this repo's `Cargo.lock`. Asserts: the note names the indexed
//! source, the hit carries the subject, the raw log stays out. No account needed.
//! Run: `cargo test --test all smoke_ctx_cli:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::Command;
use std::time::Instant;

fn ctx(dir: &Path, args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .arg("ctx")
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("SAENGHARNESS_CTX_DB", dir.join("ctx.db"))
        .env("SAENGHARNESS_CTX_SESSION", "smoke")
        .env("SAENGHARNESS_CTX_INTENT_BYTES", "2000")
        .env_remove("SAENGHARNESS_CTX_EXE")
        .env_remove(common::log::LOGS_DIR_ENV)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

#[test]
#[ignore = "live: real git log through the built exe; run with --ignored"]
fn real_git_log_is_indexed_matched_and_searchable() {
    let tmp = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let (code, out) = ctx(
        tmp.path(),
        &[
            "run",
            "--intent",
            "check-silent baseline",
            "--",
            "git log --format='%h %s'",
        ],
    );
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("indexed as source #1. More: "), "{out}");
    assert!(out.contains("--- #1 run: git log"), "{out}");
    assert!(out.to_lowercase().contains("check-silent"), "{out}");
    assert!(out.len() < 8000, "{} bytes came back", out.len());

    let (code, found) = ctx(tmp.path(), &["search", "check-silent", "--source", "1"]);
    assert_eq!(code, 0, "{found}");
    assert!(
        found.starts_with("## check-silent\n--- #1 run: git log"),
        "{found}"
    );

    let (code, lock) = ctx(tmp.path(), &["file", "Cargo.lock", "--intent", "rusqlite"]);
    assert_eq!(code, 0, "{lock}");
    assert!(lock.contains("--- #2 file: "), "{lock}");
    assert!(lock.contains("rusqlite"), "{lock}");
    println!(
        "ctx smoke: run {} B, search {} B, file {} B in {:?}",
        out.len(),
        found.len(),
        lock.len(),
        started.elapsed()
    );
}

/// S11.39: `ctx run` through the built exe on real child processes (the `ctx::exec` runner):
/// stdout and stderr merged in arrival order with the exit code passed through, then a sleeping
/// child killed at the deadline (exit 124, output so far kept).
#[test]
#[ignore = "live: real bash children through the built exe; run with --ignored"]
fn real_children_merge_stderr_pass_exit_codes_and_die_at_the_deadline() {
    let tmp = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let (code, out) = ctx(
        tmp.path(),
        &["run", "--", "echo first; echo second >&2; exit 7"],
    );
    assert_eq!(code, 7, "{out}");
    assert_eq!(out.replace("\r\n", "\n"), "first\nsecond\n");

    let killed = Instant::now();
    let (code, out) = ctx(
        tmp.path(),
        &["run", "--timeout", "1", "--", "echo before; sleep 60"],
    );
    assert_eq!(code, 124, "{out}");
    assert!(out.contains("before"), "{out}");
    assert!(out.contains("command timed out after 1s"), "{out}");
    assert!(killed.elapsed().as_secs() < 30, "{:?}", killed.elapsed());
    println!(
        "ctx exec smoke: merged run + deadline kill in {:?}",
        started.elapsed()
    );
}
