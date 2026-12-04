//! `cargo xtask worktree [<branch>]`: a task branch in its own worktree, ready for smokes.
//! Usage: cargo xtask worktree [YYYY-MM-DD-HHMMSS] (run in the main checkout; no name = local
//! time now) (docs/dev-scripts.md#worktree, docs/worktrees.md). Steps, each stops the run on
//! failure: `git fetch origin`, `git worktree add ../saengharness-wt/<branch> -b <branch>
//! origin/main`, then copy the gitignored files the main checkout's `.worktreeinclude` lists
//! (`common::worktree_include`: `.dev/` config only, never `bot.db` or logs; a plain copy, never
//! a link, docs/worktrees.md#dev-in-a-worktree).
//! Prints the worktree path last, alone on its line. Feedback theme 11: every smoke in a fresh
//! worktree failed `DISCORD_BOT_TOKEN missing` first.

use crate::check_branch::branch_ok;
use crate::util;
use std::path::{Path, PathBuf};

pub fn run(_root: &Path, args: &[String]) -> Result<i32, String> {
    run_in(Path::new("."), args)
}

/// [`run`] from `cwd`.
fn run_in(cwd: &Path, args: &[String]) -> Result<i32, String> {
    let branch = match args {
        [] => chrono::Local::now().format("%Y-%m-%d-%H%M%S").to_string(),
        [b] if !b.starts_with('-') => b.clone(),
        [a, ..] => return Err(format!("unknown option {a:?}")),
    };
    match create(cwd, &branch) {
        Ok(wt) => {
            println!("worktree ok: {branch}");
            println!("{}", wt.display());
            Ok(0)
        }
        Err(reason) => {
            println!("worktree: {reason} (docs/dev-scripts.md#worktree)");
            Ok(1)
        }
    }
}

/// `<checkout>/../saengharness-wt/<branch>` on a new branch off `origin/main`, dev files copied.
fn create(cwd: &Path, branch: &str) -> Result<PathBuf, String> {
    if !branch_ok(branch) {
        return Err(format!("{branch}: not a YYYY-MM-DD-HHMMSS work branch"));
    }
    let top = util::git(cwd, &["rev-parse", "--show-toplevel"])?;
    let main_tree = PathBuf::from(top.trim());
    let wt = worktree_dir(&main_tree, branch)?;
    if wt.exists() {
        return Err(format!("{} already exists", wt.display()));
    }
    util::git(cwd, &["fetch", "-q", "origin"])?;
    let path = wt.to_string_lossy();
    util::git(
        cwd,
        &["worktree", "add", "-q", &path, "-b", branch, "origin/main"],
    )?;
    println!("worktree: {branch} added at {path} from origin/main");
    for copied in copy_dev_files(&main_tree, &wt)? {
        println!("worktree: copied {copied}");
    }
    Ok(wt)
}

/// `../saengharness-wt/<branch>` beside the checkout (docs/worktrees.md layout).
fn worktree_dir(main_tree: &Path, branch: &str) -> Result<PathBuf, String> {
    let parent = main_tree
        .parent()
        .ok_or_else(|| format!("{}: no parent dir for saengharness-wt", main_tree.display()))?;
    Ok(parent.join("saengharness-wt").join(branch))
}

