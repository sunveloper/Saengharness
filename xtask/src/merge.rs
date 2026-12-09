//! `cargo xtask merge <branch>`: merge a finished work branch into `main`, push, then delete the branch and worktree.
//! Usage: cargo xtask merge 2026-10-26-105737 (run in the main checkout, on `main`)
//! (docs/dev-scripts.md#merge). Steps, each stops the run on failure: `git fetch origin`, rebase
//! the branch onto `origin/main` when behind (in its worktree, else a temp one; refused while the
//! worktree has uncommitted changes; conflict: `git rebase --abort`), `git pull --ff-only origin
//! main`, `git merge --no-ff --no-edit <branch>` (conflict: `git merge --abort`), `git push origin
//! main` (pre-push hook decides; its `cargo xtask` builds in `target/hook`, since a branch that edits
//! xtask would make it rebuild over the running, locked xtask.exe), `check_main` (local `main`
//! moved back to an ancestor during the push: CAS forward, push again; anything else: stop, never
//! forced), and only after that: delete the remote branch, remove the
//! branch's worktree (refused while its `.dev` is a link), `git branch -d <branch>`.

use crate::check_branch::branch_ok;
use crate::util;
use std::path::{Path, PathBuf};

pub fn run(_root: &Path, args: &[String]) -> Result<i32, String> {
    let branch = match args {
        [b] if !b.starts_with('-') => b.as_str(),
        [] => return Err("needs a branch name".to_owned()),
        [a, ..] => return Err(format!("unknown option {a:?}")),
    };
    match merge(Path::new("."), branch) {
        Ok(done) => {
            println!("merge ok: {done}");
            Ok(0)
        }
        Err(reason) => {
            println!("merge: {reason} (docs/dev-scripts.md#merge)");
            Ok(1)
        }
    }
}

fn merge(cwd: &Path, branch: &str) -> Result<String, String> {
    if !branch_ok(branch) {
        return Err(format!("{branch}: not a YYYY-MM-DD-HHMMSS work branch"));
    }
    // silent-ok: symbolic-ref fails on a detached HEAD, reported as "not on main"
    let head = util::git(cwd, &["symbolic-ref", "--short", "-q", "HEAD"]).unwrap_or_default();
    if head.trim() != "main" {
        return Err("run it in the main checkout on main".to_owned());
    }
    util::git(cwd, &["fetch", "-q", "origin"])?;
    // Before the rebase rewrites them: the work branches this one was cut from. The merge
    // carries their commits into main, so they are cleaned up with it (owner 2026-11-12).
    let bases = stacked_bases(
        &merged_refs(cwd, branch)?,
        &merged_refs(cwd, "origin/main")?,
        branch,
    );
    rebase_onto_main(cwd, branch)?;
    util::git(cwd, &["pull", "-q", "--ff-only", "origin", "main"])?;
    if let Err(err) = util::git(cwd, &["merge", "-q", "--no-ff", "--no-edit", branch]) {
        // silent-ok: abort fails when the merge never started; the merge error is reported
        let _ = util::git(cwd, &["merge", "--abort"]);
        return Err(format!(
            "{err}; merge aborted: run git merge main on {branch}, push it, rerun"
        ));
    }
    let merged = util::git(cwd, &["rev-parse", "--short", "HEAD"])?;
    let merged_full = util::git(cwd, &["rev-parse", "HEAD"])?;
    let hook_target = hook_target()?;
    let push = |args: &[&str]| util::git_env(cwd, args, &[("CARGO_TARGET_DIR", &hook_target)]);
    push(&["push", "-q", "origin", "main"]).map_err(|err| {
        format!(
            "{err}; merge commit {} stays unpushed on main",
            merged.trim()
        )
    })?;
    println!("merge: {branch} merged as {} and pushed", merged.trim());
    let put_forward = check_main(cwd, merged_full.trim(), &push)?;
    cleanup(cwd, branch, &push, "-d")?;
    let mut done = format!(
        "{branch} merged into main ({}), pushed, branch deleted",
        merged.trim()
    );
    if put_forward {
        done.push_str("; main put forward again after the push");
    }
    for base in &bases {
        // `-D`: after a rebase the base's commits sit on main as copies, so `-d` would refuse;
        // every one of them is an ancestor of the merged branch (stacked_bases), hence on main.
        cleanup(cwd, base, &push, "-D")?;
        done.push_str(&format!("; {base} merged too, deleted"));
    }
    Ok(done)
}

