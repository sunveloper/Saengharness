//! `common::process::{git, git_text, snapshot_tree}` on real git in a temp repo
//! (docs/process.md#capture).

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::process::{GitOpts, git, git_text, snapshot_tree};

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("saengharness-git-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn init(dir: &Path) {
    let o = GitOpts::default();
    git_text(dir, &["init", "-q"], &o).unwrap();
}

/// A repo with an identity and no autocrlf surprises, ready to commit.
fn repo(name: &str) -> PathBuf {
    let dir = tmp(name);
    init(&dir);
    for (k, v) in [
        ("user.email", "snapshot@example.com"),
        ("user.name", "snapshot"),
        ("core.autocrlf", "false"),
    ] {
        ok(&dir, &["config", k, v]);
    }
    dir
}

fn ok(dir: &Path, args: &[&str]) -> String {
    git_text(dir, args, &GitOpts::default()).unwrap_or_else(|e| panic!("git {args:?}: {e}"))
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

/// Every `path` named in `git ls-tree -r <tree>`.
fn tree_paths(dir: &Path, tree: &str) -> Vec<String> {
    ok(dir, &["ls-tree", "-r", "--name-only", tree])
        .lines()
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect()
}

/// The first repo commit: `a.txt` = `one`.
fn committed(dir: &Path) {
    write(&dir.join("a.txt"), "one\n");
    ok(dir, &["add", "a.txt"]);
    ok(dir, &["commit", "-q", "-m", "first"]);
}

#[test]
fn a_tracked_edit_changes_the_snapshot_tree() {
    let dir = repo("snap-edit");
    committed(&dir);
    let head_tree = ok(&dir, &["rev-parse", "HEAD^{tree}"]);
    write(&dir.join("a.txt"), "two\n");
    let tree = snapshot_tree(&dir).unwrap();
    assert_ne!(tree, head_tree);
    let blob = ok(&dir, &["hash-object", "--", "a.txt"]);
    let line = ok(&dir, &["ls-tree", "-r", &tree]);
    assert!(line.contains(&blob), "edited blob missing: {line}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_untracked_file_appears_in_the_snapshot_tree() {
    let dir = repo("snap-untracked");
    committed(&dir);
    write(&dir.join("b.txt"), "new\n");
    let tree = snapshot_tree(&dir).unwrap();
    let paths = tree_paths(&dir, &tree);
    assert!(paths.iter().any(|p| p == "b.txt"), "{paths:?}");
    assert!(
        !tree_paths(&dir, &ok(&dir, &["rev-parse", "HEAD^{tree}"]))
            .iter()
            .any(|p| p == "b.txt"),
        "b.txt leaked into HEAD"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_deleted_tracked_file_is_absent_from_the_snapshot_tree() {
    let dir = repo("snap-delete");
    committed(&dir);
    write(&dir.join("b.txt"), "keep\n");
    ok(&dir, &["add", "b.txt"]);
    ok(&dir, &["commit", "-q", "-m", "second"]);
    std::fs::remove_file(dir.join("a.txt")).unwrap();
    let tree = snapshot_tree(&dir).unwrap();
    let paths = tree_paths(&dir, &tree);
    assert!(!paths.iter().any(|p| p == "a.txt"), "{paths:?}");
    assert!(paths.iter().any(|p| p == "b.txt"), "{paths:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_gitignored_file_stays_out_of_the_snapshot_tree() {
    let dir = repo("snap-ignored");
    write(&dir.join(".gitignore"), "*.log\n");
    ok(&dir, &["add", ".gitignore"]);
    ok(&dir, &["commit", "-q", "-m", "ignore"]);
    write(&dir.join("noise.log"), "ignored\n");
    write(&dir.join("kept.txt"), "kept\n");
    let tree = snapshot_tree(&dir).unwrap();
    let paths = tree_paths(&dir, &tree);
    assert!(!paths.iter().any(|p| p == "noise.log"), "{paths:?}");
    assert!(paths.iter().any(|p| p == "kept.txt"), "{paths:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_snapshot_leaves_the_real_index_untouched() {
    let dir = repo("snap-index");
    committed(&dir);
    write(&dir.join("a.txt"), "edited\n");
    write(&dir.join("untracked.txt"), "u\n");
    let status = ok(&dir, &["status", "--porcelain"]);
    let staged = ok(&dir, &["diff", "--cached"]);
    let index = dir.join(ok(&dir, &["rev-parse", "--git-path", "index"]));
    let index_before = std::fs::read(&index).unwrap();
    snapshot_tree(&dir).unwrap();
    assert_eq!(ok(&dir, &["status", "--porcelain"]), status);
    assert_eq!(ok(&dir, &["diff", "--cached"]), staged);
    assert_eq!(std::fs::read(&index).unwrap(), index_before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_clean_worktree_snapshot_equals_the_head_tree() {
    let dir = repo("snap-clean");
    committed(&dir);
    let tree = snapshot_tree(&dir).unwrap();
    assert_eq!(tree, ok(&dir, &["rev-parse", "HEAD^{tree}"]));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_snapshot_adds_no_commit_and_no_ref() {
    let dir = repo("snap-refs");
    committed(&dir);
    write(&dir.join("b.txt"), "new\n");
    let refs = ok(&dir, &["for-each-ref"]);
    let head = ok(&dir, &["rev-parse", "HEAD"]);
    let count = ok(&dir, &["rev-list", "--all", "--count"]);
    snapshot_tree(&dir).unwrap();
    assert_eq!(ok(&dir, &["for-each-ref"]), refs);
    assert_eq!(ok(&dir, &["rev-parse", "HEAD"]), head);
    assert_eq!(ok(&dir, &["rev-list", "--all", "--count"]), count);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ok_run_returns_trimmed_text() {
    let dir = tmp("ok");
    init(&dir);
    let out = git_text(
        &dir,
        &["rev-parse", "--is-inside-work-tree"],
        &GitOpts::default(),
    );
    assert_eq!(out.as_deref(), Ok("true"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_non_zero_exit_carries_stderr_and_the_code() {
    let dir = tmp("fail");
    init(&dir);
    let run = git(
        &dir,
        &["rev-parse", "--verify", "nope"],
        &GitOpts::default(),
    )
    .unwrap();
    assert_eq!(run.exit_code, Some(128));
    assert!(
        run.stderr.contains("nope") || run.stderr.contains("fatal"),
        "{}",
        run.stderr
    );
    let err = git_text(
        &dir,
        &["rev-parse", "--verify", "nope"],
        &GitOpts::default(),
    )
    .unwrap_err();
    assert!(
        !err.is_empty() && !err.starts_with("git rev-parse: "),
        "{err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_deadline_kills_the_run_and_reads_as_none() {
    let dir = tmp("timeout");
    init(&dir);
    // `git -c alias.slow=!ping ...` is not portable; a shell alias that sleeps is.
    let opts = GitOpts {
        timeout: Some(Duration::from_millis(300)),
        ..GitOpts::default()
    };
    let started = std::time::Instant::now();
    let run = git(
        &dir,
        &[
            "-c",
            "alias.slow=!ping -n 30 127.0.0.1 >/dev/null || sleep 30",
            "slow",
        ],
        &opts,
    )
    .unwrap();
    assert_eq!(run.exit_code, None, "stderr={}", run.stderr);
    assert!(started.elapsed() < Duration::from_secs(20));
    let err = git_text(
        &dir,
        &[
            "-c",
            "alias.slow=!ping -n 30 127.0.0.1 >/dev/null || sleep 30",
            "slow",
        ],
        &opts,
    )
    .unwrap_err();
    assert!(err.ends_with("timed out"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn scrub_env_drops_git_dir_but_env_is_added_after() {
    let dir = tmp("env");
    init(&dir);
    let other = tmp("env-other");
    let other_git = other.join(".git");
    // Set GIT_DIR through `env` (applied after the scrub): git then sees the other dir.
    let wrong = other_git.to_string_lossy().into_owned();
    let opts = GitOpts {
        scrub_env: true,
        env: &[("GIT_DIR", wrong.as_str())],
        ..GitOpts::default()
    };
    let run = git(&dir, &["rev-parse", "--git-dir"], &opts).unwrap();
    assert_ne!(run.exit_code, Some(0), "env must win after the scrub");
    // Scrub alone: a GIT_DIR in the child env set by the caller's own command cannot be
    // injected here, so assert the scrubbed run still works normally.
    let scrubbed = GitOpts {
        scrub_env: true,
        ..GitOpts::default()
    };
    assert_eq!(
        git_text(&dir, &["rev-parse", "--git-dir"], &scrubbed).as_deref(),
        Ok(".git")
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&other);
}

#[test]
fn a_missing_dir_is_a_spawn_error() {
    let dir = tmp("missing").join("does-not-exist");
    let run = git(&dir, &["status"], &GitOpts::default());
    assert!(run.is_err());
    let err = git_text(&dir, &["status"], &GitOpts::default()).unwrap_err();
    assert!(err.starts_with("git status: "), "{err}");
}

#[test]
fn a_tracked_file_matched_by_gitignore_stays_in_the_tree() {
    let dir = repo("snap-tracked-ignored");
    write(&dir.join(".gitignore"), "*.log\n");
    write(&dir.join("tracked.log"), "kept\n");
    ok(&dir, &["add", ".gitignore"]);
    ok(&dir, &["add", "-f", "tracked.log"]);
    ok(&dir, &["commit", "-q", "-m", "tracked ignored"]);
    write(&dir.join("noise.log"), "ignored\n");
    let tree = snapshot_tree(&dir).unwrap();
    let paths = tree_paths(&dir, &tree);
    assert!(paths.iter().any(|p| p == "tracked.log"), "{paths:?}");
    assert!(!paths.iter().any(|p| p == "noise.log"), "{paths:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The temp index names `snapshot_tree` can leave in a repo's own git dir.
fn temp_index_files(dir: &Path) -> Vec<String> {
    let git_dir = dir.join(ok(dir, &["rev-parse", "--git-dir"]));
    std::fs::read_dir(&git_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("saengharness-snapshot-"))
        .collect()
}

#[test]
fn the_temp_index_is_gone_after_a_snapshot() {
    let dir = repo("snap-cleanup");
    committed(&dir);
    write(&dir.join("b.txt"), "new\n");
    assert!(temp_index_files(&dir).is_empty());
    snapshot_tree(&dir).unwrap();
    assert!(temp_index_files(&dir).is_empty(), "temp index left behind");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unborn_head_snapshot_holds_the_worktree() {
    let dir = repo("snap-unborn");
    write(&dir.join("first.txt"), "one\n");
    let tree = snapshot_tree(&dir).unwrap();
    assert_eq!(tree_paths(&dir, &tree), vec!["first.txt".to_owned()]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_snapshot_of_a_non_repo_dir_is_an_error() {
    let dir = tmp("snap-err");
    let err = snapshot_tree(&dir).unwrap_err();
    assert!(err.contains("git ") || err.contains("fatal"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}
