//! Live smoke: the real `.githooks/pre-commit` run by real `git commit` on a temp repo. Proves
//! the hook rejects a commit whose staged test has no staged `tests/smoke_*.rs` or is not a mod
//! of a bundled `tests/all.rs`, or drops an error without a log line (check-silent), or reads a
//! config key missing from `config.example.toml` (check-config), and lets the others through.
//! Second test: the branch rule (check-branch in pre-commit, check-push in `.githooks/pre-push`)
//! against a real bare remote: no direct commit or push on main, branch names YYYY-MM-DD-HHMMSS,
//! a `git merge --no-ff` into main commits and pushes. Third test: `cargo xtask merge <branch>`
//! merges a worktree branch, pushes main, deletes the remote branch, worktree and local branch;
//! a stacked branch takes its merged base along.
//! Fourth: an unformatted staged `.rs` is rejected (check-fmt). Builds xtask once. Run:
//! `cargo test --test all smoke_git_hooks:: -- --ignored --nocapture` (docs/dev-scripts.md#smoke-git-hooks).

use std::path::Path;
use std::process::{Command, Output};
use std::sync::Mutex;

/// The five tests drive real `git commit`/`git push` hooks, each spawning `cargo xtask` —
/// concurrent runs relink the shared xtask.exe while another invocation executes it and fail
/// with "Access is denied" (os error 5). One test at a time, whatever the runner's threads.
static HOOK_RUN: Mutex<()> = Mutex::new(());

/// A work branch name the branch rule accepts.
const BRANCH: &str = "2026-10-26-120000";
/// A work branch that is behind main when pushed (check-push) / conflicts with main (merge).
const CONFLICT: &str = "2026-10-26-120002";
/// A work branch merged after its worktree was removed.
const NO_WORKTREE: &str = "2026-10-26-120003";
/// A work branch cut off `NO_WORKTREE` (stacked): merging it must clean up the base too.
const STACKED: &str = "2026-10-26-120004";
const LIB: &str = "pub fn a() {}\n";
/// `LIB` before rustfmt: check-fmt rejects it.
const MESSY: &str = "pub fn a(){ }\n";
const EXAMPLE: &str = "[saengharness]\nctx = true\n";
const LIB_TESTED: &str = "pub fn a() {}\n#[cfg(test)]\nmod tests {\n    use crate::a;\n    #[test]\n    fn t() { a(); }\n}\n";

fn git(dir: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap()
}

fn commit(dir: &Path, files: &[(&str, &str)], msg: &str) -> (bool, String) {
    for (path, text) in files {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        assert!(git(dir, &["add", path]).status.success());
    }
    let out = git(dir, &["commit", "-q", "-m", msg]);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!("--- commit {msg:?}: {}\n{text}", out.status);
    (out.status.success(), text)
}

/// A temp repo on branch `main` whose hooks are this checkout's `.githooks`, `cargo xtask`
/// aliased to this checkout's xtask.
fn hooked_repo(dir: &Path) {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert!(git(dir, &["init", "-q", "-b", "main"]).status.success());
    // check-author takes the owner's address only: the one this checkout commits with.
    let mail = git(repo, &["config", "user.email"]).stdout;
    let mail = String::from_utf8(mail).unwrap();
    for (key, value) in [("user.name", "smoke"), ("user.email", mail.trim())] {
        assert!(git(dir, &["config", key, value]).status.success());
    }
    let hooks = repo.join(".githooks");
    let hooks = hooks.to_str().unwrap();
    assert!(
        git(dir, &["config", "core.hooksPath", hooks])
            .status
            .success()
    );
    let manifest = repo.join("xtask").join("Cargo.toml");
    let alias = format!(
        "[alias]\nxtask = [\"run\", \"--quiet\", \"--manifest-path\", {:?}, \"--\"]\n",
        manifest.to_str().unwrap()
    );
    std::fs::create_dir_all(dir.join(".cargo")).unwrap();
    std::fs::write(dir.join(".cargo").join("config.toml"), alias).unwrap();
    // The fixtures are one-line Rust: check-fmt (rustfmt reads this from the cwd) passes them
    // here; `pre_commit_rejects_an_unformatted_rs_file` deletes it to test check-fmt itself.
    std::fs::write(dir.join("rustfmt.toml"), "disable_all_formatting = true\n").unwrap();
}