/// The `.worktreeinclude` entries of `from` copied into `to` (`common::worktree_include`).
fn copy_dev_files(from: &Path, to: &Path) -> Result<Vec<String>, String> {
    common::worktree_include::copy_includes(from, to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(dir: &Path, args: &[&str]) -> String {
        util::git(dir, args).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn run_rejects_bad_arguments_and_names() {
        assert!(run(Path::new("."), &["--x".to_owned()]).is_err());
        assert!(run(Path::new("."), &["a".to_owned(), "b".to_owned()]).is_err());
        assert!(
            create(Path::new("."), "not-a-branch")
                .unwrap_err()
                .contains("not a YYYY-MM-DD-HHMMSS work branch")
        );
    }

    #[test]
    fn the_worktree_sits_in_saengharness_wt_beside_the_checkout() {
        assert_eq!(
            worktree_dir(Path::new("/x/Saengharness"), "2026-11-25-010101").unwrap(),
            Path::new("/x/saengharness-wt/2026-11-25-010101")
        );
    }

    #[test]
    fn dev_config_files_are_copied_and_a_missing_one_is_skipped() {
        let root = std::env::temp_dir().join(format!("xtask-wt-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (from, to) = (root.join("main"), root.join("wt"));
        std::fs::create_dir_all(from.join(".dev")).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(from.join(".dev/config.toml"), "DISCORD_BOT_TOKEN = \"x\"\n").unwrap();
        std::fs::write(from.join(".dev/bot.db"), "db").unwrap();
        std::fs::write(
            from.join(".worktreeinclude"),
            ".dev/config.toml\n.dev/config.local.toml\n",
        )
        .unwrap();
        assert_eq!(copy_dev_files(&from, &to).unwrap(), [".dev/config.toml"]);
        assert_eq!(
            std::fs::read_to_string(to.join(".dev/config.toml")).unwrap(),
            "DISCORD_BOT_TOKEN = \"x\"\n"
        );
        assert!(!to.join(".dev/bot.db").exists(), "only the config files");
        let meta = std::fs::symlink_metadata(to.join(".dev")).unwrap();
        assert!(
            meta.is_dir() && !meta.file_type().is_symlink(),
            "a real dir, never a link"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn create_adds_the_branch_off_origin_main_and_copies_dev() {
        let root = std::env::temp_dir().join(format!("xtask-wt-create-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let main = root.join("Saengharness");
        std::fs::create_dir_all(main.join(".dev")).unwrap();
        ok(&root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        ok(&main, &["init", "-q", "-b", "main"]);
        ok(&main, &["config", "user.name", "t"]);
        ok(&main, &["config", "user.email", "t@t.invalid"]);
        let origin = root.join("origin.git");
        ok(
            &main,
            &["remote", "add", "origin", &origin.to_string_lossy()],
        );
        std::fs::write(main.join(".gitignore"), ".dev/\n").unwrap();
        ok(&main, &["add", ".gitignore"]);
        ok(&main, &["commit", "-q", "-m", "seed"]);
        ok(&main, &["push", "-q", "origin", "main"]);
        std::fs::write(main.join(".dev/config.toml"), "k = 1\n").unwrap();
        std::fs::write(main.join(".worktreeinclude"), ".dev/config.toml\n").unwrap();
        let branch = "2026-11-25-010203";
        let wt = create(&main, branch).unwrap();
        assert!(
            wt.ends_with(Path::new("saengharness-wt").join(branch)),
            "{}",
            wt.display()
        );
        assert_eq!(ok(&wt, &["branch", "--show-current"]).trim(), branch);
        assert_eq!(
            ok(&wt, &["rev-parse", "HEAD"]),
            ok(&main, &["rev-parse", "origin/main"])
        );
        assert_eq!(
            std::fs::read_to_string(wt.join(".dev/config.toml")).unwrap(),
            "k = 1\n"
        );
        assert!(
            ok(&wt, &["status", "--porcelain"]).trim().is_empty(),
            "the copy is ignored"
        );
        assert!(
            create(&main, branch)
                .unwrap_err()
                .contains("already exists")
        );
        // The task entry: exit 1 on a refusal, exit 0 with a clock name.
        assert_eq!(run_in(&main, &[branch.to_owned()]), Ok(1));
        assert_eq!(run_in(&main, &["nope".to_owned()]), Ok(1));
        assert_eq!(run_in(&main, &[]), Ok(0));
        let listed = ok(&main, &["worktree", "list", "--porcelain"]);
        let branches = listed
            .lines()
            .filter(|l| l.starts_with("branch refs/heads/"))
            .count();
        assert_eq!(branches, 3, "main + two task worktrees: {listed}");
        // A copy that cannot land (the target `.dev` is a file) is a failure, not a skip.
        let blocked = root.join("blocked");
        std::fs::create_dir_all(&blocked).unwrap();
        std::fs::write(blocked.join(".dev"), "file").unwrap();
        assert!(
            copy_dev_files(&main, &blocked)
                .unwrap_err()
                .contains("cannot create")
        );
        std::fs::remove_dir_all(&root).ok();
    }
}
