//! `rule_hook` R7 shell write classifier (ROADMAP M3 layer 3, TODO.md O.M3): the table.
//! Pure: the path classifier and git are injected. docs/orchestrator.md#shell-guard-and-restore.

use std::collections::HashMap;
use std::path::Path;

use common::policy::{Class, ClassCtx, Role};
use common::rule_hook::{R7Ctx, shell_write_hit};

const ROOT: &str = if cfg!(windows) { r"C:\repo" } else { "/repo" };

fn class(path: &str) -> Class {
    let ctx = ClassCtx {
        state_dirs: &[],
        ignored: None,
        first_line: None,
    };
    Class::of(Path::new(ROOT), Path::new(path), &ctx)
}

/// Git answers by `args.join(" ")`; anything else = empty output. Branch = `feat`.
fn hit(role: Role, command: &str, git: &[(&str, &str)]) -> Option<Vec<String>> {
    let mut answers: HashMap<String, String> = git
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    answers
        .entry("rev-parse --abbrev-ref HEAD".into())
        .or_insert_with(|| "feat\n".into());
    let git = |args: &[&str]| -> Option<String> {
        let key = args.join(" ");
        if key.starts_with("rev-parse --verify -q ") {
            return answers.get(&key).cloned();
        }
        Some(answers.get(&key).cloned().unwrap_or_default())
    };
    let ctx = R7Ctx {
        role,
        class_of: &class,
        git: &git,
    };
    shell_write_hit(command, &ctx).map(|h| {
        assert!(!h.reason.is_empty() && !h.what.is_empty(), "{h:?}");
        assert_eq!(h.paths.len(), h.classes.len(), "{h:?}");
        h.paths
    })
}

const O: Role = Role::Orchestrator;

#[test]
fn child_cd_to_own_toplevel_is_not_a_directory_change() {
    let top = [("rev-parse --show-toplevel", "C:/repo/wt\n")];
    let cases: &[(&str, bool)] = &[
        ("cd C:/repo/wt && git add a.rs", false),
        ("cd \"C:\\repo\\WT\" && git add a.rs", false),
        ("cd /c/repo/wt/ && git add a.rs", false),
        ("cd . && git add a.rs", false),
        ("cd C:/repo/wt/link/.. && git add a.rs", true),
        ("cd C:/repo/wt/x/../ && git add a.rs", true),
        ("cd C:/repo/other && git add a.rs", true),
        ("cd ../other && git add a.rs", true),
        ("cd \"$X\" && git add a.rs", true),
        ("cd $(pwd) && git add a.rs", true),
        ("cd && git add a.rs", true),
        ("cd - && git add a.rs", true),
        ("pushd C:/repo/wt && git add a.rs", true),
    ];
    for (cmd, refused) in cases {
        assert_eq!(hit(Role::Coder, cmd, &top).is_some(), *refused, "{cmd}");
    }
}