#[test]
#[ignore = "live: real git + cargo xtask; run with --ignored"]
fn pre_commit_rejects_a_test_without_a_smoke() {
    let _hook_run = HOOK_RUN.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    hooked_repo(dir);
    assert!(git(dir, &["checkout", "-q", "-b", BRANCH]).status.success());

    let (ok, text) = commit(
        dir,
        &[("config.example.toml", EXAMPLE), ("src/lib.rs", LIB)],
        "no test",
    );
    assert!(ok, "hook rejected a commit without tests: {text}");
    assert!(
        !text.contains("check-smoke"),
        "hook ran check-smoke (manual only since owner 2026-11-27): {text}"
    );
    // check-runtime scans the checkout xtask is built from (`util::repo_root`), not this temp
    // repo: its rejections are unit-tested in `check_runtime`; here the hook must run it.
    assert!(
        text.contains("check-runtime ok: "),
        "hook did not run check-runtime: {text}"
    );

    let (ok, text) = commit(dir, &[("src/lib.rs", LIB_TESTED)], "test only");
    assert!(!ok, "hook let a test through without a smoke");
    assert!(
        text.contains("src/lib.rs: test changed but no tests/smoke_*.rs staged"),
        "wrong rejection reason: {text}"
    );

    // A NUL byte makes git call the file binary; check-smoke must still see the test hunk.
    let binary = "pub fn z() -> char { '\0' }\n#[cfg(test)]\nmod tests {}\n";
    let (ok, text) = commit(dir, &[("src/bin.rs", binary)], "binary-looking test");
    assert!(!ok, "hook let a binary-looking test file through");
    assert!(
        text.contains("src/bin.rs: test changed"),
        "wrong rejection reason: {text}"
    );
    assert!(
        git(dir, &["rm", "-q", "--cached", "src/bin.rs"])
            .status
            .success()
    );
    // The worktree copy must go too: the gate's llvm-cov builds the worktree.
    std::fs::remove_file(dir.join("src").join("bin.rs")).unwrap();

    let smoke = ("tests/smoke_lib.rs", "#[test]\n#[ignore]\nfn live() {}\n");
    let (ok, text) = commit(dir, &[("src/lib.rs", LIB_TESTED), smoke], "test and smoke");
    assert!(ok, "hook rejected a test with its smoke: {text}");
    assert!(text.contains("smoke tests/smoke_lib.rs"), "{text}");

    // A bundled package: a test file that is not a mod of tests/all.rs never compiles.
    let manifest = "[package]
name = \"t\"
edition = \"2021\"
autotests = false

[[test]]
name = \"all\"
path = \"tests/all.rs\"
";
    let orphan = (
        "tests/orphan.rs",
        "#[test]
fn t() {}
",
    );
    // A changed smoke, so check-smoke passes and check-tests decides.
    let smoke = (
        "tests/smoke_lib.rs",
        "#[test]
#[ignore]
fn live2() {}
",
    );
    let files = [
        ("Cargo.toml", manifest),
        (
            "tests/all.rs",
            "mod smoke_lib;
",
        ),
        orphan,
        smoke,
    ];
    let (ok, text) = commit(dir, &files, "orphan test");
    assert!(!ok, "hook let a test outside all.rs through");
    assert!(
        text.contains("tests/orphan.rs: not a mod of tests/all.rs"),
        "{text}"
    );
    let all = (
        "tests/all.rs",
        "mod orphan;
mod smoke_lib;
",
    );
    let (ok, text) = commit(dir, &[all, orphan, smoke], "orphan as a mod");
    assert!(ok, "hook rejected a bundled test: {text}");
    assert!(
        text.contains("check-tests ok: 1 packages, 2 modules"),
        "{text}"
    );

    // check-silent: an error dropped without a log line is rejected until annotated.
    let drop = "pub fn d() {
    let _ = std::fs::remove_file(\"x\");
}
";
    let (ok, text) = commit(dir, &[("src/drop.rs", drop)], "silent drop");
    assert!(!ok, "hook let a silent error drop through");
    assert!(
        text.contains("src/drop.rs:2: let-underscore drops an error without a log line"),
        "{text}"
    );
    let out = Command::new("cargo")
        .args(["xtask", "check-silent", "--list", "src/"])
        .current_dir(dir)
        .output()
        .unwrap();
    let listed = String::from_utf8_lossy(&out.stdout);
    println!(
        "--- check-silent --list src/: {}
{listed}",
        out.status
    );
    assert!(out.status.success(), "{listed}");
    assert!(
        listed.contains(
            "src/drop.rs:2: let-underscore
"
        ),
        "{listed}"
    );
    assert!(
        listed.contains("check-silent: 1 site(s) under src/"),
        "{listed}"
    );
    let drop = "pub fn d() {
    let _ = std::fs::remove_file(\"x\"); // silent-ok: smoke
}
#[cfg(test)]
mod tests {
    use super::d;
    #[test]
    fn t() { d(); }
}
";
    // live2b: a distinct smoke change — content equal to a committed file is not staged, and
    // check-smoke needs a staged smoke next to the drop.rs test module.
    let smoke = ("tests/smoke_lib.rs", "#[test]\n#[ignore]\nfn live2b() {}\n");
    // `mod drop;` in lib.rs: an undeclared file never compiles, and check-tests-pass fails
    // closed on a staged source the coverage report does not name.
    let lib = format!("pub mod drop;\n{LIB_TESTED}");
    let (ok, text) = commit(
        dir,
        &[("src/drop.rs", drop), ("src/lib.rs", &lib), smoke],
        "annotated drop",
    );
    assert!(ok, "hook rejected an annotated drop: {text}");
    assert!(
        text.contains("check-silent ok: 0 baselined site(s)"),
        "{text}"
    );

    // check-config: a hand-made key missing from the example is rejected; listing it there and
    // reading the generated key passes.
    let key = "pub const K: StrKey = StrKey::new(\"SAENGHARNESS_NEW\", \"\");\n";
    let (ok, text) = commit(dir, &[("src/key.rs", key)], "unlisted key");
    assert!(!ok, "hook let an unlisted config key through");
    assert!(
        text.contains("src/key.rs:1: config key SAENGHARNESS_NEW is not in config.example.toml"),
        "{text}"
    );
    let listed = "[saengharness]\nctx = true\nnew = \"\"\n";
    let key = "pub struct Settings;\nimpl Settings {\n    pub fn str(&self, _k: &str) -> String {\n        String::new()\n    }\n}\npub mod keys {\n    pub const SAENGHARNESS_NEW: &str = \"SAENGHARNESS_NEW\";\n}\npub fn k(s: &Settings) -> String {\n    s.str(keys::SAENGHARNESS_NEW)\n}\n#[cfg(test)]\nmod tests {\n    use super::*;\n    #[test]\n    fn t() {\n        k(&Settings);\n    }\n}\n";
    let smoke = ("tests/smoke_lib.rs", "#[test]\n#[ignore]\nfn live3() {}\n");
    let lib = format!("pub mod drop;\npub mod key;\n{LIB_TESTED}");
    let files = [
        ("config.example.toml", listed),
        ("src/key.rs", key),
        ("src/lib.rs", &lib),
        smoke,
    ];
    let (ok, text) = commit(dir, &files, "listed key");
    assert!(ok, "hook rejected a listed key: {text}");
    assert!(text.contains("check-config ok:"), "{text}");
}