/// Reads local `main` right after the push (docs/designs/main-move-adoption.md D3): a running
/// child's ref guard can set it back to its pre-merge tip while the push runs. Still `merged`:
/// `Ok(false)`. Moved back to an ancestor while the index still holds the merged tree: CAS it
/// forward and push again, `Ok(true)`. Anything else: `Err`, never forced.
fn check_main(
    cwd: &Path,
    merged: &str,
    push: &dyn Fn(&[&str]) -> Result<String, String>,
) -> Result<bool, String> {
    let short = |sha: &str| sha.chars().take(7).collect::<String>();
    let found = match util::git(cwd, &["rev-parse", "--verify", "-q", "refs/heads/main"]) {
        Ok(f) if f.trim() == merged => return Ok(false),
        Ok(f) => f.trim().to_owned(),
        Err(why) => {
            return Err(format!(
                "main moved after the push (expected {}): {why}",
                short(merged)
            ));
        }
    };
    let fix = format!("git update-ref refs/heads/main {merged} {found}");
    // Only a ref-only revert leaves the index at the merged tree; anything else is not ours to fix.
    let cas = util::git(cwd, &["merge-base", "--is-ancestor", &found, merged])
        .map_err(|_| format!("{} is not an ancestor of the merge commit", short(&found)))
        .and_then(|_| {
            util::git(cwd, &["diff-index", "--cached", "--quiet", merged])
                .map_err(|_| "the main checkout's index differs from the merge commit".to_owned())
        })
        .and_then(|_| util::git(cwd, &["update-ref", "refs/heads/main", merged, &found]));
    if let Err(why) = cas {
        return Err(format!(
            "main moved to {} after the push (expected {}): {why}; restore it by hand: {fix}",
            short(&found),
            short(merged)
        ));
    }
    println!(
        "merge: main moved back to {} during the push; put forward to {} and pushed again",
        short(&found),
        short(merged)
    );
    push(&["push", "-q", "origin", "main"]).map_err(|why| {
        format!(
            "main moved back to {} during the push and was put forward to {}, but {why}; push main by hand (git push origin main), then rerun",
            short(&found),
            short(merged)
        )
    })?;
    Ok(true)
}

/// `git for-each-ref --format=%(refname:short) --merged <tip> refs/heads/`: the local branches
/// whose tip is an ancestor of `tip`.
fn merged_refs(cwd: &Path, tip: &str) -> Result<String, String> {
    util::git(
        cwd,
        &[
            "for-each-ref",
            "--format=%(refname:short)",
            "--merged",
            tip,
            "refs/heads/",
        ],
    )
}

/// Deletes `branch` everywhere: `origin/<branch>` when it exists, its worktree (refused while
/// `<wt>/.dev` is a link), the local branch (`git branch <delete_flag>`).
fn cleanup(
    cwd: &Path,
    branch: &str,
    push: &dyn Fn(&[&str]) -> Result<String, String>,
    delete_flag: &str,
) -> Result<(), String> {
    if !util::git(cwd, &["ls-remote", "--heads", "origin", branch])?
        .trim()
        .is_empty()
    {
        push(&["push", "-q", "origin", "--delete", branch])?;
        println!("merge: origin/{branch} deleted");
    }
    let list = util::git(cwd, &["worktree", "list", "--porcelain"])?;
    if let Some(wt) = worktree_of(&list, branch) {
        let dev = wt.join(".dev");
        if std::fs::symlink_metadata(&dev).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(format!(
                "{} is a link (junction); unlink it, check it is gone, rerun (docs/worktrees.md)",
                dev.display()
            ));
        }
        unlink_includes(cwd, &wt)?;
        util::git(cwd, &["worktree", "remove", &wt.to_string_lossy()])?;
        println!("merge: worktree {} removed", wt.display());
    }
    util::git(cwd, &["branch", "-q", delete_flag, branch])?;
    Ok(())
}

