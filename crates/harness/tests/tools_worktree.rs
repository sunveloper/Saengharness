//! The sub-agent worktree guard (owner 2026-11-16, gate A; docs/harness.md#sub-agents): a child
//! that would edit the parent's working tree is refused before it starts. `worktree::facts` reads
//! a dir's git facts; `check_child_cwd` turns the parent/child pair into a verdict with the fix.

use std::path::{Path, PathBuf};

use harness::tools::terminal::RunTerminalCommand;
use harness::tools::worktree::{self, PARENT_TREE_ENV, Verdict, check_child_cwd, facts};
use harness::tools::{Tool, ToolCtx};
use serde_json::{Value, json};

/// Serializes the tests that set `PARENT_TREE_ENV` (process-wide).
static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// A repo on `main` with one commit, plus a worktree on `2026-11-16-120000`.
fn repo_with_worktree(tmp: &Path) -> (PathBuf, PathBuf) {
    let repo = tmp.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "a.txt"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let wt = tmp.join("wt").join("2026-11-16-120000");
    std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            &wt.to_string_lossy(),
            "-b",
            "2026-11-16-120000",
            "HEAD",
        ],
    );
    (repo, wt)
}

#[test]
fn facts_name_the_toplevel_common_dir_and_branch_and_a_plain_dir_has_none() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, wt) = repo_with_worktree(tmp.path());
    let main = facts(&repo).expect("repo facts");
    assert_eq!(main.branch.as_deref(), Some("main"));
    assert_eq!(
        main.toplevel,
        repo.canonicalize().unwrap(),
        "toplevel is canonical"
    );
    let child = facts(&wt.join("sub-dir-missing")).map(|f| f.branch);
    assert_eq!(child, None, "a missing dir has no facts");
    let child = facts(&wt).expect("worktree facts");
    assert_eq!(child.branch.as_deref(), Some("2026-11-16-120000"));
    assert_eq!(
        child.common_dir, main.common_dir,
        "one repo behind both trees"
    );
    assert_ne!(child.toplevel, main.toplevel);
    // A sub-dir of a tree reports the tree's toplevel.
    std::fs::create_dir_all(repo.join("src")).unwrap();
    assert_eq!(facts(&repo.join("src")).unwrap().toplevel, main.toplevel);
    // Not a repo: no facts.
    assert!(facts(tmp.path()).is_none());
}

#[test]
fn add_collision_retries_with_a_later_name_and_gives_up_after_five() {
    let tmp = tempfile::tempdir().unwrap();
    let start = chrono::NaiveDate::from_ymd_opt(2026, 12, 5)
        .unwrap()
        .and_hms_opt(21, 46, 4)
        .unwrap();
    let mut tried = Vec::new();
    let got = worktree::add_free_name(
        tmp.path(),
        start,
        |_| false,
        |n| {
            tried.push(n.to_owned());
            if tried.len() == 1 {
                Err(format!("fatal: a branch named '{n}' already exists"))
            } else {
                Ok(())
            }
        },
    );
    assert_eq!(got, Ok("2026-12-05-214605".to_owned()));
    assert_eq!(tried, ["2026-12-05-214604", "2026-12-05-214605"]);

    let mut n = 0;
    let got = worktree::add_free_name(
        tmp.path(),
        start,
        |_| false,
        |b| {
            n += 1;
            Err(format!("'{b}' already exists"))
        },
    );
    assert_eq!(n, 5);
    assert!(got.unwrap_err().1.contains("already exists"));

    let mut n = 0;
    let got = worktree::add_free_name(
        tmp.path(),
        start,
        |_| false,
        |_| {
            n += 1;
            Err("fatal: boom".into())
        },
    );
    assert_eq!((n, got.is_err()), (1, true));
}

#[test]
fn a_detached_head_has_no_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _) = repo_with_worktree(tmp.path());
    git(&repo, &["checkout", "-q", "--detach"]);
    assert_eq!(facts(&repo).unwrap().branch, None);
}