#[test]
#[ignore = "live: real git + cargo xtask; run with --ignored"]
fn branch_rule_blocks_direct_main_work_and_bad_names() {
    let _hook_run = HOOK_RUN.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("work");
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.as_path();
    hooked_repo(dir);
    let remote = tmp.path().join("remote.git");
    assert!(
        git(
            tmp.path(),
            &["init", "-q", "--bare", "-b", "main", "remote.git"]
        )
        .status
        .success()
    );
    assert!(
        git(dir, &["remote", "add", "origin", remote.to_str().unwrap()])
            .status
            .success()
    );
    let run = |args: &[&str]| {
        let out = git(dir, args);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        println!(
            "--- git {args:?}: {}
{text}",
            out.status
        );
        (out.status.success(), text)
    };
    std::fs::write(dir.join("config.example.toml"), EXAMPLE).unwrap();
    assert!(git(dir, &["add", "config.example.toml"]).status.success());

    // Direct commit on main: rejected.
    let (ok, text) = run(&["commit", "-q", "-m", "on main"]);
    assert!(!ok, "hook let a direct commit on main through");
    assert!(
        text.contains("direct commit on main is not allowed"),
        "{text}"
    );
    // Seed main past the hooks (fixture only), then a direct push of it: rejected.
    assert!(run(&["commit", "-q", "--no-verify", "-m", "seed"]).0);
    let (ok, text) = run(&["push", "-q", "origin", "main"]);
    assert!(!ok, "hook let a direct commit be pushed to main");
    assert!(text.contains("main takes only merge commits"), "{text}");
    assert!(run(&["push", "-q", "--no-verify", "origin", "main"]).0);

    // Badly named branch: commit and push rejected.
    assert!(run(&["checkout", "-q", "-b", "feature-x"]).0);
    std::fs::write(
        dir.join("a.txt"),
        "a
",
    )
    .unwrap();
    assert!(git(dir, &["add", "a.txt"]).status.success());
    let (ok, text) = run(&["commit", "-q", "-m", "bad name"]);
    assert!(!ok, "hook let a badly named branch commit");
    assert!(
        text.contains("feature-x: branch name must be YYYY-MM-DD-HHMMSS"),
        "{text}"
    );
    assert!(run(&["commit", "-q", "--no-verify", "-m", "bad name"]).0);
    let (ok, text) = run(&["push", "-q", "origin", "feature-x"]);
    assert!(!ok, "hook let a badly named branch be pushed");
    assert!(text.contains("refs/heads/feature-x rejected"), "{text}");

    // Timestamp branch: commit and push pass.
    assert!(run(&["branch", "-q", "-m", BRANCH]).0);
    std::fs::write(
        dir.join("b.txt"),
        "b
",
    )
    .unwrap();
    assert!(git(dir, &["add", "b.txt"]).status.success());
    let (ok, text) = run(&["commit", "-q", "-m", "good name"]);
    assert!(ok, "hook rejected a timestamp branch: {text}");
    assert!(
        text.contains(&format!("check-branch ok: branch {BRANCH}")),
        "{text}"
    );
    let (ok, text) = run(&["push", "-q", "origin", BRANCH]);
    assert!(ok, "hook rejected a timestamp branch push: {text}");

    // Merge --no-ff into main: commits and pushes.
    assert!(run(&["checkout", "-q", "main"]).0);
    let (ok, text) = run(&["merge", "-q", "--no-ff", "-m", "merge", BRANCH]);
    assert!(ok, "merge into main failed: {text}");
    let (ok, text) = run(&["push", "-q", "origin", "main"]);
    assert!(ok, "hook rejected a merge push to main: {text}");
    assert!(text.contains("check-push ok"), "{text}");

    // Work branch behind origin/main: push rejected; rebased, a lease force-push passes.
    assert!(run(&["checkout", "-q", BRANCH]).0);
    std::fs::write(dir.join("e.txt"), "e\n").unwrap();
    assert!(git(dir, &["add", "e.txt"]).status.success());
    assert!(run(&["commit", "-q", "-m", "behind"]).0);
    let (ok, text) = run(&["push", "-q", "origin", BRANCH]);
    assert!(!ok, "hook let a branch behind origin/main be pushed");
    assert!(
        text.contains(&format!("{BRANCH} is behind origin/main")),
        "{text}"
    );
    assert!(run(&["rebase", "-q", "origin/main"]).0);
    let (ok, text) = run(&["push", "-q", "--force-with-lease", "origin", BRANCH]);
    assert!(ok, "hook rejected a rebased branch push: {text}");

    // A fast-forward of main carries the branch's direct commits: rejected.
    assert!(run(&["merge", "-q", "main"]).0);
    std::fs::write(
        dir.join("c.txt"),
        "c
",
    )
    .unwrap();
    assert!(git(dir, &["add", "c.txt"]).status.success());
    assert!(run(&["commit", "-q", "-m", "more"]).0);
    assert!(run(&["checkout", "-q", "main"]).0);
    assert!(run(&["merge", "-q", "--ff-only", BRANCH]).0);
    let (ok, text) = run(&["push", "-q", "origin", "main"]);
    assert!(!ok, "hook let a fast-forward of main through");
    assert!(text.contains("main takes only merge commits"), "{text}");
}

