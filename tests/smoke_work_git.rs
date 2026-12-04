//! Live smoke S11.41 (docs/smoke-checks.md, docs/daily-work.md): the git calls `!work` makes
//! (`work::git`) run against real temp repos with the real `git` binary: a clone of a bare origin
//! (branch cut from `origin/main`, untracked files in the diff through a throwaway index, a failed
//! switch carrying git's stderr) and a fresh repo without origin or commit (fetch and diff
//! failures). No Discord, no Azure DevOps. Unverified: the 120 s git timeout kill.
//! Run: `cargo test --test all smoke_work_git:: -- --ignored --nocapture`.

use std::path::{Path, PathBuf};
use std::process::Command;

use bot::work::git as wgit;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git on PATH");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A clone of a bare origin with one commit on `main`.
fn clone_with_origin(root: &Path) -> PathBuf {
    let origin = root.join("origin.git");
    let clone = root.join("clone");
    git(
        root,
        &[
            "init",
            "--bare",
            "-q",
            "-b",
            "main",
            origin.to_str().unwrap(),
        ],
    );
    git(
        root,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    for (k, v) in [
        ("user.email", "t@example.com"),
        ("user.name", "t"),
        ("core.autocrlf", "false"),
    ] {
        git(&clone, &["config", k, v]);
    }
    std::fs::write(clone.join("a.txt"), "one\n").unwrap();
    git(&clone, &["checkout", "-q", "-b", "main"]);
    git(&clone, &["add", "-A"]);
    git(&clone, &["commit", "-q", "-m", "init"]);
    git(&clone, &["push", "-q", "origin", "main"]);
    clone
}

#[test]
#[ignore = "live: real git on temp repos; run with --ignored"]
fn work_git_branch_diff_and_failures_on_real_repos() {
    let tmp = tempfile::tempdir().unwrap();
    let clone = clone_with_origin(tmp.path());
    let dir = clone.to_str().unwrap();

    assert!(wgit::is_clean(dir).unwrap());
    let sha = wgit::create_branch(dir, "main", "fix/smoke").unwrap();
    assert!(!sha.is_empty());
    assert_eq!(wgit::current_branch(dir).unwrap(), "fix/smoke");
    assert!(wgit::branch_exists(dir, "fix/smoke"));
    let err = wgit::create_branch(dir, "main", "fix/smoke").unwrap_err();
    assert!(
        err.starts_with("git switch --create fix/smoke origin/main failed: "),
        "{err}"
    );

    std::fs::write(clone.join("a.txt"), "two\n").unwrap();
    std::fs::write(clone.join("new.txt"), "fresh\n").unwrap();
    assert!(!wgit::is_clean(dir).unwrap());
    let (stat, full) = wgit::diff_report(dir).unwrap();
    assert!(stat.contains("a.txt") && stat.contains("new.txt"), "{stat}");
    assert!(full.contains("+fresh") && full.contains("+two"), "{full}");
    assert_eq!(git(&clone, &["diff", "--cached", "--name-only"]), "");

    let fresh = tmp.path().join("fresh");
    std::fs::create_dir_all(&fresh).unwrap();
    git(&fresh, &["init", "-q", "-b", "main"]);
    let fresh_dir = fresh.to_str().unwrap();
    assert!(wgit::is_clean(fresh_dir).unwrap());
    let err = wgit::create_branch(fresh_dir, "main", "fix/y").unwrap_err();
    assert!(err.starts_with("git fetch origin main failed: "), "{err}");
    std::fs::write(fresh.join("x.txt"), "x\n").unwrap();
    let err = wgit::diff_report(fresh_dir).unwrap_err();
    assert!(err.starts_with("git diff HEAD --stat failed: "), "{err}");

    let missing = tmp.path().join("missing");
    let err = wgit::is_clean(missing.to_str().unwrap()).unwrap_err();
    assert!(err.starts_with("git status --porcelain: "), "{err}");
    println!("work::git smoke ok, branch sha {sha}");
}