/// `<target>/hook` beside this exe's `<target>/<profile>/xtask.exe`: the pre-push hook's own
/// cargo target dir.
fn hook_target() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot locate xtask.exe: {e}"))?;
    exe.parent()
        .and_then(Path::parent)
        .map(|target| target.join("hook"))
        .ok_or_else(|| format!("{}: no target dir above it", exe.display()))
}

/// Rebases `branch` onto `origin/main` unless it already contains it. The branch is not pushed:
/// the merge deletes it from origin anyway.
fn rebase_onto_main(cwd: &Path, branch: &str) -> Result<(), String> {
    // silent-ok: exit 1 = not an ancestor, so the rebase below runs and reports real errors
    if util::git(cwd, &["merge-base", "--is-ancestor", "origin/main", branch]).is_ok() {
        return Ok(());
    }
    let list = util::git(cwd, &["worktree", "list", "--porcelain"])?;
    let (wt, temp) = match worktree_of(&list, branch) {
        Some(wt) => (wt, false),
        None => {
            let wt = std::env::temp_dir().join(format!("saengharness-merge-{branch}"));
            util::git(
                cwd,
                &["worktree", "add", "-q", &wt.to_string_lossy(), branch],
            )?;
            (wt, true)
        }
    };
    let done = rebase_in(&wt, branch);
    if temp {
        let path = wt.to_string_lossy();
        match unlink_includes(cwd, &wt) {
            // silent-ok: a leftover temp worktree is harmless; the rebase result is what is reported
            Ok(()) => drop(util::git(cwd, &["worktree", "remove", "--force", &path])),
            Err(e) => eprintln!("{e}"),
        }
    }
    done
}

/// The `.worktreeinclude` dir links of `wt` removed and verified gone (`common::worktree_include::
/// unlink_links`) before any `git worktree remove`; `Err` names the dir and keeps the worktree.
fn unlink_includes(cwd: &Path, wt: &Path) -> Result<(), String> {
    common::worktree_include::unlink_links(cwd, wt)
        .map(drop)
        .map_err(|e| {
            format!(
                "merge: op=worktree.include unlink_failed dir={} error={e}; worktree kept for the owner: remove the link by hand, check it is gone, rerun (docs/worktrees.md)",
                wt.display()
            )
        })
}

fn rebase_in(wt: &Path, branch: &str) -> Result<(), String> {
    let dirty = util::git(wt, &["status", "--porcelain", "--untracked-files=no"])?;
    if !dirty.trim().is_empty() {
        return Err(format!(
            "{branch}: uncommitted changes in {}; commit or stash them, rerun",
            wt.display()
        ));
    }
    if let Err(err) = util::git(wt, &["rebase", "-q", "origin/main"]) {
        // silent-ok: abort fails when the rebase never started; the rebase error is reported
        let _ = util::git(wt, &["rebase", "--abort"]);
        return Err(format!(
            "{err}; {branch}: rebase onto origin/main failed, aborted: rebase it by hand, git push --force-with-lease, rerun"
        ));
    }
    println!("merge: {branch} rebased onto origin/main");
    Ok(())
}

/// The work branches `branch` was cut from: in `carried` (branches merged into `branch`,
/// [`merged_refs`] output) but not in `already` (branches merged into `origin/main`: a branch
/// just cut off main with no commit of its own, or one merged earlier, is nobody's base).
fn stacked_bases(carried: &str, already: &str, branch: &str) -> Vec<String> {
    let already: Vec<&str> = already.lines().map(str::trim).collect();
    carried
        .lines()
        .map(str::trim)
        .filter(|name| *name != branch && branch_ok(name) && !already.contains(name))
        .map(str::to_owned)
        .collect()
}