#[test]
fn child_runs_rebase_reset_stash_checkout_on_its_own_branch() {
    let src = ".env\n";
    let main = &[("rev-parse --abbrev-ref HEAD", "main\n")];
    let main_head1 = &[
        ("rev-parse --abbrev-ref HEAD", "main\n"),
        ("rev-parse --verify -q HEAD~1^{commit}", "abc\n"),
    ];
    let main_head = &[
        (
            "rev-parse --abbrev-ref HEAD",
            "main
",
        ),
        (
            "rev-parse --verify -q HEAD^{commit}",
            "abc
",
        ),
    ];
    let x = ("rev-parse --verify -q x^{commit}", "abc\n");
    let c = Role::Coder;
    let rows: &[GitRow] = &[
        // allowed on a child branch
        (c, "git rebase x", &[], false),
        (c, "git rebase --onto a b", &[], false),
        (c, "git rebase --continue", &[], false),
        (c, "git rebase --skip", &[], false),
        (c, "git rebase --abort", &[], false),
        (c, "git reset", &[], false),
        (c, "git reset --soft HEAD~1", &[], false),
        (c, "git reset --mixed HEAD~1", &[], false),
        (c, "git reset --hard x", &[], false),
        (c, "git reset --keep x", &[], false),
        (c, "git reset --merge", &[], false),
        (c, "git stash", &[], false),
        (c, "git stash push", &[], false),
        (c, "git stash pop", &[], false),
        (c, "git stash apply", &[], false),
        (c, "git stash drop", &[], false),
        (c, "git stash list", &[], false),
        (c, "git stash show", &[], false),
        (c, "git checkout x -- docs/a.md", &[x], false),
        (c, "git checkout x docs/a.md docs/b.md", &[x], false),
        (Role::Writer, "git rebase x", &[], false),
        // judged by the files they change
        (
            c,
            "git rebase --continue",
            &[("diff --name-only HEAD", src)],
            true,
        ),
        (
            c,
            "git rebase --abort",
            &[("diff --name-only HEAD", src)],
            true,
        ),
        (
            c,
            "git reset --hard x",
            &[("diff --name-only HEAD x", src)],
            true,
        ),
        (
            c,
            "git checkout x .env",
            &[x, ("diff --name-only -- .env", src)],
            true,
        ),
        // refused for a child
        (c, "git rebase -i x", &[], true),
        (c, "git rebase --interactive x", &[], true),
        (c, "git rebase --exec ls x", &[], true),
        (c, "git rebase -x ls x", &[], true),
        (c, "git switch x", &[], true),
        (c, "git switch -c x", &[], true),
        (c, "git checkout x", &[x], true),
        (c, "git checkout -b x", &[], true),
        (c, "git checkout -B x", &[], true),
        (c, "git checkout --orphan x", &[], true),
        (c, "git pull", &[], true),
        (c, "git push", &[], true),
        (c, "git push --force-with-lease", &[], true),
        // redirected
        (c, "git -C ../m rebase x", &[], true),
        (c, "git -C ../m rebase --continue", &[], true),
        (c, "git -C ../m reset --hard x", &[], true),
        (c, "git --git-dir=../m/.git reset", &[], true),
        (c, "git -C ../m stash", &[], true),
        (c, "git -C ../m checkout x -- a", &[], true),
        (c, "GIT_DIR=../m/.git git stash pop", &[], true),
        (c, "cd ../m && git reset --hard x", &[], true),
        (c, "cd ../m && git stash", &[], true),
        (c, "cd ../m && git rebase x", &[], true),
        // on main: a reset that moves it, every role
        (O, "git reset --hard x", main, true),
        (O, "git reset --hard", main, true),
        (O, "git reset --merge", main, true),
        (O, "git reset --keep", main, true),
        (O, "git reset HEAD~1", main_head1, true),
        (c, "git reset --hard x", main, true),
        (O, "git reset", main, false),
        (O, "git reset -- docs/a.md", main, false),
        (O, "git reset --soft", main, false),
        // review defects D1-D9
        (c, "git checkout -", &[], true),
        (c, "git checkout --detach", &[], true),
        (c, "git checkout -d x", &[], true),
        (c, "git checkout x --", &[x], true),
        (c, "git checkout -bfoo", &[], true),
        (c, "git checkout -Bfoo", &[], true),
        (c, "git checkout --orphan=foo", &[], true),
        (
            c,
            "git checkout feat2",
            &[(
                "for-each-ref --format=%(refname) refs/remotes/*/feat2",
                "refs/remotes/origin/feat2
",
            )],
            true,
        ),
        (c, "git rebase up br", &[], true),
        (c, "git rebase --onto a b c", &[], true),
        (c, "git stash branch n", &[], true),
        (c, "git rebase -ix cmd", &[], true),
        (c, "git rebase -xls", &[], true),
        (c, "git rebase --exe=ls x", &[], true),
        (c, "git rebase --int", &[], true),
        (c, "git rebase -s ours x", &[], false),
        (c, "git update-ref refs/heads/feat x", &[], true),
        (c, "git symbolic-ref HEAD refs/heads/feat", &[], true),
        (c, "git branch -f feat x", &[], true),
        (c, "git branch -D other", &[], true),
        (c, "git branch -m new", &[], true),
        (c, "git branch -fq other", &[], true),
        (c, "git branch --delete other", &[], true),
        (c, "git branch --force other", &[], true),
        (c, "git branch other", &[], true),
        (c, "git branch", &[], false),
        (O, "git update-ref refs/heads/main x", &[], true),
        (O, "git update-ref -d refs/heads/master", &[], true),
        (O, "git symbolic-ref HEAD refs/heads/main", &[], true),
        (O, "git branch -f main x", &[], true),
        (O, "git branch -D main", &[], true),
        (O, "git branch -m main old", &[], true),
        (O, "git branch -m old", main, true),
        (O, "git branch -D other", &[], false),
        (O, "git branch -d feat", main, false),
        (O, "git branch -D feat", main, false),
        (O, "git branch --delete feat", main, false),
        (O, "git branch -f feat abc", main, false),
        (O, "git branch -d main", main, true),
        (O, "git branch -D master", main, true),
        (O, "git branch -m new", main, true),
        (O, "git branch -M new", main, true),
        (O, "git branch --move new", main, true),
        (O, "git branch -c new", main, true),
        (O, "git branch -m main old", main, true),
        (O, "git branch -f main x", main, true),
        (O, "git update-ref refs/heads/feat x", &[], false),
        (O, "git symbolic-ref HEAD", &[], false),
        (O, "git reset HEAD docs/a.md", main_head, false),
        (O, "git reset HEAD -- docs/a.md", main_head, false),
        (O, "git reset HEAD~1", main_head1, true),
        // D10-D12
        (c, "git checkout -fb foo", &[], true),
        (c, "git checkout -qb foo", &[], true),
        (c, "git checkout -mb foo", &[], true),
        (c, "git checkout -fB foo", &[], true),
        (c, "git checkout -ft foo", &[], true),
        (O, "git update-ref -m msg refs/heads/main x", &[], true),
        (O, "git update-ref HEAD x", main, true),
        (O, "git update-ref HEAD x", &[], false),
        (O, "git update-ref -m msg refs/heads/feat x", &[], false),
        (c, "git branch tmp", &[], true),
        (c, "git branch tmp x", &[], true),
        (c, "git worktree add ../x", &[], true),
        (c, "git worktree add -b y ../x", &[], true),
        (c, "git fetch . x:refs/heads/y", &[], true),
        (c, "git fetch ../repo", &[], true),
        (c, "git fetch origin +a:refs/remotes/origin/b", &[], true),
        (c, "git fetch", &[], false),
        (c, "git fetch origin", &[], false),
        (c, "git fetch origin main", &[], false),
        (c, "git branch", &[], false),
        (c, "git branch -a", &[], false),
        (c, "git branch -r", &[], false),
        (c, "git branch --show-current", &[], false),
        (c, "git branch --list feat*", &[], false),
        (c, "git branch --contains x", &[], false),
        (O, "git branch tmp x", &[], false),
        (O, "git worktree add ../x", &[], false),
        // D13
        (c, "git remote add x .", &[], true),
        (c, "git remote set-url origin .", &[], true),
        (c, "git remote rename origin o", &[], true),
        (c, "git remote remove origin", &[], true),
        (c, "git remote rm origin", &[], true),
        (c, "git remote set-head origin main", &[], true),
        (c, "git remote set-branches origin x", &[], true),
        (c, "git remote prune origin", &[], true),
        (c, "git remote", &[], false),
        (c, "git remote -v", &[], false),
        (c, "git remote show origin", &[], false),
        (c, "git remote get-url origin", &[], false),
        (c, "git config remote.origin.url .", &[], true),
        (c, "git config --global url.x.insteadOf y", &[], true),
        (c, "git config --add remote.x.fetch y", &[], true),
        (c, "git config --unset remote.origin.url", &[], true),
        (c, "git config alias.x !ls", &[], true),
        (c, "git config set remote.origin.url .", &[], true),
        (c, "git config --edit", &[], true),
        (c, "git config remote.origin.url", &[], false),
        (c, "git config --get remote.origin.url", &[], false),
        (c, "git config --get-regexp remote", &[], false),
        (c, "git config --list", &[], false),
        (c, "git config -l --show-origin", &[], false),
        (c, "git config get remote.origin.url", &[], false),
        (c, "git -c remote.x.url=. fetch x", &[], true),
        (c, "git -c url.x.insteadOf=y fetch x", &[], true),
        (c, "git -c core.worktree=. fetch", &[], true),
        (c, "git -c user.name=x fetch origin", &[], false),
        (c, "git fetch --all", &[], false),
        (c, "git fetch --multiple a b", &[], false),
        (O, "git remote add x .", &[], false),
        (O, "git config remote.origin.url .", &[], false),
        // orchestrator on its own branch unchanged
        (O, "git reset --hard x", &[], false),
    ];
    for (role, command, git, refused) in rows {
        let got = hit(*role, command, git);
        assert_eq!(got.is_some(), *refused, "{} `{command}` {git:?}", role.id());
    }
}

/// `(role, command, git answers, refused)`.
type GitRow<'a> = (Role, &'a str, &'a [(&'a str, &'a str)], bool);