#[test]
fn a_child_without_a_cwd_in_a_repo_is_refused_with_the_worktree_fix() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, _) = repo_with_worktree(tmp.path());
    let Verdict::Refused(reason) = check_child_cwd(&repo, None, false) else {
        panic!("a bare spawn in a repo was allowed");
    };
    assert!(
        reason.contains("Fix: call `agent` again with `cwd: \"new\"`"),
        "the refusal names cwd new as the first fix: {reason}"
    );
    assert!(reason.ends_with(" [guard: worktree]"), "{reason}");
    assert!(
        reason.contains("main"),
        "names the parent's branch: {reason}"
    );
    assert!(
        reason.contains("read_only"),
        "names the read-only escape: {reason}"
    );
    assert!(
        reason.contains("cwd"),
        "names the parameter to pass: {reason}"
    );
}

#[test]
fn a_child_outside_any_repo_or_read_only_or_in_its_own_worktree_is_allowed() {
    let tmp = tempfile::tempdir().unwrap();
    let plain = tmp.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    assert_eq!(
        check_child_cwd(&plain, None, false),
        Verdict::Allowed {
            cwd: plain.clone(),
            branch: None,
            parent_tree: None
        },
        "no repo, no guard"
    );
    let (repo, wt) = repo_with_worktree(tmp.path());
    let parent_tree = repo.canonicalize().unwrap();
    // Read-only: the parent's own tree, the parent's tree named so the child cannot write there.
    assert_eq!(
        check_child_cwd(&repo, None, true),
        Verdict::Allowed {
            cwd: repo.clone(),
            branch: Some("main".into()),
            parent_tree: Some(parent_tree.clone()),
        }
    );
    // Its own worktree on a work branch.
    let v = check_child_cwd(&repo, Some(&wt), false);
    assert_eq!(
        v,
        Verdict::Allowed {
            cwd: wt.clone(),
            branch: Some("2026-11-16-120000".into()),
            parent_tree: Some(parent_tree),
        }
    );
}

#[test]
fn a_cwd_in_the_parents_tree_on_main_or_another_repo_or_detached_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let (repo, wt) = repo_with_worktree(tmp.path());
    // The same tree (a sub-dir of it too).
    let same = check_child_cwd(&repo, Some(&repo), false);
    assert!(
        matches!(&same, Verdict::Refused(r) if r.contains("same working tree")),
        "{same:?}"
    );
    std::fs::create_dir_all(repo.join("src")).unwrap();
    let sub = check_child_cwd(&repo, Some(&repo.join("src")), false);
    assert!(matches!(sub, Verdict::Refused(_)), "{sub:?}");
    // Another worktree, but on a protected branch (`master`; git allows one worktree per
    // branch, and `main` is the repo's): refused by branch name.
    let wt_master = tmp.path().join("wt").join("on-master");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            &wt_master.to_string_lossy(),
            "-b",
            "master",
            "HEAD",
        ],
    );
    let on_master = check_child_cwd(&wt, Some(&wt_master), false);
    assert!(
        matches!(&on_master, Verdict::Refused(r) if r.contains("`master`")),
        "{on_master:?}"
    );
    // Detached worktree: refused.
    let wt_det = tmp.path().join("wt").join("detached");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &wt_det.to_string_lossy(),
        ],
    );
    let detached = check_child_cwd(&repo, Some(&wt_det), false);
    assert!(
        matches!(&detached, Verdict::Refused(r) if r.contains("detached")),
        "{detached:?}"
    );
    // Another repo altogether.
    let other = tmp.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q", "-b", "2026-11-16-120001"]);
    let foreign = check_child_cwd(&repo, Some(&other), false);
    assert!(
        matches!(&foreign, Verdict::Refused(r) if r.contains("another repo")),
        "{foreign:?}"
    );
    // A cwd that does not exist.
    let missing = check_child_cwd(&repo, Some(&tmp.path().join("nope")), false);
    assert!(
        matches!(&missing, Verdict::Refused(r) if r.contains("does not exist")),
        "{missing:?}"
    );
    // A cwd that exists but is no git work tree at all (the temp root).
    let plain = tmp.path().join("plain-dir");
    std::fs::create_dir_all(&plain).unwrap();
    let not_git = check_child_cwd(&repo, Some(&plain), false);
    assert!(
        matches!(&not_git, Verdict::Refused(r) if r.contains("not a git working tree")),
        "{not_git:?}"
    );
}