/// The worktree path holding `refs/heads/<branch>` in `git worktree list --porcelain` output.
fn worktree_of(porcelain: &str, branch: &str) -> Option<PathBuf> {
    let want = format!("branch refs/heads/{branch}");
    let mut path = None;
    for line in porcelain.lines().map(str::trim_end) {
        if let Some(p) = line.strip_prefix("worktree ") {
            path = Some(PathBuf::from(p));
        } else if line == want {
            return path;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_of_finds_the_branch_checkout() {
        let list = "worktree C:/r/main\r\nHEAD 1\r\nbranch refs/heads/main\r\n\r\n\
                    worktree C:/wt/2026-10-26-105737\nHEAD 2\nbranch refs/heads/2026-10-26-105737\n\n\
                    worktree C:/wt/x\nHEAD 3\ndetached\n";
        assert_eq!(
            worktree_of(list, "2026-10-26-105737"),
            Some(PathBuf::from("C:/wt/2026-10-26-105737"))
        );
        assert_eq!(worktree_of(list, "main"), Some(PathBuf::from("C:/r/main")));
        assert_eq!(worktree_of(list, "2026-10-26-10573"), None);
    }

    #[test]
    fn stacked_bases_are_the_work_branches_carried_by_the_merged_one_only() {
        // Merged into the branch: main, itself, the base it was cut from, a fresh branch cut off
        // main (tip = main's), an earlier-merged one, a non-work branch, a blank line.
        let carried = "main\r\n2026-11-11-191454\n2026-11-11-172338\n2026-11-12-170000\n\
                       2026-11-11-164915\nfeature-x\n\n";
        // Merged into origin/main already: main, the fresh branch, the earlier-merged one.
        let already = "main\n2026-11-12-170000\n2026-11-11-164915\n";
        assert_eq!(
            stacked_bases(carried, already, "2026-11-11-191454"),
            vec!["2026-11-11-172338".to_owned()]
        );
        assert!(
            stacked_bases("main\n2026-11-11-191454\n", "main\n", "2026-11-11-191454").is_empty()
        );
    }

    /// A `pre-push` hook in `fx.main` that, on its first run only, sets `refs/heads/main` to
    /// `target`: the push already resolved main, so origin gets the merge and local main moves
    /// back (what a running child's ref guard did, docs/agent-lessons.md).
    fn move_main_once_on_push(fx: &Fixture, target: &str) {
        let marker = fx.root.join("moved.marker");
        let marker = marker.to_string_lossy().replace('\\', "/");
        let hook = fx.main.join(".git/hooks/pre-push");
        std::fs::write(
            &hook,
            format!(
                "#!/bin/sh\n[ -e '{marker}' ] && exit 0\n: > '{marker}'\ngit update-ref refs/heads/main {target}\nexit 0\n"
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    /// `git` in `dir`, which must succeed; its stdout.
    fn ok(dir: &Path, args: &[&str]) -> String {
        util::git(dir, args).unwrap_or_else(|e| panic!("{e}"))
    }

    fn commit(dir: &Path, file: &str, text: &str, msg: &str) {
        std::fs::write(dir.join(file), text).unwrap();
        ok(dir, &["add", file]);
        ok(dir, &["commit", "-q", "-m", msg]);
    }

    /// A temp dir holding a bare `origin.git` and its checkout `main` (on `main`, seed commit
    /// pushed); removed on drop. Never the real repo or remote.
    struct Fixture {
        root: PathBuf,
        main: PathBuf,
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("xtask-merge-{tag}-{}", std::process::id()));
            // silent-ok: a leftover from an earlier run may or may not exist
            let _ = std::fs::remove_dir_all(&root);
            let main = root.join("main");
            std::fs::create_dir_all(&main).unwrap();
            ok(&root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
            ok(&main, &["init", "-q", "-b", "main"]);
            ok(&main, &["config", "user.name", "t"]);
            ok(&main, &["config", "user.email", "t@t.invalid"]);
            ok(&main, &["config", "core.autocrlf", "false"]);
            let origin = root.join("origin.git");
            ok(
                &main,
                &["remote", "add", "origin", &origin.to_string_lossy()],
            );
            commit(&main, "a.txt", "a\n", "seed");
            ok(&main, &["push", "-q", "-u", "origin", "main"]);
            Self { root, main }
        }

        /// `branch` in its own worktree `<root>/<branch>` with one commit on `file`, pushed.
        fn worktree_branch(&self, branch: &str, file: &str, text: &str) -> PathBuf {
            let wt = self.root.join(branch);
            let path = wt.to_string_lossy();
            ok(&self.main, &["worktree", "add", "-q", &path, "-b", branch]);
            commit(&wt, file, text, branch);
            ok(&wt, &["push", "-q", "-u", "origin", branch]);
            wt
        }

        /// main moves on after the branches were cut: a pushed commit on `a.txt`; its sha.
        fn move_main(&self, text: &str) -> String {
            commit(&self.main, "a.txt", text, "main moved");
            ok(&self.main, &["push", "-q", "origin", "main"]);
            ok(&self.main, &["rev-parse", "HEAD"]).trim().to_owned()
        }

        fn origin(&self) -> PathBuf {
            self.root.join("origin.git")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            // silent-ok: temp cleanup; a leftover dir is harmless and replaced next run
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn run_rejects_bad_arguments_before_touching_git() {
        let root = Path::new(".");
        assert_eq!(run(root, &[]), Err("needs a branch name".to_owned()));
        assert_eq!(
            run(root, &["--all".to_owned()]),
            Err("unknown option \"--all\"".to_owned())
        );
        assert_eq!(
            run(root, &["a".to_owned(), "b".to_owned()]),
            Err("unknown option \"a\"".to_owned())
        );
        // Not a work branch: refused before any git command, exit 1.
        assert_eq!(run(root, &["feature-x".to_owned()]), Ok(1));
        assert_eq!(
            merge(root, "feature-x"),
            Err("feature-x: not a YYYY-MM-DD-HHMMSS work branch".to_owned())
        );
    }

    #[test]
    fn merge_refuses_outside_main() {
        let fx = Fixture::new("off-main");
        let branch = "2026-10-26-110000";
        ok(&fx.main, &["checkout", "-q", "-b", branch]);
        let off_main = Err("run it in the main checkout on main".to_owned());
        assert_eq!(merge(&fx.main, branch), off_main);
        ok(&fx.main, &["checkout", "-q", "--detach"]);
        assert_eq!(merge(&fx.main, branch), off_main);
    }

    #[test]
    fn merge_rebases_a_behind_worktree_branch_pushes_and_cleans_up() {
        let fx = Fixture::new("worktree");
        let branch = "2026-10-26-110001";
        let wt = fx.worktree_branch(branch, "b.txt", "b\n");
        let moved = fx.move_main("a2\n");

        let done = merge(&fx.main, branch).unwrap();
        assert!(
            done.starts_with(&format!("{branch} merged into main (")),
            "{done}"
        );
        let origin = fx.origin();
        let merges = ok(&origin, &["rev-list", "--merges", "--count", "main"]);
        assert_eq!(merges.trim(), "1");
        assert_eq!(ok(&origin, &["show", "main:b.txt"]), "b\n");
        // The branch was rebased onto the moved main before the merge.
        ok(&origin, &["merge-base", "--is-ancestor", &moved, "main^2"]);
        assert_eq!(
            ok(&fx.main, &["rev-parse", "HEAD"]),
            ok(&origin, &["rev-parse", "main"])
        );
        assert!(ok(&origin, &["branch", "--list", branch]).trim().is_empty());
        assert!(!wt.exists(), "worktree dir still there");
        assert!(
            ok(&fx.main, &["branch", "--list", branch])
                .trim()
                .is_empty()
        );
    }

    /// Owner 2026-11-12: `2026-11-11-191454` was cut off `2026-11-11-172338` and merged by
    /// name; the base became an ancestor of main with no merge of its own and kept its remote
    /// head, worktree and local branch. The merge now cleans up every merged work branch.
    #[test]
    fn merge_of_a_stacked_branch_cleans_up_its_merged_base_too() {
        let fx = Fixture::new("stacked");
        let base = "2026-10-26-110003";
        let base_wt = fx.worktree_branch(base, "base.txt", "base\n");
        let branch = "2026-10-26-110004";
        let wt = fx.root.join(branch);
        let path = wt.to_string_lossy();
        ok(
            &fx.main,
            &["worktree", "add", "-q", &path, "-b", branch, base],
        );
        commit(&wt, "b.txt", "b\n", branch);
        ok(&wt, &["push", "-q", "-u", "origin", branch]);
        // A fresh branch cut off main with no commit of its own is nobody's base: untouched.
        let fresh = "2026-10-26-110005";
        let fresh_wt = fx.root.join(fresh);
        ok(
            &fx.main,
            &[
                "worktree",
                "add",
                "-q",
                &fresh_wt.to_string_lossy(),
                "-b",
                fresh,
            ],
        );
        // main moved: the stacked branch is rebased, so the base's commit reaches main as a
        // copy and the base tip is no ancestor of main afterwards.
        fx.move_main("a2\n");

        let done = merge(&fx.main, branch).unwrap();
        assert!(
            done.ends_with(&format!("; {base} merged too, deleted")),
            "{done}"
        );
        let origin = fx.origin();
        assert_eq!(ok(&origin, &["show", "main:base.txt"]), "base\n");
        for name in [branch, base] {
            assert!(
                ok(&origin, &["branch", "--list", name]).trim().is_empty(),
                "origin still has {name}"
            );
            assert!(
                ok(&fx.main, &["branch", "--list", name]).trim().is_empty(),
                "local {name} still there"
            );
        }
        assert!(
            !wt.exists() && !base_wt.exists(),
            "a worktree dir is still there"
        );
        assert!(fresh_wt.exists(), "the fresh branch's worktree was removed");
        // `+ <name>`: listed, checked out in its worktree.
        assert!(
            ok(&fx.main, &["branch", "--list", fresh]).contains(fresh),
            "the fresh branch was deleted"
        );
    }

    #[test]
    fn merge_rebases_a_branch_without_worktree_in_a_temp_one() {
        let fx = Fixture::new("no-worktree");
        let branch = "2026-10-26-110002";
        // Local only: never pushed, so there is no remote branch to delete.
        ok(&fx.main, &["checkout", "-q", "-b", branch]);
        commit(&fx.main, "c.txt", "c\n", branch);
        ok(&fx.main, &["checkout", "-q", "main"]);
        let moved = fx.move_main("a2\n");

        merge(&fx.main, branch).unwrap();
        let origin = fx.origin();
        assert_eq!(ok(&origin, &["show", "main:c.txt"]), "c\n");
        ok(&origin, &["merge-base", "--is-ancestor", &moved, "main^2"]);
        let temp = std::env::temp_dir().join(format!("saengharness-merge-{branch}"));
        assert!(!temp.exists(), "temp worktree left at {}", temp.display());
        assert!(
            ok(&fx.main, &["branch", "--list", branch])
                .trim()
                .is_empty()
        );
    }

    #[test]
    fn merge_refuses_a_dirty_worktree_and_aborts_a_conflicting_rebase() {
        let fx = Fixture::new("rebase-fail");
        let branch = "2026-10-26-110003";
        let wt = fx.worktree_branch(branch, "a.txt", "branch\n");
        let moved = fx.move_main("main\n");
        let main_before = ok(&fx.main, &["rev-parse", "HEAD"]);

        std::fs::write(wt.join("a.txt"), "dirty\n").unwrap();
        let err = merge(&fx.main, branch).unwrap_err();
        assert!(
            err.starts_with(&format!("{branch}: uncommitted changes in ")),
            "{err}"
        );
        ok(&wt, &["checkout", "-q", "--", "a.txt"]);

        let before = ok(&wt, &["rev-parse", "HEAD"]);
        let err = merge(&fx.main, branch).unwrap_err();
        assert!(
            err.contains("rebase onto origin/main failed, aborted"),
            "{err}"
        );
        let rebasing = util::git(&wt, &["rev-parse", "-q", "--verify", "REBASE_HEAD"]);
        assert!(rebasing.is_err(), "rebase left in progress");
        assert_eq!(ok(&wt, &["rev-parse", "HEAD"]), before, "branch moved");
        assert_eq!(ok(&fx.main, &["rev-parse", "HEAD"]), main_before);
        assert_eq!(ok(&fx.origin(), &["rev-parse", "main"]).trim(), moved);
    }

    #[test]
    fn merge_puts_a_main_moved_back_during_the_push_forward_again() {
        let fx = Fixture::new("main-back");
        let branch = "2026-11-29-120000";
        fx.worktree_branch(branch, "b.txt", "b\n");
        let before = ok(&fx.main, &["rev-parse", "main"]);
        move_main_once_on_push(&fx, before.trim());

        let done = merge(&fx.main, branch).unwrap();
        assert!(
            done.ends_with("; main put forward again after the push"),
            "{done}"
        );
        let local = ok(&fx.main, &["rev-parse", "main"]);
        assert_eq!(local, ok(&fx.origin(), &["rev-parse", "main"]));
        assert_ne!(local, before, "main still at the pre-merge commit");
        let parents = ok(&fx.main, &["rev-list", "--parents", "-n1", "main"]);
        assert_eq!(parents.split_whitespace().count(), 3, "not a merge commit");
        assert!(
            ok(&fx.origin(), &["branch", "--list", branch])
                .trim()
                .is_empty()
        );
        assert!(
            ok(&fx.main, &["branch", "--list", branch])
                .trim()
                .is_empty()
        );
    }

    #[test]
    fn merge_reports_a_main_moved_elsewhere_and_does_not_force_it() {
        let fx = Fixture::new("main-else");
        let branch = "2026-11-29-120001";
        fx.worktree_branch(branch, "b.txt", "b\n");
        // A commit off main that is no ancestor of the merge.
        ok(&fx.main, &["checkout", "-q", "-b", "side"]);
        commit(&fx.main, "s.txt", "s\n", "side");
        let side = ok(&fx.main, &["rev-parse", "HEAD"]).trim().to_owned();
        ok(&fx.main, &["checkout", "-q", "main"]);
        move_main_once_on_push(&fx, &side);

        let err = merge(&fx.main, branch).unwrap_err();
        let merged = ok(&fx.origin(), &["rev-parse", "main"]).trim().to_owned();
        let fix = format!("git update-ref refs/heads/main {merged} {side}");
        assert!(err.contains(&fix), "{err}");
        assert_eq!(ok(&fx.main, &["rev-parse", "main"]).trim(), side);
        assert!(
            !ok(&fx.main, &["branch", "--list", branch])
                .trim()
                .is_empty()
        );
        assert!(
            !ok(&fx.origin(), &["branch", "--list", branch])
                .trim()
                .is_empty()
        );
    }

    #[test]
    fn merge_aborts_a_conflicting_merge_and_keeps_an_unpushable_one() {
        let fx = Fixture::new("merge-fail");
        let branch = "2026-10-26-110004";
        let wt = fx.worktree_branch(branch, "a.txt", "branch\n");
        // Unpushed local main commit: the branch already contains origin/main (no rebase) but
        // conflicts with local main.
        commit(&fx.main, "a.txt", "local\n", "local only");
        let main_before = ok(&fx.main, &["rev-parse", "HEAD"]);
        let err = merge(&fx.main, branch).unwrap_err();
        let aborted = format!("; merge aborted: run git merge main on {branch}, push it, rerun");
        assert!(err.ends_with(&aborted), "{err}");
        let merging = util::git(&fx.main, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]);
        assert!(merging.is_err(), "merge left in progress");
        assert_eq!(ok(&fx.main, &["rev-parse", "HEAD"]), main_before);

        // Push fails (push url points nowhere): the merge commit stays local, nothing cleaned up.
        ok(&fx.main, &["reset", "-q", "--hard", "origin/main"]);
        let gone = fx.root.join("gone.git");
        let gone = gone.to_string_lossy();
        ok(&fx.main, &["remote", "set-url", "--push", "origin", &gone]);
        let err = merge(&fx.main, branch).unwrap_err();
        assert!(err.starts_with("git push -q origin main failed: "), "{err}");
        let sha = ok(&fx.main, &["rev-parse", "--short", "HEAD"]);
        let unpushed = format!("; merge commit {} stays unpushed on main", sha.trim());
        assert!(err.ends_with(&unpushed), "{err}");
        assert!(wt.exists(), "worktree removed after a failed push");
        assert!(
            !ok(&fx.main, &["branch", "--list", branch])
                .trim()
                .is_empty()
        );
        assert!(
            !ok(&fx.origin(), &["branch", "--list", branch])
                .trim()
                .is_empty()
        );
    }
}