#[test]
#[ignore = "live: real git + cargo xtask; run with --ignored"]
fn merge_task_merges_pushes_and_cleans_up() {
    let _hook_run = HOOK_RUN.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("work");
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.as_path();
    hooked_repo(dir);
    // The worktree sits beside `work`, so the xtask alias moves up to cover both (cargo
    // concatenates alias arrays of nested configs, so it must not stay in `work` too).
    std::fs::rename(dir.join(".cargo"), tmp.path().join(".cargo")).unwrap();
    let remote = tmp.path().join("remote.git");
    let wt = tmp.path().join("wt");
    let run = |at: &Path, args: &[&str]| {
        let out = git(at, args);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        println!("--- git {args:?}: {}\n{text}", out.status);
        (out.status.success(), text)
    };
    let xtask_merge = |branch: &str| {
        let out = Command::new("cargo")
            .args(["xtask", "merge", branch])
            .current_dir(dir)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        println!("--- cargo xtask merge {branch}: {}\n{text}", out.status);
        (out.status.code(), text)
    };
    assert!(
        run(
            tmp.path(),
            &["init", "-q", "--bare", "-b", "main", "remote.git"]
        )
        .0
    );
    assert!(run(dir, &["remote", "add", "origin", remote.to_str().unwrap()]).0);
    std::fs::write(dir.join("config.example.toml"), EXAMPLE).unwrap();
    assert!(run(dir, &["add", "config.example.toml"]).0);
    // Seed main past the hooks (fixture only).
    assert!(run(dir, &["commit", "-q", "--no-verify", "-m", "seed"]).0);
    assert!(run(dir, &["push", "-q", "--no-verify", "origin", "main"]).0);

    // Work branches in their own worktrees, committed and pushed through the hooks.
    let work = |branch: &str, at: &Path, file: &str, text: &str| {
        let at_arg = at.to_str().unwrap();
        assert!(run(dir, &["worktree", "add", "-q", at_arg, "-b", branch]).0);
        std::fs::write(at.join(file), text).unwrap();
        assert!(run(at, &["add", file]).0);
        let (ok, out) = run(at, &["commit", "-q", "-m", branch]);
        assert!(ok, "hook rejected the work commit: {out}");
        assert!(run(at, &["push", "-q", "-u", "origin", branch]).0);
    };
    work(BRANCH, &wt, "b.txt", "b\n");
    let wt2 = tmp.path().join("wt2");
    work(
        CONFLICT,
        &wt2,
        "config.example.toml",
        "[saengharness]\nctx = 2\n",
    );
    let wt3 = tmp.path().join("wt3");
    work(NO_WORKTREE, &wt3, "d.txt", "d\n");
    assert!(run(dir, &["worktree", "remove", wt3.to_str().unwrap()]).0);
    // Stacked on NO_WORKTREE: its worktree starts at the base's tip.
    let wt4 = tmp.path().join("wt4");
    let wt4_arg = wt4.to_str().unwrap();
    assert!(
        run(
            dir,
            &["worktree", "add", "-q", wt4_arg, "-b", STACKED, NO_WORKTREE]
        )
        .0
    );
    std::fs::write(wt4.join("e.txt"), "e\n").unwrap();
    assert!(run(&wt4, &["add", "e.txt"]).0);
    let (ok, out) = run(&wt4, &["commit", "-q", "-m", STACKED]);
    assert!(ok, "hook rejected the stacked commit: {out}");
    assert!(run(&wt4, &["push", "-q", "-u", "origin", STACKED]).0);

    // main moves on after the branches were cut (fixture: another merge landed).
    std::fs::write(dir.join("config.example.toml"), "[saengharness]\nctx = 3\n").unwrap();
    assert!(run(dir, &["commit", "-q", "--no-verify", "-am", "main moved"]).0);
    assert!(run(dir, &["push", "-q", "--no-verify", "origin", "main"]).0);
    let moved = run(dir, &["rev-parse", "HEAD"]).1.trim().to_owned();
    assert!(run(dir, &["reset", "-q", "--hard", "HEAD~1"]).0);

    let (code, text) = xtask_merge("feature-x");
    assert_eq!(code, Some(1), "{text}");
    assert!(
        text.contains("feature-x: not a YYYY-MM-DD-HHMMSS work branch"),
        "{text}"
    );

    // Not on main (detached HEAD): refused before any fetch.
    assert!(run(dir, &["checkout", "-q", "--detach"]).0);
    let (code, text) = xtask_merge(BRANCH);
    assert_eq!(code, Some(1), "{text}");
    assert!(
        text.contains("run it in the main checkout on main"),
        "{text}"
    );
    assert!(run(dir, &["checkout", "-q", "main"]).0);

    // Uncommitted tracked change in the branch worktree: refused before any rebase.
    std::fs::write(wt.join("b.txt"), "dirty\n").unwrap();
    let (code, text) = xtask_merge(BRANCH);
    assert_eq!(code, Some(1), "{text}");
    assert!(text.contains("uncommitted changes"), "{text}");
    assert!(run(&wt, &["checkout", "-q", "--", "b.txt"]).0);

    // Rebase conflict: aborted, branch and main untouched.
    let before = run(&wt2, &["rev-parse", "HEAD"]).1;
    let (code, text) = xtask_merge(CONFLICT);
    assert_eq!(code, Some(1), "{text}");
    assert!(text.contains("rebase onto origin/main failed"), "{text}");
    assert!(
        !run(&wt2, &["rev-parse", "-q", "--verify", "REBASE_HEAD"]).0,
        "rebase left in progress"
    );
    assert_eq!(run(&wt2, &["rev-parse", "HEAD"]).1, before, "branch moved");

    // xtask source changed while merge runs (a merged branch edits xtask): the pre-push hook's
    // `cargo xtask` rebuilds, which must not have to replace the running xtask.exe.
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let unix = |p: &Path| p.to_str().unwrap().replace('\\', "/");
    let hooks = tmp.path().join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(
        hooks.join("pre-push"),
        format!(
            "#!/bin/sh\ntouch \"{}\"\nexec \"{}\" \"$@\"\n",
            unix(&repo.join("xtask").join("src").join("merge.rs")),
            unix(&repo.join(".githooks").join("pre-push"))
        ),
    )
    .unwrap();
    assert!(run(dir, &["config", "core.hooksPath", &unix(&hooks)]).0);

    let (code, text) = xtask_merge(BRANCH);
    assert_eq!(code, Some(0), "{text}");
    assert!(
        text.contains(&format!("merge: {BRANCH} rebased onto origin/main")),
        "{text}"
    );
    assert!(
        text.contains(&format!("merge ok: {BRANCH} merged into main")),
        "{text}"
    );
    let merges = run(&remote, &["rev-list", "--merges", "--count", "main"]).1;
    assert_eq!(merges.trim(), "1", "remote main has no merge commit");
    assert!(
        run(&remote, &["show", "main:b.txt"]).0,
        "remote main lacks the branch file"
    );
    assert!(
        run(&remote, &["merge-base", "--is-ancestor", &moved, "main^2"]).0,
        "merged branch was not rebased onto the moved main"
    );

    // Stacked branch whose base has no worktree: rebased in a temp worktree, then merged; the
    // base rides along and is cleaned up with it (owner 2026-11-12, after the 2026-11-11-172338
    // leftover).
    let (code, text) = xtask_merge(STACKED);
    assert_eq!(code, Some(0), "{text}");
    assert!(
        text.contains(&format!("merge: {STACKED} rebased onto origin/main")),
        "{text}"
    );
    assert!(
        text.contains(&format!("; {NO_WORKTREE} merged too, deleted")),
        "{text}"
    );
    for file in ["d.txt", "e.txt"] {
        assert!(
            run(&remote, &["show", &format!("main:{file}")]).0,
            "remote main lacks {file}"
        );
    }
    for branch in [BRANCH, NO_WORKTREE, STACKED] {
        let heads = run(dir, &["ls-remote", "--heads", "origin", branch]).1;
        assert!(
            heads.trim().is_empty(),
            "remote {branch} still there: {heads}"
        );
        let local = run(dir, &["branch", "--list", branch]).1;
        assert!(
            local.trim().is_empty(),
            "local {branch} still there: {local}"
        );
    }
    assert!(
        !wt.exists() && !wt4.exists(),
        "a worktree dir is still there"
    );
}

