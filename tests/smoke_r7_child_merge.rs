//! Live smoke S11.288 (docs/smoke-checks.md, docs/orchestrator.md): a coder resolves a merge
//! conflict on its own branch. Real temp git repo, real conflict between `main` and a child branch,
//! the real R7 check (`common::rule_hook::shell_write_hit`, coder role) with real git as its probe:
//! `git merge main` is allowed on the child branch and refused on `main`; the merge then runs for
//! real, the conflict is resolved and committed. No Discord. Unverified: the harness tool wiring.
//! Run: `cargo test -p saengharness --test all smoke_r7_child_merge:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::Command;

use common::policy::{Class, ClassCtx, Role};
use common::rule_hook::{R7Ctx, shell_write_hit};

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git on PATH");
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn g(dir: &Path, args: &[&str]) -> String {
    git(dir, args).unwrap_or_else(|| panic!("git {args:?} failed"))
}

fn refused(dir: &Path, role: Role, command: &str) -> bool {
    let class = |p: &str| {
        let ctx = ClassCtx {
            state_dirs: &[],
            ignored: None,
            first_line: None,
        };
        Class::of(dir, Path::new(p), &ctx)
    };
    let probe = |args: &[&str]| git(dir, args);
    let ctx = R7Ctx {
        role,
        class_of: &class,
        git: &probe,
    };
    shell_write_hit(command, &ctx).is_some()
}

#[test]
#[ignore = "live: real git"]
fn a_coder_resolves_a_conflict_on_its_own_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    g(d, &["init", "-q", "-b", "main"]);
    g(d, &["config", "user.email", "t@example.com"]);
    g(d, &["config", "user.name", "t"]);
    g(d, &["config", "commit.gpgsign", "false"]);
    std::fs::write(d.join("a.txt"), "base\n").unwrap();
    g(d, &["add", "a.txt"]);
    g(d, &["commit", "-q", "-m", "base"]);
    g(d, &["switch", "-q", "-c", "2026-11-27-child"]);
    std::fs::write(d.join("a.txt"), "child\n").unwrap();
    g(d, &["commit", "-q", "-am", "child"]);
    g(d, &["switch", "-q", "main"]);
    std::fs::write(d.join("a.txt"), "main\n").unwrap();
    g(d, &["commit", "-q", "-am", "main"]);

    // On main: refused for the coder.
    assert!(refused(d, Role::Coder, "git merge 2026-11-27-child"));

    // On the child branch: allowed, then the real merge conflicts.
    g(d, &["switch", "-q", "2026-11-27-child"]);
    assert!(!refused(d, Role::Coder, "git merge main"));
    assert!(git(d, &["merge", "main"]).is_none(), "expected a conflict");
    assert!(!refused(d, Role::Coder, "git merge --abort"));
    assert!(!refused(d, Role::Coder, "git merge --continue"));
    for cmd in [
        "git -C . merge main",
        "git --git-dir=.git merge main",
        "GIT_DIR=.git git merge main",
        "cd . && git merge main",
        "git rebase main",
        "git switch main",
        "git pull",
        "git push origin HEAD",
    ] {
        assert!(refused(d, Role::Coder, cmd), "{cmd}");
    }

    // Resolve and commit with real git.
    std::fs::write(d.join("a.txt"), "resolved\n").unwrap();
    g(d, &["add", "a.txt"]);
    g(d, &["commit", "-q", "--no-edit"]);
    assert_eq!(
        g(d, &["rev-list", "--parents", "-n1", "HEAD"])
            .split(' ')
            .count(),
        3
    );
    assert_eq!(
        g(d, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "2026-11-27-child"
    );
}