#[test]
fn the_parent_tree_test_matches_paths_inside_the_tree_only() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("repo");
    std::fs::create_dir_all(tree.join("src")).unwrap();
    let tree = tree.canonicalize().unwrap();
    assert!(worktree::inside(&tree, &tree.join("src").join("a.rs")));
    assert!(worktree::inside(&tree, &tree));
    assert!(!worktree::inside(
        &tree,
        &tmp.path().join("repo-other").join("a.rs")
    ));
    assert!(!worktree::inside(&tree, tmp.path()));
    // Several missing components under the tree, and a relative path (no existing ancestor
    // but the cwd-relative root): neither panics, the first is inside.
    assert!(worktree::inside(
        &tree,
        &tree.join("new").join("deeper").join("file.rs")
    ));
    assert!(!worktree::inside(&tree, Path::new("relative/only/path.rs")));
}

/// Layer 2 (the child side): with `SAENGHARNESS_AGENT_PARENT_TREE` set, `write_file` and
/// `str_replace` refuse a path inside that tree (absolute or relative), a terminal command with a
/// `cwd` there is not run; the child's own worktree and a read-only child's root stay open. One
/// test fn: the env var is process-wide.
#[tokio::test]
async fn a_child_cannot_write_or_run_in_the_parents_tree_but_works_in_its_own() {
    let _lock = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let (repo, wt) = repo_with_worktree(tmp.path());
    let repo = repo.canonicalize().unwrap();
    let wt = wt.canonicalize().unwrap();
    let ctx = ToolCtx {
        cwd: wt.clone(),
        session_dir: tmp.path().join("s"),
        read_allow: Vec::new(),
        read_allow_all: true,
    };
    let call = |tool: &'static dyn Tool, input: Value| {
        let ctx = ctx.clone();
        async move {
            let out = tool.call(input, &ctx).await.unwrap();
            serde_json::from_str::<Value>(&out).unwrap_or(Value::String(out))
        }
    };
    let (write, replace, terminal) = (
        &harness::tools::edit::WriteFile as &dyn Tool,
        &harness::tools::edit::StrReplace as &dyn Tool,
        &RunTerminalCommand as &dyn Tool,
    );
    // SAFETY: the only test in this binary that sets the var; the other tests read no env.
    unsafe { std::env::set_var(PARENT_TREE_ENV, &repo) };

    let parent_file = repo.join("a.txt");
    let out = call(
        write,
        json!({"path": parent_file.to_string_lossy(), "content": "x\n"}),
    )
    .await;
    assert!(
        out["errorMessage"]
            .as_str()
            .is_some_and(|e| e.starts_with(worktree::BLOCKED_PARENT_TREE)
                && e.ends_with(" [guard: worktree]")),
        "{out}"
    );
    assert_eq!(
        std::fs::read_to_string(&parent_file).unwrap(),
        "a\n",
        "parent file changed"
    );
    // A new file under the parent tree (not yet on disk) is refused too.
    let out = call(
        write,
        json!({"path": repo.join("new").join("b.txt").to_string_lossy(), "content": "x\n"}),
    )
    .await;
    assert!(out["errorMessage"].as_str().is_some(), "{out}");
    assert!(!repo.join("new").exists());
    // Relative escape from the worktree into the parent tree.
    let rel = "../../repo/a.txt";
    let out = call(
        replace,
        json!({"path": rel, "replacements": [{"oldString": "a", "newString": "b"}]}),
    )
    .await;
    assert!(
        out["errorMessage"]
            .as_str()
            .is_some_and(|e| e.contains("parent agent's working tree")),
        "{out}"
    );
    assert_eq!(std::fs::read_to_string(&parent_file).unwrap(), "a\n");
    // A command whose cwd is the parent tree is not run.
    let marker = repo.join("ran");
    let out = call(
        terminal,
        json!({"command": "echo x > ran", "cwd": repo.to_string_lossy(), "timeout_seconds": 20}),
    )
    .await;
    assert!(
        out["message"]
            .as_str()
            .is_some_and(|m| m.contains(worktree::BLOCKED_PARENT_TREE)),
        "{out}"
    );
    assert!(!marker.exists(), "denied command ran");

    // The child's own worktree stays fully open.
    let own = wt.join("a.txt");
    let out = call(
        replace,
        json!({"path": "a.txt", "replacements": [{"oldString": "a", "newString": "child"}]}),
    )
    .await;
    assert_eq!(
        out["message"], "String replace applied successfully.",
        "{out}"
    );
    assert_eq!(
        std::fs::read_to_string(&own).unwrap().replace("\r\n", "\n"),
        "child\n",
        "str_replace keeps the file's line endings"
    );
    let out = call(write, json!({"path": "c.txt", "content": "c\n"})).await;
    assert_eq!(out["message"], "Created file successfully.", "{out}");
    let out = call(
        terminal,
        json!({"command": "echo ok", "cwd": ".", "timeout_seconds": 20}),
    )
    .await;
    assert_eq!(out["stdout"], "ok\n", "{out}");

    // A read-only child's root is the parent tree: a command there is fine (it has no edit
    // tools to begin with).
    let ro = ToolCtx {
        cwd: repo.clone(),
        ..ctx.clone()
    };
    let out = terminal
        .call(
            json!({"command": "echo ro", "cwd": ".", "timeout_seconds": 20}),
            &ro,
        )
        .await
        .unwrap();
    let out: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(out["stdout"], "ro\n", "{out}");

    // No env: no guard.
    unsafe { std::env::remove_var(PARENT_TREE_ENV) };
    let out = call(
        write,
        json!({"path": parent_file.to_string_lossy(), "content": "free\n"}),
    )
    .await;
    assert!(out["errorMessage"].is_null(), "{out}");
    assert_eq!(
        std::fs::read_to_string(&parent_file)
            .unwrap()
            .replace("\r\n", "\n"),
        "free\n"
    );
}