/// Live smoke: `cargo xtask check-tests-pass` run directly on a temp repo with real
/// `cargo llvm-cov`. Proves a covered passing package passes the gate, an uncovered source
/// change is rejected on coverage, a failing test on the pass rate, a repo without a
/// Cargo.toml and a staged source deletion skip the gate
/// (docs/dev-scripts.md#check-tests-pass). Run:
/// `cargo test --test all smoke_git_hooks::tests_pass_gate -- --ignored --nocapture`.
#[test]
#[ignore = "live: real cargo llvm-cov; run with --ignored"]
fn tests_pass_gate_measures_pass_rate_and_coverage() {
    let _hook_run = HOOK_RUN.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("work");
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.as_path();
    hooked_repo(dir);
    let run = || {
        let out = Command::new("cargo")
            .args(["xtask", "check-tests-pass"])
            .current_dir(dir)
            .env("SAENGHARNESS_GATE_ENV_PROBE", "inherited")
            .env("DEEPSEEK_GATE_ENV_PROBE", "inherited")
            .env("COVERAGE_GATE_ENV_PROBE", "preserved")
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        println!("--- check-tests-pass: {}\n{text}", out.status);
        (out.status.code(), text)
    };
    let add = |files: &[(&str, String)]| {
        for (path, text) in files {
            let file = dir.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, text).unwrap();
            assert!(git(dir, &["add", path]).status.success());
        }
    };
    let covered = r#"pub fn a() -> i32 { 1 }