#[test]
fn write_shaped_commands_on_a_denied_class_are_refused() {
    let denied: &[(Role, &str, &str)] = &[
        (O, "echo x > src/lib.rs", "src/lib.rs"),
        (O, "echo x>src/lib.rs", "src/lib.rs"),
        (O, "echo x >| src/a.rs", "src/a.rs"),
        (O, "echo x >> src/a.rs && echo ok", "src/a.rs"),
        (O, "cat a | tee -a src/lib.rs", "src/lib.rs"),
        (O, "sed -i 's/a/b/' src/lib.rs", "src/lib.rs"),
        (O, "sed --in-place -e s/a/b/ src/lib.rs", "src/lib.rs"),
        (O, "perl -pi -e 's/a/b/' src/lib.rs", "src/lib.rs"),
        (O, "cp x.rs src/", "src/x.rs"),
        (O, "cp docs/a.md src/b.rs", "src/b.rs"),
        (O, "mv src/lib.rs docs/x.md", "src/lib.rs"),
        (O, "rm -rf src/lib.rs", "src/lib.rs"),
        (O, "truncate -s 0 src/lib.rs", "src/lib.rs"),
        (O, "dd if=/dev/zero of=src/lib.rs bs=1", "src/lib.rs"),
        (O, "install -m 644 a src/x.rs", "src/x.rs"),
        (O, "patch src/lib.rs fix.diff", "src/lib.rs"),
        (O, "ln -s a src/x.rs", "src/x.rs"),
        (O, "env FOO=1 sudo rm src/lib.rs", "src/lib.rs"),
        (O, "bash -c \"rm src/lib.rs\"", "src/lib.rs"),
        (
            O,
            "python -c \"open('src/lib.rs','w').write('x')\"",
            "src/lib.rs",
        ),
        (
            O,
            "python3 -c \"import os; os.remove('src/lib.rs')\"",
            "src/lib.rs",
        ),
        (
            O,
            "node -e \"require('fs').writeFileSync('src/a.ts','x')\"",
            "src/a.ts",
        ),
        (
            O,
            "pwsh -c \"Set-Content -Path src/lib.rs -Value x\"",
            "src/lib.rs",
        ),
        (O, "Set-Content src/lib.rs x", "src/lib.rs"),
        (Role::Coder, "echo k > .env", ".env"),
        (Role::Writer, "rm src/lib.rs", "src/lib.rs"),
        (Role::Scout, "echo x > notes.txt", "notes.txt"),
        (Role::Reviewer, "sed -i s/a/b/ docs/a.md", "docs/a.md"),
    ];
    for (role, command, path) in denied {
        assert_eq!(
            hit(*role, command, &[]),
            Some(vec![(*path).to_string()]),
            "{} `{command}`",
            role.id()
        );
    }
}

#[test]
fn allowed_targets_reads_and_quoted_text_run() {
    let allowed: &[(Role, &str)] = &[
        (O, "echo x >> docs/a.md"),
        (O, "cargo test -p x 2>&1 > /dev/null"),
        (O, "echo x > nul"),
        (O, "echo \"a > src/lib.rs\""),
        (O, "sed 's/a/b/' src/lib.rs"),
        (O, "sed -i.bak -e s/a/b/ docs/a.md"),
        (O, "cp src/lib.rs docs/lib.md"),
        (O, "rm docs/a.md"),
        (O, "python3 -c \"print(open('src/lib.rs').read())\""),
        (O, "'x' | Out-File docs/a.md"),
        (O, "git status && git diff > docs/d.md"),
        (O, "git -C . --no-pager log --oneline"),
        (O, "grep -rn foo src"),
        (O, "echo $X > src/$NAME.rs"),
        (Role::Coder, "rm src/lib.rs && echo x > src/a.rs"),
        (Role::Writer, "echo x > docs/a.md"),
        (Role::Scout, "cargo test -p x"),
    ];
    for (role, command) in allowed {
        assert_eq!(hit(*role, command, &[]), None, "{} `{command}`", role.id());
    }
}

#[test]
fn git_tree_changes_are_judged_by_the_files_they_touch() {
    let src = "src/lib.rs\n";
    let docs = "docs/a.md\n";
    let rows: &[GitRow] = &[
        (
            O,
            "git commit -m x",
            &[("diff --cached --name-only", src)],
            true,
        ),
        (
            O,
            "git commit -m x",
            &[("diff --cached --name-only", docs)],
            false,
        ),
        (O, "git commit -am x", &[("diff --name-only", src)], true),
        (O, "git commit -m x", &[("diff --name-only", src)], false),
        (
            O,
            "git checkout -- src/lib.rs",
            &[("diff --name-only -- src/lib.rs", src)],
            true,
        ),
        (
            O,
            "git restore docs/a.md",
            &[("diff --name-only -- docs/a.md", docs)],
            false,
        ),
        (
            O,
            "git checkout feature",
            &[
                ("rev-parse --verify -q feature^{commit}", "abc\n"),
                ("diff --name-only HEAD feature", src),
            ],
            true,
        ),
        (
            O,
            "git checkout feature",
            &[
                ("rev-parse --verify -q feature^{commit}", "abc\n"),
                ("diff --name-only HEAD feature", docs),
            ],
            false,
        ),
        (O, "git stash", &[("diff --name-only HEAD", src)], true),
        (O, "git stash", &[("diff --name-only HEAD", docs)], false),
        (
            O,
            "git stash list",
            &[("diff --name-only HEAD", src)],
            false,
        ),
        (
            O,
            "git stash pop",
            &[("stash show --name-only stash@{0}", src)],
            true,
        ),
        (
            O,
            "git reset --hard",
            &[("diff --name-only HEAD", src)],
            true,
        ),
        (
            O,
            "git reset HEAD~1",
            &[("diff --name-only HEAD", src)],
            false,
        ),
        (
            O,
            "git merge other",
            &[("diff --name-only HEAD...other", src)],
            true,
        ),
        (
            O,
            "git cherry-pick abc",
            &[("show --name-only --format= abc", src)],
            true,
        ),
        (
            O,
            "git clean -fd",
            &[("clean -n -d", "Would remove src/x.rs\n")],
            true,
        ),
        (
            O,
            "git clean -n",
            &[("clean -n", "Would remove src/x.rs\n")],
            false,
        ),
        (
            O,
            "git apply fix.diff",
            &[("apply --numstat fix.diff", "1\t0\tsrc/lib.rs\n")],
            true,
        ),
        (O, "git push origin main", &[], true),
        (O, "git push origin HEAD:master", &[], true),
        (O, "git push -u origin feat", &[], false),
        (
            O,
            "git push",
            &[("rev-parse --abbrev-ref HEAD", "main\n")],
            true,
        ),
        (
            O,
            "git merge feat",
            &[("rev-parse --abbrev-ref HEAD", "main\n")],
            true,
        ),
        (O, "git worktree remove .", &[], true),
        (O, "git worktree remove ../x", &[], false),
        (Role::Coder, "git worktree remove ../x", &[], true),
        (Role::Coder, "git push -u origin feat", &[], true),
        (Role::Coder, "git switch other", &[], true),
        (Role::Coder, "git checkout -b x", &[], true),
        (Role::Coder, "git merge 2026-11-27-x", &[], false),
        (Role::Coder, "git merge --abort", &[], false),
        (Role::Coder, "git merge --continue", &[], false),
        (Role::Writer, "git merge main", &[], false),
        (
            Role::Coder,
            "git merge x",
            &[("rev-parse --abbrev-ref HEAD", "main\n")],
            true,
        ),
        (Role::Coder, "git rebase --abort", &[], false),
        (Role::Coder, "git -C ../main merge x", &[], true),
        (Role::Coder, "git -C . merge x", &[], true),
        (Role::Coder, "git -C../main merge x", &[], true),
        (Role::Coder, "git --git-dir=../x/.git merge x", &[], true),
        (
            Role::Coder,
            "git --git-dir ../x/.git merge --abort",
            &[],
            true,
        ),
        (Role::Coder, "git --work-tree=.. merge x", &[], true),
        (Role::Coder, "git -c core.worktree=.. merge x", &[], true),
        (Role::Coder, "git -C ../main rebase --abort", &[], true),
        (Role::Coder, "git -c user.name=x merge x", &[], false),
        (Role::Coder, "GIT_DIR=../m/.git git merge x", &[], true),
        (Role::Coder, "GIT_WORK_TREE=.. git merge x", &[], true),
        (Role::Coder, "env GIT_DIR=x git merge y", &[], true),
        (
            Role::Coder,
            "git --config-env=core.worktree=W merge x",
            &[],
            true,
        ),
        (
            Role::Coder,
            "git --config-env core.worktree=W merge x",
            &[],
            true,
        ),
        (Role::Coder, "FOO=1 git merge x", &[], false),
        (Role::Coder, "cd ../m && git merge x", &[], true),
        (Role::Coder, "(cd ../m; git merge x)", &[], true),
        (Role::Coder, "pushd ../m; git merge x", &[], true),
        (Role::Coder, "bash -c \"cd ../m && git merge x\"", &[], true),
        (Role::Coder, "cd ../m; bash -c \"git merge x\"", &[], true),
        (Role::Coder, "cd ../m && git merge --abort", &[], true),
        (Role::Coder, "cd . && ls", &[], false),
        (Role::Coder, "git merge x", &[], false),
        (Role::Coder, "git rebase main", &[], false),
        (Role::Coder, "git pull", &[], true),
        (Role::Coder, "git rebase origin/main", &[], false),
        (
            Role::Coder,
            "git checkout -- src/lib.rs",
            &[("diff --name-only -- src/lib.rs", src)],
            false,
        ),
        (
            Role::Coder,
            "git commit -m x",
            &[("diff --cached --name-only", src)],
            false,
        ),
        (
            Role::Coder,
            "git commit -m x",
            &[("diff --cached --name-only", ".env\n")],
            true,
        ),
    ];
    for (role, command, git, refused) in rows {
        assert_eq!(
            hit(*role, command, git).is_some(),
            *refused,
            "{} `{command}` {git:?}",
            role.id()
        );
    }
}