/// W1 D3: a child whose own root is nested inside the parent tree (parent/.worktrees/x) may
/// write inside its root; a parent-tree path outside that root stays refused. Both env tests
/// take `ENV_LOCK`: the var is process-wide.
#[tokio::test]
async fn a_child_nested_in_the_parent_tree_may_write_its_own_root() {
    let _lock = ENV_LOCK.lock().await;
    let tmp = tempfile::tempdir().unwrap();
    let parent = tmp.path().join("repo");
    let own = parent.join(".worktrees").join("x");
    std::fs::create_dir_all(&own).unwrap();
    let (parent, own) = (parent.canonicalize().unwrap(), own.canonicalize().unwrap());
    std::fs::write(parent.join("a.txt"), "a\n").unwrap();
    let ctx = ToolCtx {
        cwd: own.clone(),
        session_dir: tmp.path().join("s"),
        read_allow: Vec::new(),
        read_allow_all: true,
    };
    let write = &harness::tools::edit::WriteFile as &dyn Tool;
    let run = |path: PathBuf| {
        let ctx = ctx.clone();
        async move {
            let input = json!({"path": path.to_string_lossy(), "content": "x\n"});
            let out = write.call(input, &ctx).await.unwrap();
            serde_json::from_str::<Value>(&out).unwrap_or(Value::String(out))
        }
    };
    // SAFETY: serialized by ENV_LOCK.
    unsafe { std::env::set_var(PARENT_TREE_ENV, &parent) };
    let out = run(own.join("c.txt")).await;
    let outside = run(parent.join("a.txt")).await;
    unsafe { std::env::remove_var(PARENT_TREE_ENV) };
    assert_eq!(out["message"], "Created file successfully.", "{out}");
    assert!(
        outside["errorMessage"]
            .as_str()
            .is_some_and(|e| e.starts_with(worktree::BLOCKED_PARENT_TREE)),
        "{outside}"
    );
    assert_eq!(
        std::fs::read_to_string(parent.join("a.txt")).unwrap(),
        "a\n"
    );
}

#[test]
fn a_read_only_run_has_no_edit_tools_and_a_normal_one_has_them() {
    let tmp = tempfile::tempdir().unwrap();
    let names = |ro: bool| -> Vec<String> {
        harness::tools::set_read_only(ro);
        let n = harness::tools::all_with(tmp.path(), None, "base3", &[])
            .iter()
            .map(|t| t.def().name)
            .collect();
        harness::tools::set_read_only(false);
        n
    };
    let full = names(false);
    assert!(full.iter().any(|n| n == "write_file"), "{full:?}");
    assert!(full.iter().any(|n| n == "str_replace"), "{full:?}");
    let ro = names(true);
    assert!(
        !ro.iter().any(|n| n == "write_file" || n == "str_replace"),
        "{ro:?}"
    );
    assert!(ro.iter().any(|n| n == "read_files"), "{ro:?}");
    assert!(ro.iter().any(|n| n == "run_terminal_command"), "{ro:?}");
}