#[cfg(test)]
mod tests {
    use crate::a;
    #[test]
    fn t() {
        assert_eq!(a(), 1);
        assert_eq!(std::env::var("COVERAGE_GATE_ENV_PROBE").as_deref(), Ok("preserved"));
        assert!(std::env::var_os("SAENGHARNESS_GATE_ENV_PROBE").is_none(), "coverage inherited the Saengharness probe");
        assert!(std::env::var_os("DEEPSEEK_GATE_ENV_PROBE").is_none(), "coverage inherited the DeepSeek probe");
    }
}
"#.to_string();

    // No Cargo.toml: the check skips without running cargo.
    add(&[("src/lib.rs", covered.clone())]);
    let (code, text) = run();
    assert_eq!(code, Some(0), "{text}");
    assert!(
        text.contains("check-tests-pass ok: no Cargo.toml; nothing to run"),
        "{text}"
    );

    // A covered, passing package passes the gate.
    add(&[(
        "Cargo.toml",
        "[package]\nname = \"gate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n".to_string(),
    )]);
    let (code, text) = run();
    assert_eq!(code, Some(0), "{text}");
    assert!(
        text.contains("check-tests-pass ok: gate pass 1/1 (100%)"),
        "{text}"
    );
    // PLAN.md step 6 (owner gate A): the verdict names the three heads and says branches are
    // not measured. Wording since `f477230` (2026-11-22, the line head exempts macro/const too);
    // this assert still wanted the older text and failed until 2026-11-25.
    assert!(
        text.contains(
            "(line and region (macro/const misses excluded), functions; branches unmeasured on stable)"
        ),
        "{text}"
    );

    // An uncovered source change is rejected on the staged file's own coverage, not on the
    // pass rate and not on a package average (owner 2026-10-29: per-file gate). The added
    // fn b misses the lines AND the functions head (2 of 3 fns run) - both named.
    add(&[(
        "src/lib.rs",
        format!(
            "{covered}\npub fn b() -> i32 {{\n    let a = 2;\n    let b = a + 1;\n    let c = b + 1;\n    let d = c + 1;\n    d + 1\n}}\n"
        ),
    )]);
    let (code, text) = run();
    assert_eq!(code, Some(1), "{text}");
    assert!(
        text.contains("check-tests-pass: gate: src/lib.rs line coverage "),
        "{text}"
    );
    assert!(
        text.contains("check-tests-pass: gate: src/lib.rs functions coverage "),
        "{text}"
    );
    assert!(!text.contains("pass rate"), "{text}");

    // A failing test is rejected on the pass rate alone (coverage stays 100%).
    add(&[(
        "src/lib.rs",
        format!(
            "{covered}#[cfg(test)]\nmod bad {{\n    use crate::a;\n    #[test]\n    fn fails() {{ assert_eq!(a(), 2); }}\n}}\n"
        ),
    )]);
    let (code, text) = run();
    assert_eq!(code, Some(1), "{text}");
    assert!(
        text.contains("check-tests-pass: gate: pass rate 50.0% (1/2) below the 100% gate"),
        "{text}"
    );
    assert!(!text.contains("line coverage"), "{text}");

    // Ratchet (owner 2026-11-21): the same below-floor file passes once
    // `xtask/coverage-baseline.json` names it under its measured level, fails when the entry sits
    // above that level, and `--update-baseline` writes the real level from one run.
    let seed = || {
        let out = git(dir, &["commit", "-q", "--no-verify", "-m", "seed fixture"]);
        assert!(out.status.success(), "fixture seed commit");
    };
    // Seed a passing below-floor src/lib.rs into HEAD, then change it again so it is staged as a
    // modified source (a hunk in the non-test region) for the ratchet cases.
    add(&[(
        "src/lib.rs",
        format!("pub fn b() -> i32 {{ 8 }}\n{covered}"),
    )]);
    seed();
    assert!(git(dir, &["add", "src/lib.rs"]).status.success());
    add(&[(
        "src/lib.rs",
        format!("pub fn b() -> i32 {{ 9 }}\n{covered}"),
    )]);
    add(&[(
        "xtask/coverage-baseline.json",
        "{\"src/lib.rs\": {\"lines\": 60.0, \"regions\": 60.0, \"functions\": 60.0}}\n".to_string(),
    )]);
    let (code, text) = run();
    assert_eq!(code, Some(0), "{text}");
    assert!(
        text.contains("at the 80% floor or their ratchet baseline"),
        "{text}"
    );
    add(&[(
        "xtask/coverage-baseline.json",
        "{\"src/lib.rs\": {\"lines\": 90.0, \"regions\": 90.0, \"functions\": 90.0}}\n".to_string(),
    )]);
    let (code, text) = run();
    assert_eq!(code, Some(1), "{text}");
    assert!(
        text.contains("below the 80% gate and under its baseline 90.0%"),
        "{text}"
    );
    assert!(
        text.contains("must stay >= 79.9%, never above 80%"),
        "{text}"
    );
    // One command re-reads the level from a real run: the entry lands, the file passes.
    assert!(
        git(
            dir,
            &["rm", "-q", "--cached", "xtask/coverage-baseline.json"]
        )
        .status
        .success()
    );
    std::fs::remove_file(dir.join("xtask/coverage-baseline.json")).unwrap();
    let out = Command::new("cargo")
        .args(["xtask", "check-tests-pass", "--update-baseline"])
        .current_dir(dir)
        .env("COVERAGE_GATE_ENV_PROBE", "preserved")
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!(
        "-- check-tests-pass --update-baseline: {}\n{text}",
        out.status
    );
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(
        text.contains("baseline updated: 1 file(s) under the 80% floor"),
        "{text}"
    );
    let written = std::fs::read_to_string(dir.join("xtask/coverage-baseline.json")).unwrap();
    assert!(written.contains("src/lib.rs"), "{written}");
    let (code, text) = run();
    assert_eq!(
        code,
        Some(0),
        "the written baseline must let the file through: {text}"
    );

    // A declarations-only module file is absent from the llvm-cov report: unmeasured, it
    // passes instead of failing closed (2026-10-29, crates/common/src/lib.rs).
    add(&[
        (
            "src/lib.rs",
            format!(
                "pub mod m;
{covered}"
            ),
        ),
        (
            "src/m.rs",
            "//! decls only
pub mod n;
"
            .to_string(),
        ),
        (
            "src/m/n.rs",
            "// nothing to measure
"
            .to_string(),
        ),
    ]);
    let (code, text) = run();
    assert_eq!(code, Some(0), "{text}");
    assert!(!text.contains("not in the coverage report"), "{text}");

    // A staged deletion of a source file never counts; nothing else runs the gate.
    for path in ["src/lib.rs", "src/m.rs", "src/m/n.rs"] {
        assert!(git(dir, &["rm", "-q", "--cached", path]).status.success());
    }
    let (code, text) = run();
    assert_eq!(code, Some(0), "{text}");
    assert!(
        text.contains("check-tests-pass ok: no source staged"),
        "{text}"
    );

    // Feedback theme 10 (S11.261): `--since <ref>` judges a committed branch with a clean index
    // (it used to need `git reset --soft <base>` first, or it printed "no source staged").
    assert!(git(dir, &["reset", "-q", "--hard"]).status.success());
    assert!(git(dir, &["branch", "-q", "base"]).status.success());
    add(&[("src/lib.rs", covered.clone())]);
    seed();
    let since = |extra: &str| {
        let out = Command::new("cargo")
            .args(["xtask", "check-tests-pass", "--since", "base"])
            .current_dir(dir)
            .env("COVERAGE_GATE_ENV_PROBE", "preserved")
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        println!(
            "--- check-tests-pass --since base ({extra}): {}\n{text}",
            out.status
        );
        (out.status.code(), text)
    };
    assert!(
        git(dir, &["diff", "--cached", "--quiet"]).status.success(),
        "index clean"
    );
    let (code, text) = run();
    assert!(
        text.contains("no source staged") && code == Some(0),
        "{text}"
    );
    let (code, text) = since("covered");
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("check-tests-pass: judging "), "{text}");
    assert!(
        text.contains("check-tests-pass ok: gate pass 1/1 (100%)"),
        "{text}"
    );
    add(&[(
        "src/lib.rs",
        format!(
            "{covered}\npub fn b() -> i32 {{\n    let a = 2;\n    let b = a + 1;\n    b + 1\n}}\n"
        ),
    )]);
    seed();
    let (code, text) = since("uncovered");
    assert_eq!(code, Some(1), "{text}");
    assert!(
        text.contains("check-tests-pass: gate: src/lib.rs line coverage "),
        "{text}"
    );
}