#[test]
fn child_redirected_git_runs_only_read_only_subcommands() {
    let c = Role::Coder;
    let rows: &[(Role, &str, bool)] = &[
        (
            c,
            "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=remote.origin.url GIT_CONFIG_VALUE_0=. git fetch origin",
            true,
        ),
        (c, "GIT_DIR=x git fetch", true),
        (c, "git -C ../other fetch", true),
        (c, "git -C ../other commit -m x", true),
        (c, "git --git-dir=../o/.git update-ref refs/heads/x y", true),
        (c, "cd ../o && git commit -m x", true),
        (c, "GIT_INDEX_FILE=x git add a", true),
        (c, "git -C ../o branch x", true),
        (c, "git -C ../o config user.name x", true),
        (Role::Writer, "git -C ../o tag v1", true),
        (c, "git -C ../o log --output=x", true),
        (c, "git -C ../o diff --output x", true),
        (c, "git -C ../o show --output=x", true),
        (c, "git -C ../o grep -Ovi x", true),
        (c, "git -C ../o grep --open-files-in-pager x", true),
        (c, "git -C ../o help log", true),
        (c, "git -C ../o branch --set-upstream-to=origin/x", true),
        (c, "git -C ../o branch --unset-upstream", true),
        (c, "git -C ../o branch --edit-description", true),
        (c, "git -c core.fsmonitor=x -C ../o status", true),
        (c, "git -C ../o branch", false),
        (c, "git -C . status", false),
        (c, "git -C ../o log --oneline", false),
        (c, "GIT_DIR=x git rev-parse HEAD", false),
        (c, "git -C ../o branch --list", false),
        (c, "git -C ../o config --get user.name", false),
        (c, "git -C ../o stash list", false),
        (c, "git -C ../o --no-pager diff", false),
        (O, "git -C ../o fetch", false),
    ];
    for (role, command, refused) in rows {
        assert_eq!(
            hit(*role, command, &[]).is_some(),
            *refused,
            "{} `{command}`",
            role.id()
        );
    }
}

/// `full_shell` judge on branch `main`: `None` = allowed, `Some(reason)` = refused. `solo` =
/// the solo probe's answer; `full` = off runs today's [`shell_write_hit`]. Records the `-C` dirs
/// the probe was asked about.
fn full_hit(role: Role, command: &str, solo: bool, full: bool) -> Option<String> {
    let git = |args: &[&str]| -> Option<String> {
        match args.join(" ").as_str() {
            "rev-parse --abbrev-ref HEAD" => Some("main\n".into()),
            k if k.starts_with("rev-parse --verify -q ") => Some("abc\n".into()),
            _ => Some(String::new()),
        }
    };
    let ctx = R7Ctx {
        role,
        class_of: &class,
        git: &git,
    };
    let probe = |_dir: Option<&str>| solo;
    let got = if full {
        common::rule_hook::shell_write_hit_full(command, &ctx, &probe)
    } else {
        shell_write_hit(command, &ctx)
    };
    got.map(|h| h.reason)
}

#[test]
fn full_shell_lifts_main_merge_commit_and_solo_push_but_keeps_the_hard_list() {
    let non_solo = common::rule_hook::NON_SOLO_PUSH;
    // (command, solo, refused reason substring or "" = allowed)
    let rows: &[(&str, bool, &str)] = &[
        ("git push origin main", true, ""),
        ("git push", true, ""),
        ("git push origin main", false, non_solo),
        ("git push", false, non_solo),
        ("git push --all", false, non_solo),
        ("git push -u origin feat", false, ""),
        ("git push origin HEAD:refs/heads/feat", false, ""),
        ("git merge feat", false, ""),
        ("git merge --no-ff feat -m x", false, ""),
        ("git pull", false, ""),
        ("git cherry-pick abc", false, ""),
        ("git revert abc", false, ""),
        ("git commit -m x", false, ""),
        ("git -C ../other merge feat", false, ""),
        // hard list, solo or not
        ("git push -f origin main", true, "force"),
        ("git push --force origin main", true, "force"),
        ("git push --force-with-lease origin main", true, "force"),
        ("git push origin +main", true, "force"),
        ("git push --mirror", true, "force"),
        ("git push origin :main", true, "force"),
        ("git push -f origin main", false, "force"),
        ("git reset --hard", true, "resets"),
        ("git reset --merge", true, "resets"),
        ("git reset --keep HEAD~1", true, "resets"),
        ("git reset HEAD~1", true, "resets"),
        ("git rebase feat", true, "merges into main"),
        ("git branch -D main", true, "deletes"),
        ("git branch -d --force master", true, "deletes"),
        ("git branch --delete --force main", true, "deletes"),
        ("git filter-branch --all", true, "rewrites history"),
        ("git filter-repo --path x", true, "rewrites history"),
        ("cargo xtask deploy", true, "deploys"),
        ("deploy --prod", true, "deploys"),
        ("echo ok && cargo xtask deploy", true, "deploys"),
        ("bash -c \"git push -f origin main\"", true, "force"),
    ];
    for (command, solo, want) in rows {
        let got = full_hit(O, command, *solo, true);
        match (*want, got) {
            ("", None) => {}
            (w, Some(r)) if !w.is_empty() && r.contains(w) => {}
            (w, g) => panic!("`{command}` solo={solo}: want {w:?}, got {g:?}"),
        }
    }
}