/// Live smoke: the armed `.githooks/pre-commit` no longer runs `check-tests-pass` (owner
/// 2026-11-21, speed: it was 96.5% of a commit's cost): a below-floor source commit passes the
/// hook, whose output never mentions the coverage gate, while `cargo xtask check-tests-pass` on
/// the same tree still rejects it (docs/dev-scripts.md#check-tests-pass). Run:
/// `cargo test --test all smoke_git_hooks::the_hook_skips -- --ignored --nocapture`.
#[test]
#[ignore = "live: real git + cargo xtask; run with --ignored"]
fn the_hook_skips_the_coverage_gate_and_the_manual_check_still_gates() {
    let _hook_run = HOOK_RUN.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("work");
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.as_path();
    hooked_repo(dir);
    assert!(git(dir, &["checkout", "-q", "-b", BRANCH]).status.success());
    let covered = "pub fn a() -> i32 { 1 }\n\n#[cfg(test)]\nmod tests {\n    use crate::a;\n    #[test]\n    fn t() { assert_eq!(a(), 1); }\n}\n";
    let smoke = ("tests/smoke_lib.rs", "#[test]\n#[ignore]\nfn live() {}\n");
    let (ok, text) = commit(
        dir,
        &[
            ("config.example.toml", EXAMPLE),
            (
                "Cargo.toml",
                "[package]\nname = \"gate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            ),
            ("src/lib.rs", covered),
            smoke,
        ],
        "covered",
    );
    assert!(ok, "hook rejected a covered commit: {text}");
    // Owner 2026-11-21: the chain is ten checks (check-smoke left it 2026-11-27), and the coverage gate is not one of them.
    assert!(
        !text.contains("check-tests-pass"),
        "the hook ran the coverage gate: {text}"
    );
    assert!(text.contains("gate ok: 10 check(s) in "), "{text}");

    // A below-floor source commit now passes the hook (the point of the change); the manual
    // check still refuses the same tree on the file's own coverage.
    let uncovered = format!(
        "pub fn b() -> i32 {{\n    let a = 2;\n    let b = a + 1;\n    let c = b + 1;\n    let d = c + 1;\n    d + 1\n}}\n{covered}"
    );
    let (ok, text) = commit(
        dir,
        &[
            ("src/lib.rs", &uncovered),
            ("tests/smoke_lib.rs", "#[test]\n#[ignore]\nfn live2() {}\n"),
        ],
        "uncovered",
    );
    assert!(ok, "the hook still runs the coverage gate: {text}");
    // A third shape, staged but not committed: the hunk sits in the non-test region (a hunk
    // after the `#[cfg(test)]` module would count as a test-only change and skip the gate).
    std::fs::write(
        dir.join("src/lib.rs"),
        format!("pub fn b() -> i32 {{ 9 }}\n{covered}"),
    )
    .unwrap();
    assert!(git(dir, &["add", "src/lib.rs"]).status.success());
    let staged = git(dir, &["diff", "--cached", "--name-status"]);
    println!(
        "--- staged before the manual check: {}",
        String::from_utf8_lossy(&staged.stdout)
    );
    let out = Command::new("cargo")
        .args(["xtask", "check-tests-pass"])
        .current_dir(dir)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    println!("--- manual check-tests-pass: {}\n{text}", out.status);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(
        text.contains("check-tests-pass: gate: src/lib.rs line coverage "),
        "{text}"
    );
}

/// check-fmt (owner 2026-11-02): a staged `.rs` blob rustfmt would change is rejected before
/// any cargo test runs; `cargo fmt` + re-stage passes.
#[test]
#[ignore = "live: real git + cargo xtask; run with --ignored"]
fn pre_commit_rejects_an_unformatted_rs_file() {
    let _hook_run = HOOK_RUN.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    hooked_repo(dir);
    std::fs::remove_file(dir.join("rustfmt.toml")).unwrap();
    assert!(git(dir, &["checkout", "-q", "-b", BRANCH]).status.success());

    let (ok, text) = commit(
        dir,
        &[("config.example.toml", EXAMPLE), ("src/lib.rs", MESSY)],
        "unformatted",
    );
    assert!(!ok, "hook let an unformatted file through");
    assert!(
        text.contains("src/lib.rs: not rustfmt-clean; run `cargo fmt` and re-stage"),
        "wrong rejection reason: {text}"
    );
    assert!(
        !text.contains("check-tests-pass"),
        "check-fmt runs before the test gate: {text}"
    );

    let (ok, text) = commit(dir, &[("src/lib.rs", LIB)], "formatted");
    assert!(ok, "hook rejected a formatted file: {text}");
    assert!(
        text.contains("check-fmt ok: 1 staged .rs file(s)"),
        "check-fmt missing: {text}"
    );
}

/// Feedback theme 11 (S11.263): `cargo xtask worktree <branch>` in a real checkout with a real
/// origin: the worktree lands in `../saengharness-wt/<branch>` on a new branch at `origin/main`,
/// `.dev/config.toml` copied (a real dir, not a link; `bot.db` left behind), the tree clean;
/// a second call refuses. Without a name the branch is local time now.
#[test]
#[ignore = "live: real git + cargo xtask; run with --ignored"]
fn the_worktree_task_adds_the_branch_and_copies_the_dev_config() {
    let _hook_run = HOOK_RUN.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("Saengharness");
    std::fs::create_dir_all(dir.join(".dev")).unwrap();
    let dir = dir.as_path();
    hooked_repo(dir);
    // The worktree sits beside the checkout: the xtask alias moves up to cover both.
    std::fs::rename(dir.join(".cargo"), tmp.path().join(".cargo")).unwrap();
    let ok = |at: &Path, args: &[&str]| assert!(git(at, args).status.success(), "git {args:?}");
    ok(
        tmp.path(),
        &["init", "-q", "--bare", "-b", "main", "remote.git"],
    );
    let remote = tmp.path().join("remote.git");
    ok(dir, &["remote", "add", "origin", remote.to_str().unwrap()]);
    std::fs::write(dir.join(".gitignore"), ".dev/\n").unwrap();
    ok(dir, &["add", ".gitignore"]);
    ok(dir, &["commit", "-q", "--no-verify", "-m", "seed"]);
    ok(dir, &["push", "-q", "--no-verify", "origin", "main"]);
    std::fs::write(
        dir.join(".dev/config.toml"),
        "DISCORD_BOT_TOKEN = \"smoke\"\n",
    )
    .unwrap();
    std::fs::write(dir.join(".dev/bot.db"), "db").unwrap();
    let xtask = |args: &[&str]| {
        let out = Command::new("cargo")
            .arg("xtask")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        println!("--- cargo xtask {args:?}: {}\n{text}", out.status);
        (out.status.code(), text)
    };
    let (code, text) = xtask(&["worktree", BRANCH]);
    assert_eq!(code, Some(0), "{text}");
    let wt = tmp.path().join("saengharness-wt").join(BRANCH);
    assert!(text.contains("worktree: copied .dev/config.toml"), "{text}");
    assert!(
        text.trim_end().ends_with(BRANCH),
        "path printed last: {text}"
    );
    let head = |at: &Path, rev: &str| {
        String::from_utf8_lossy(&git(at, &["rev-parse", rev]).stdout).into_owned()
    };
    assert_eq!(head(&wt, "HEAD"), head(dir, "origin/main"));
    let current = git(&wt, &["branch", "--show-current"]);
    assert_eq!(String::from_utf8_lossy(&current.stdout).trim(), BRANCH);
    assert_eq!(
        std::fs::read_to_string(wt.join(".dev/config.toml")).unwrap(),
        "DISCORD_BOT_TOKEN = \"smoke\"\n"
    );
    assert!(!wt.join(".dev/bot.db").exists());
    let meta = std::fs::symlink_metadata(wt.join(".dev")).unwrap();
    assert!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "never a link"
    );
    let status = git(&wt, &["status", "--porcelain"]);
    assert!(String::from_utf8_lossy(&status.stdout).trim().is_empty());
    let (code, text) = xtask(&["worktree", BRANCH]);
    assert_eq!(code, Some(1), "{text}");
    assert!(text.contains("already exists"), "{text}");
    // No name: a YYYY-MM-DD-HHMMSS branch from the local clock.
    let (code, text) = xtask(&["worktree"]);
    assert_eq!(code, Some(0), "{text}");
    let made = text
        .lines()
        .find_map(|l| l.strip_prefix("worktree ok: "))
        .unwrap();
    assert_eq!(made.len(), 17, "{made}");
    assert!(
        tmp.path()
            .join("saengharness-wt")
            .join(made)
            .join(".dev/config.toml")
            .is_file()
    );
    for branch in [BRANCH, made] {
        let path = tmp.path().join("saengharness-wt").join(branch);
        ok(
            dir,
            &["worktree", "remove", "--force", path.to_str().unwrap()],
        );
    }
    assert!(
        dir.join(".dev/config.toml").is_file(),
        "main .dev untouched"
    );
}