#[test]
fn full_shell_off_or_a_child_role_is_judged_as_today() {
    let rows = [
        "git push origin main",
        "git push",
        "git merge feat",
        "git pull",
        "git cherry-pick abc",
        "git reset --hard",
        "git rebase feat",
        "git branch -D main",
    ];
    for command in rows {
        for solo in [true, false] {
            assert!(
                full_hit(O, command, solo, false).is_some(),
                "off `{command}`"
            );
            for role in [Role::Coder, Role::Reviewer] {
                assert_eq!(
                    full_hit(role, command, solo, true),
                    full_hit(role, command, solo, false),
                    "{} `{command}`",
                    role.id()
                );
                assert!(full_hit(role, command, solo, true).is_some(), "{command}");
            }
        }
    }
    // Off: no deploy refusal by R7, and a commit on main judged by files only.
    assert_eq!(full_hit(O, "cargo xtask deploy", true, false), None);
    assert_eq!(full_hit(O, "git commit -m x", true, false), None);
}

/// `full_shell` orchestrator on `branch`; git answers by `args.join(" ")` (else `None`). The
/// solo probe: the cwd (`None`) = `solo`; a redirected dir is solo only when it names `solo`.
fn fh(command: &str, solo: bool, branch: &str, answers: &[(&str, &str)]) -> Option<String> {
    let head = format!("{branch}\n");
    let git = |args: &[&str]| -> Option<String> {
        let key = args.join(" ");
        if key == "rev-parse --abbrev-ref HEAD" {
            return Some(head.clone());
        }
        answers
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| (*v).to_string())
    };
    let ctx = R7Ctx {
        role: O,
        class_of: &class,
        git: &git,
    };
    let probe = |d: Option<&str>| d.map_or(solo, |d| d.contains("solo"));
    common::rule_hook::shell_write_hit_full(command, &ctx, &probe).map(|h| h.reason)
}

/// `(command, solo, branch, git answers)`.
type FullRow<'a> = (&'a str, bool, &'a str, &'a [(&'a str, &'a str)]);

fn refused(rows: &[FullRow]) {
    for (command, solo, branch, answers) in rows {
        assert!(
            fh(command, *solo, branch, answers).is_some(),
            "`{command}` solo={solo} on {branch}: must be refused"
        );
    }
}

#[test]
fn full_shell_d1_glob_and_prune_pushes_are_refused() {
    refused(&[
        (
            "git push origin 'refs/heads/*:refs/heads/*'",
            false,
            "feat",
            &[],
        ),
        ("git push origin 'm*'", false, "feat", &[]),
        ("git push origin 'feat:refs/heads/ma*'", false, "feat", &[]),
        ("git push --prune origin feat:feat", false, "feat", &[]),
        ("git push --branches origin", false, "feat", &[]),
        (
            "git push origin '+refs/heads/*:refs/heads/*'",
            true,
            "feat",
            &[],
        ),
        (
            "git push --prune origin 'refs/heads/*:refs/heads/*'",
            true,
            "feat",
            &[],
        ),
    ]);
}

#[test]
fn full_shell_d2_aliases_are_refused_or_judged_as_their_expansion() {
    let alias = &[("config --get alias.p", "push\n")][..];
    let bang = &[("config --get alias.p", "!git push origin main\n")][..];
    refused(&[
        ("git -c alias.p=push p origin main", true, "feat", &[]),
        ("git -c Alias.p=push status", true, "feat", &[]),
        (
            "git --config-env=alias.p=X p origin main",
            true,
            "feat",
            &[],
        ),
        (
            "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=alias.p GIT_CONFIG_VALUE_0=push git p",
            true,
            "feat",
            &[],
        ),
        ("git config alias.p push", true, "feat", &[]),
        ("git config --global alias.p push", true, "feat", &[]),
        ("git config set alias.p push", true, "feat", &[]),
        ("git p origin main", false, "feat", alias),
        ("git p origin main", true, "feat", bang),
        ("git p origin feat", true, "feat", &[]),
    ]);
    // A plain alias of a safe expansion is judged as that expansion.
    assert_eq!(fh("git p -u origin feat", false, "feat", alias), None);
    assert_eq!(fh("git config --get alias.p", false, "feat", &[]), None);
}

#[test]
fn full_shell_d3_xargs_send_pack_and_subtree_pushes_are_refused() {
    refused(&[
        ("echo main | xargs git push origin", false, "feat", &[]),
        (
            "echo main | xargs -I{} git push origin {}",
            true,
            "feat",
            &[],
        ),
        ("parallel git push origin ::: main", true, "feat", &[]),
        (
            "find . -name x -exec git push origin main \\;",
            true,
            "feat",
            &[],
        ),
        ("git send-pack origin main", true, "feat", &[]),
        ("git subtree push --prefix x origin main", true, "feat", &[]),
    ]);
}

#[test]
fn full_shell_d4_deploy_anywhere_is_refused() {
    refused(&[
        ("bash -c \"cargo xtask deploy\"", true, "feat", &[]),
        ("sh -c 'echo x; cargo xtask deploy'", true, "feat", &[]),
        (
            "pwsh -NoProfile -Command \"cargo xtask deploy\"",
            true,
            "feat",
            &[],
        ),
        ("cmd /c cargo xtask deploy", true, "feat", &[]),
        ("eval \"cargo xtask deploy\"", true, "feat", &[]),
        ("cargo run -p xtask -- deploy", true, "feat", &[]),
        ("cargo xtask DEPLOY", true, "feat", &[]),
        ("just deploy:prod", true, "feat", &[]),
        ("./tool --deploy", true, "feat", &[]),
        ("./scripts/deploy.sh", true, "feat", &[]),
        ("cmd /c git push origin main", false, "feat", &[]),
        ("bash -c \"echo; git push origin main\"", false, "feat", &[]),
    ]);
}

#[test]
fn full_shell_d5_redirected_git_probes_the_target_dir() {
    let other_main = &[("-C ../other rev-parse --abbrev-ref HEAD", "main\n")][..];
    refused(&[
        ("git -C ../team push origin main", true, "feat", &[]),
        (
            "git --git-dir=../team/.git push origin main",
            true,
            "feat",
            &[],
        ),
        (
            "git --git-dir ../team/.git push origin main",
            true,
            "feat",
            &[],
        ),
        (
            "git --work-tree=../team push origin main",
            true,
            "feat",
            &[],
        ),
        (
            "GIT_DIR=../team/.git git push origin main",
            true,
            "feat",
            &[],
        ),
        ("cd ../team && git push origin main", true, "feat", &[]),
        ("git -C ../other reset --hard", true, "feat", other_main),
        ("git -C ../other rebase x", true, "feat", other_main),
        ("cd ../other && git reset --hard", true, "feat", &[]),
    ]);
    assert_eq!(
        fh("git -C ../solo push origin main", false, "feat", &[]),
        None
    );
}

#[test]
fn full_shell_d6_a_push_whose_destination_is_unproven_is_refused_in_a_non_solo_repo() {
    let upstream = &[
        ("config --get push.default", "upstream\n"),
        ("config --get branch.feat.merge", "refs/heads/main\n"),
    ][..];
    let mapped = &[(
        "config --get-all remote.origin.push",
        "refs/heads/*:refs/heads/main\n",
    )][..];
    let push_main = &[(
        "rev-parse --abbrev-ref --symbolic-full-name @{push}",
        "origin/main\n",
    )][..];
    refused(&[
        ("git push", false, "feat", &[]),
        ("git push origin", false, "feat", &[]),
        ("git push -u origin feat", false, "feat", upstream),
        ("git push origin HEAD", false, "feat", upstream),
        ("git push origin feat", false, "feat", mapped),
        ("git push --repo=origin feat", false, "feat", &[]),
        ("git push origin HEAD:HEAD", false, "feat", &[]),
        ("git push -f", true, "feat", push_main),
        ("git push --force", true, "feat", &[]),
    ]);
    // Fail closed: even a proven upstream does not open a bare push in a non-solo repo.
    let push_feat = &[(
        "rev-parse --abbrev-ref --symbolic-full-name @{push}",
        "origin/feat\n",
    )][..];
    assert!(fh("git push", false, "feat", push_feat).is_some());
    // Accepted false positive: a message that names deploy.
    assert!(fh("git commit -m 'fix deploy script'", false, "main", &[]).is_some());
    let msg = fh("git push", false, "feat", &[]).unwrap();
    assert!(msg.contains("git push -u origin <branch>"), "{msg}");
}

#[test]
fn full_shell_d8_shell_expansion_and_case_variants_are_unproven() {
    refused(&[
        ("git push origin $B", false, "feat", &[]),
        ("git push origin ${B}", false, "feat", &[]),
        ("git push origin \"$(echo main)\"", false, "feat", &[]),
        ("git push origin $(echo main)", false, "feat", &[]),
        ("git push origin `echo main`", false, "feat", &[]),
        ("git push origin feat:$B", false, "feat", &[]),
        ("git push $R feat", false, "feat", &[]),
        ("git push origin %B%", false, "feat", &[]),
        ("git push origin ~/x", false, "feat", &[]),
        ("git push origin {feat,main}", false, "feat", &[]),
        ("git push origin feat:{main,x}", false, "feat", &[]),
        ("git push -f origin $B", true, "feat", &[]),
        ("git push origin :$B", true, "feat", &[]),
        ("git push origin feature:MAIN", false, "feat", &[]),
        ("git push origin refs/heads/Master", false, "feat", &[]),
        ("git push origin Main", false, "feat", &[]),
        ("git push -f origin feature:MAIN", true, "feat", &[]),
        ("git -C $D push -u origin feat", true, "feat", &[]),
        ("git -C ~/team push -u origin feat", true, "feat", &[]),
        ("git --git-dir=$G push -u origin feat", true, "feat", &[]),
        (
            "git --work-tree=`pwd` push -u origin feat",
            true,
            "feat",
            &[],
        ),
        ("git -C $D reset --hard", true, "feat", &[]),
        ("git -C %D% branch -D main", true, "feat", &[]),
    ]);
}

#[test]
fn full_shell_proven_pushes_still_run() {
    let push_feat = &[(
        "rev-parse --abbrev-ref --symbolic-full-name @{push}",
        "origin/feat\n",
    )][..];
    let rows: &[FullRow] = &[
        ("git push origin main", true, "feat", &[]),
        ("git push", true, "main", &[]),
        ("git push -u origin feature-x", false, "feat", &[]),
        ("git push origin HEAD:refs/heads/feat", false, "feat", &[]),
        ("git push origin feat:feat", false, "feat", &[]),
        ("git push -f origin feat", false, "feat", &[]),
        ("git push -f", true, "feat", push_feat),
        ("git push origin --delete old", false, "feat", &[]),
        ("git -C ../team push -u origin feature-x", true, "feat", &[]),
        ("git merge feat", false, "main", &[]),
        ("cargo test -p common", false, "main", &[]),
    ];
    for (command, solo, branch, answers) in rows {
        assert_eq!(
            fh(command, *solo, branch, answers),
            None,
            "`{command}` solo={solo}"
        );
    }
}

#[test]
fn full_shell_solo_probe_gets_the_dash_c_dir() {
    let git = |args: &[&str]| -> Option<String> {
        (args.join(" ") == "rev-parse --abbrev-ref HEAD").then(|| "feat\n".into())
    };
    let ctx = R7Ctx {
        role: O,
        class_of: &class,
        git: &git,
    };
    let asked = std::cell::RefCell::new(Vec::new());
    let probe = |d: Option<&str>| {
        asked.borrow_mut().push(d.map(str::to_owned));
        d == Some("../solo")
    };
    let run = |c: &str| common::rule_hook::shell_write_hit_full(c, &ctx, &probe).is_some();
    assert!(!run("git -C ../solo push origin main"));
    assert!(run("git -C ../team push origin main"));
    assert!(run("git push origin main"));
    assert!(!run("git push origin feat"), "a work branch never asks");
    assert_eq!(
        asked.into_inner(),
        [Some("../solo".into()), Some("../team".into()), None]
    );
}

/// Real git in `dir`: stdout on success, else `None`.
fn real_git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Temp repo on `main` with `src/lib.rs`; branch `feat` changes it.
fn two_branch_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    let run = |args: &[&str]| assert!(real_git(p, args).is_some(), "git {args:?}");
    run(&["init", "-q", "-b", "main"]);
    run(&["config", "user.email", "owner@example.com"]);
    run(&["config", "user.name", "Owner"]);
    std::fs::create_dir(p.join("src")).unwrap();
    std::fs::write(p.join("src/lib.rs"), "fn a() {}\n").unwrap();
    run(&["add", "."]);
    run(&["commit", "-q", "-m", "init"]);
    run(&["checkout", "-q", "-b", "feat"]);
    std::fs::write(p.join("src/lib.rs"), "fn b() {}\n").unwrap();
    run(&["commit", "-q", "-am", "feat"]);
    run(&["checkout", "-q", "main"]);
    dir
}