#[test]
#[ignore = "live: real git + cargo xtask; run with --ignored"]
fn pre_commit_takes_only_the_owners_email() {
    let _hook_run = HOOK_RUN.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    hooked_repo(dir);
    assert!(git(dir, &["checkout", "-q", "-b", BRANCH]).status.success());

    // The fixture identity (the owner's email) passes check-author.
    let (ok, text) = commit(
        dir,
        &[("config.example.toml", EXAMPLE), ("docs/a.md", "x\n")],
        "owner identity",
    );
    assert!(ok, "hook rejected the owner's identity: {text}");
    assert!(
        text.contains("check-author ok:"),
        "check-author missing: {text}"
    );

    // Any other email is refused by check-author before anything else.
    assert!(
        git(dir, &["config", "user.email", "intruder@example.invalid"])
            .status
            .success()
    );
    let (ok, text) = commit(dir, &[("docs/b.md", "y\n")], "other identity");
    assert!(!ok, "hook let a foreign identity commit");
    assert!(
        text.contains("check-author: committing as author <intruder@example.invalid> is refused"),
        "wrong rejection reason: {text}"
    );

    // An ident with no email at all cannot be checked: the hook stops with the parse error.
    assert!(git(dir, &["config", "user.email", ""]).status.success());
    let (ok, text) = commit(
        dir,
        &[(
            "docs/c.md",
            "z
",
        )],
        "empty identity",
    );
    assert!(!ok, "hook let an email-less identity commit");
    assert!(
        text.contains("git var GIT_AUTHOR_IDENT has no <email>:"),
        "wrong rejection reason: {text}"
    );
}