/// Design cpp-feedback-guards D3 (layer 3): the full_shell orchestrator switches a clean tree to
/// an existing local branch even when the branch differs in source files.
#[test]
fn full_shell_orchestrator_switches_a_clean_tree_to_an_existing_branch() {
    let repo = two_branch_repo();
    let p = repo.path();
    let git = |args: &[&str]| real_git(p, args);
    let judge = |role: Role, command: &str| {
        let ctx = R7Ctx {
            role,
            class_of: &class,
            git: &git,
        };
        common::rule_hook::shell_write_hit_full(command, &ctx, &|_| true).map(|h| h.reason)
    };
    for command in ["git checkout feat", "git switch feat", "git switch -q feat"] {
        assert_eq!(judge(O, command), None, "clean `{command}`");
        assert!(judge(Role::Coder, command).is_some(), "coder `{command}`");
        // full_shell off: judged by files as before.
        let ctx = R7Ctx {
            role: O,
            class_of: &class,
            git: &git,
        };
        assert!(shell_write_hit(command, &ctx).is_some(), "off `{command}`");
    }
    for command in [
        "git checkout -b x feat",
        "git checkout -B x feat",
        "git switch -c x feat",
        "git switch -C x feat",
        "git switch --create x feat",
        "git checkout --detach feat",
        "git switch --detach feat",
    ] {
        // Design orchestrator-git-open D1: the start point's files are no class hit any more.
        assert_eq!(judge(O, command), None, "`{command}`");
        assert!(judge(Role::Coder, command).is_some(), "coder `{command}`");
    }
    std::fs::write(p.join("src/lib.rs"), "fn dirty() {}\n").unwrap();
    for command in ["git checkout feat", "git switch feat"] {
        assert_eq!(judge(O, command), None, "dirty `{command}`");
        assert!(
            judge(Role::Coder, command).is_some(),
            "coder dirty `{command}`"
        );
    }
}

#[test]
fn heredoc_body_is_text_not_redirects() {
    let r = |c: &str| hit(Role::Coder, c, &[]);
    // Body holds `>=`, `>` and `;`: none is a redirect or separator.
    assert_eq!(
        r("python - <<'EOF'
if i>=0 and j>i:
  x = 1; y = 2 > .env
EOF
"),
        None
    );
    assert_eq!(
        r("python - <<\"EOF\"
if i>=0: pass
EOF"),
        None
    );
    // Partly quoted or backslashed delimiter: still a quoted heredoc.
    assert_eq!(
        r("cat <<E\"OF\"
a > .env
EOF"),
        None
    );
    assert_eq!(
        r("cat <<\\EOF
a > .env
EOF"),
        None
    );
    // Unterminated: the rest of the input is body.
    assert_eq!(
        r("cat <<'EOF'
a > .env"),
        None
    );
    // `<<-` ignores leading tabs on the terminator line.
    assert_eq!(
        r("cat <<-'EOF'
	a > .env
	EOF
"),
        None
    );
}

#[test]
fn heredoc_line_and_later_commands_are_still_judged() {
    let r = |c: &str| hit(Role::Coder, c, &[]);
    assert_eq!(
        r("cat <<'EOF' > .env
body
EOF"),
        Some(vec![".env".to_string()])
    );
    assert_eq!(
        r("cat <<'EOF'
body
EOF
echo x > .env"),
        Some(vec![".env".to_string()])
    );
    assert_eq!(
        r("cat <<-'EOF'
	body
	EOF
rm .env"),
        Some(vec![".env".to_string()])
    );
    // A near-miss terminator does not end the body early.
    assert_eq!(
        r("cat <<'EOF'
EOF2
a > .env
EOF"),
        None
    );
}

/// Git's answers on branch `main`, as [`full_hit`] gives them.
fn main_git(args: &[&str]) -> Option<String> {
    match args.join(" ").as_str() {
        "rev-parse --abbrev-ref HEAD" => Some("main\n".into()),
        k if k.starts_with("rev-parse --verify -q ") => Some("abc\n".into()),
        _ => Some(String::new()),
    }
}

/// The `full_shell` orchestrator's hit for `command` on branch `main`, with git answering as
/// [`full_hit`] does and the solo probe answering `solo`.
fn full_shell_hit(command: &str, solo: bool) -> Option<common::rule_hook::ShellHit> {
    let ctx = R7Ctx {
        role: O,
        class_of: &class,
        git: &main_git,
    };
    let probe = |_dir: Option<&str>| solo;
    common::rule_hook::shell_write_hit_full(command, &ctx, &probe)
}

/// [`full_shell_hit`] with `full_shell` off (today's classifier).
fn plain_shell_hit(command: &str) -> Option<common::rule_hook::ShellHit> {
    let ctx = R7Ctx {
        role: O,
        class_of: &class,
        git: &main_git,
    };
    shell_write_hit(command, &ctx)
}

/// Design orchestrator-git-open D1: under `full_shell` the orchestrator's shell is not judged by
/// file class at all (code, secret and vcs included); off, or for a child role, the class hit stays.
#[test]
fn full_shell_orchestrator_shell_has_no_class_hit() {
    let rows: &[(&str, Class)] = &[
        ("echo x > docs/x.md", Class::Docs),
        ("echo x > src/lib.rs", Class::Source),
        ("sed -i s/a/b/ src/x.rs", Class::Source),
        ("echo x > tests/a.rs", Class::Test),
        ("echo x > scripts/x.py", Class::Script),
        ("echo x > Cargo.toml", Class::Build),
        ("echo x > migrations/001.py", Class::Schema),
        ("echo x > .github/workflows/ci.yml", Class::Ci),
        ("echo x > public/logo.svg", Class::FrontendAsset),
        ("echo x > .env", Class::Secret),
        ("rm .git/config", Class::Vcs),
        (
            "echo ok && sed -i s/a/b/ src/x.rs && git push -u origin feat",
            Class::Source,
        ),
    ];
    for (command, class) in rows {
        assert_eq!(full_shell_hit(command, true), None, "`{command}`");
        if *class == Class::Docs {
            continue;
        }
        // Off: today's class hit for the orchestrator.
        let off = plain_shell_hit(command).unwrap_or_else(|| panic!("off `{command}`"));
        assert_eq!(off.classes, [*class], "`{command}`");
        assert_eq!(off.kind, None, "`{command}`");
    }
    // A class write chained before a dangerous command still names that command's kind.
    assert_eq!(
        full_shell_hit("echo x > src/lib.rs; git push -f origin main", true).and_then(|h| h.kind),
        Some("shell:force_push")
    );
    // `git reset --hard` over a dirty code file on a work branch: no class hit in full mode.
    let dirty: &[(&str, &str)] = &[("diff --name-only HEAD", "src/x.rs\n")];
    assert_eq!(fh("git reset --hard", true, "feat", dirty), None);
    assert_eq!(
        hit(O, "git reset --hard", dirty),
        Some(vec!["src/x.rs".to_string()]),
        "off: today's class hit"
    );
    assert_eq!(
        hit(Role::Reviewer, "git reset --hard", dirty),
        Some(vec!["src/x.rs".to_string()]),
        "a child keeps it"
    );
    // A child role keeps its class hit with full_shell on.
    let git = |_: &[&str]| -> Option<String> { Some("feat\n".into()) };
    let ctx = R7Ctx {
        role: Role::Reviewer,
        class_of: &class,
        git: &git,
    };
    let hit = common::rule_hook::shell_write_hit_full("sed -i s/a/b/ src/x.rs", &ctx, &|_| true)
        .expect("child class hit");
    assert_eq!(hit.classes, [Class::Source]);
}

/// D2: every dangerous `full_shell` hit names its `GUARD_ROUTES` kind; `harness::shell_guard`
/// turns that kind into the owner's card instead of a refusal.
#[test]
fn full_shell_dangerous_commands_name_their_kind() {
    let rows: &[(&str, bool, &str)] = &[
        ("cargo xtask deploy", true, "shell:deploy"),
        ("git push -f origin main", true, "shell:force_push"),
        ("git push origin main", false, "shell:push_main_non_solo"),
        ("git symbolic-ref HEAD main", true, "shell:symbolic_ref"),
        ("git reset --hard", true, "shell:main_rewrite"),
        ("git rebase feat", true, "shell:main_rewrite"),
        ("git send-pack origin main", true, "shell:full_shell_form"),
    ];
    for (command, solo, want) in rows {
        let hit = full_shell_hit(command, *solo).unwrap_or_else(|| panic!("`{command}`"));
        assert_eq!(hit.kind, Some(*want), "`{command}`: {hit:?}");
        // The same command names the same kind twice: the key built from it is stable.
        assert_eq!(
            hit.kind,
            full_shell_hit(command, *solo).expect("again").kind
        );
    }
    // The lift itself is no ask: a main merge in a solo repo and a non-solo work-branch push run.
    assert_eq!(full_shell_hit("git merge feat", true), None);
    assert_eq!(full_shell_hit("git push -u origin feat", false), None);
    // Outside full mode the labels stay today's: the owner card exists in full mode only.
    for (command, want) in [
        ("git reset --hard", "shell:force_push"),
        ("git rebase feat", "shell:push_main"),
    ] {
        assert_eq!(
            plain_shell_hit(command).and_then(|h| h.kind),
            Some(want),
            "`{command}`"
        );
    }
}

/// Feedback #25: a chain of `git -C <dir>` writes runs like each alone; the refusal comes from a
/// `cd` (or `GIT_DIR` env) anywhere in the line (`moved`/`env_redirected` in `full_gate`) and
/// names the segment that tripped.
#[test]
fn full_shell_chain_names_the_tripping_segment() {
    for c in [
        "git -C F:/x/main merge --no-ff b && git -C F:/x/main push origin main",
        "git -C ../m branch -d a && git -C ../m worktree remove ../w",
        "git -C F:/x/main merge b; git -C F:/x/main push origin main",
    ] {
        assert_eq!(full_shell_hit(c, true), None, "`{c}`");
    }
    let hit = full_shell_hit("cd F:/x/main && git merge b && git push origin main", true)
        .expect("cd then git write");
    assert_eq!(hit.kind, Some("shell:full_shell_form"));
    assert!(
        hit.reason.contains("[segment: `git merge b`]"),
        "{}",
        hit.reason
    );
    let hit = full_shell_hit("GIT_DIR=/x/.git git -C ../m branch -d a", true).expect("env");
    assert_eq!(hit.kind, Some("shell:full_shell_form"));
    assert!(
        hit.reason.contains("[segment: `GIT_DIR=/x/.git git"),
        "{}",
        hit.reason
    );
}

#[test]
fn unquoted_heredoc_body_is_still_scanned() {
    let r = |c: &str| hit(Role::Coder, c, &[]);
    // Bash expands `$(..)` and backticks in an unquoted body, so their redirects run.
    let env = Some(vec![".env".to_string()]);
    assert_eq!(
        r("cat <<EOF
$(echo x > .env)
EOF"),
        env
    );
    assert_eq!(
        r("cat <<EOF
`echo x > .env`
EOF"),
        env
    );
    assert_eq!(
        r("cat <<-EOF
	$(echo x > .env)
	EOF"),
        env
    );
}

/// Clears the in-place seam on drop (also on a panic: libtest reuses the thread).
struct InPlace;

impl Drop for InPlace {
    fn drop(&mut self) {
        common::rule_hook::in_place_for_test(None);
    }
}

fn in_place_seam(on: bool) -> InPlace {
    common::rule_hook::in_place_for_test(Some(on));
    InPlace
}

/// Owner 2026-12-07: the push card's key is the kind alone (no command hash), a valid grant key
/// whose session grant lasts the whole thread; a hashed key keeps the per-task lifetime.
#[test]
fn push_in_place_kind_only_key_is_a_thread_wide_grant() {
    let key = "shell:push_in_place";
    assert!(common::approval::is_valid_key(key));
    assert_eq!(common::approval::key_kind(key), key);
    assert!(common::approval::always_cards(key));
    assert!(common::approval::thread_wide(key));
    assert!(!common::approval::thread_wide(
        "shell:push_in_place-0123456789ab"
    ));
    assert!(!common::approval::thread_wide("shell:deploy-0123456789ab"));
    assert!(!common::approval::thread_wide("tool:merge_main"));
}

/// Design thread-settings P7: in place every top-level push (any branch, solo or not, full_shell
/// on or off) is `shell:push_in_place`, an always-card kind; a child keeps `shell:child_push`;
/// the full_shell orchestrator's commit on main stays allowed.
#[test]
fn push_in_place_is_the_always_card_kind_for_every_top_level_push() {
    let _ip = in_place_seam(true);
    for command in [
        "git push",
        "git push -u origin feat",
        "git push origin main",
    ] {
        for solo in [true, false] {
            let kind = full_shell_hit(command, solo).and_then(|h| h.kind);
            assert_eq!(kind, Some("shell:push_in_place"), "`{command}` solo={solo}");
        }
        assert_eq!(
            plain_shell_hit(command).and_then(|h| h.kind),
            Some("shell:push_in_place"),
            "`{command}` full_shell off"
        );
    }
    // The kind (and the key a card gets for it) always cards, even unattended.
    assert!(common::approval::always_cards("shell:push_in_place"));
    assert!(common::approval::always_cards(
        "shell:push_in_place-0123456789ab"
    ));
    assert!(!common::approval::always_cards("shell:push_main_non_solo"));
    // A child keeps its own refusal.
    let git = |_: &[&str]| -> Option<String> { Some("feat\n".into()) };
    let ctx = R7Ctx {
        role: Role::Coder,
        class_of: &class,
        git: &git,
    };
    assert_eq!(
        shell_write_hit("git push", &ctx).and_then(|h| h.kind),
        Some("shell:child_push")
    );
    // Commit on main by the full_shell orchestrator: not refused.
    assert_eq!(full_shell_hit("git commit -m x", true), None);
    assert_eq!(full_shell_hit("git commit -m x", false), None);
}

/// Worktree mode (seam off): push rules unchanged.
#[test]
fn push_in_place_off_keeps_the_worktree_push_rules() {
    let _ip = in_place_seam(false);
    assert_eq!(full_shell_hit("git push -u origin feat", false), None);
    assert_eq!(full_shell_hit("git push origin main", true), None);
    assert_eq!(
        full_shell_hit("git push origin main", false).and_then(|h| h.kind),
        Some("shell:push_main_non_solo")
    );
    assert_eq!(
        plain_shell_hit("git push origin main").and_then(|h| h.kind),
        Some("shell:push_main")
    );
}
