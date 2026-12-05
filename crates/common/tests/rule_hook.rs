//! In-turn rule hook (`common::rule_hook`): deny an R4/R5/R6 command before it runs, judged
//! against the owner's prompt and granted repo from the per-turn context file. Must fail open. docs/harness.md#rule-hook.

use std::path::Path;
use std::process::Command;

use common::rule_hook::{self, CONTEXT_NAME, Context};
use serde_json::{Value, json};

fn git(repo: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?}");
}

fn solo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    git(p, &["init", "-q"]);
    git(p, &["config", "user.email", "owner@example.com"]);
    git(p, &["config", "user.name", "Owner"]);
    git(
        p,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/sunveloper/demo.git",
        ],
    );
    std::fs::write(p.join("a.py"), "x = 1\n").unwrap();
    git(p, &["add", "."]);
    git(p, &["commit", "-q", "-m", "init"]);
    dir
}

fn team() -> tempfile::TempDir {
    let dir = solo();
    git(
        dir.path(),
        &[
            "remote",
            "set-url",
            "origin",
            "https://dev.azure.com/acme/repo",
        ],
    );
    dir
}

fn bash(command: &str) -> Value {
    json!({"tool_name": "Bash", "tool_input": {"command": command}})
}

fn ctx(prompt: &str, repo: &Path) -> Context {
    Context {
        owner_prompt: prompt.into(),
        repo: repo.to_string_lossy().into_owned(),
        allow_suite: false,
        ..Context::default()
    }
}

fn reason(result: &Option<Value>) -> String {
    let out = &result.as_ref().expect("denied")["hookSpecificOutput"];
    assert_eq!(out["permissionDecision"], "deny");
    assert_eq!(out["hookEventName"], "PreToolUse");
    out["permissionDecisionReason"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn unrequested_push_is_denied_in_a_team_repo() {
    let repo = team();
    let r = reason(&rule_hook::decide(
        &bash("git push origin main"),
        &ctx("แก้ bug", repo.path()),
    ));
    assert!(r.contains("R5"), "{r}");
    assert!(r.starts_with("Blocked by the owner's rules. R5 (Safety): never run destructive"));
    assert!(r.contains("(matched: git push)"), "{r}");
    assert!(
        r.ends_with(". Do not retry or work around this; continue without it, or ask the owner.")
    );
}

#[test]
fn ordered_kinds_maps_push_deploy_reset() {
    assert_eq!(
        rule_hook::ordered_kinds("push main"),
        ["shell:push_main_non_solo"]
    );
    assert_eq!(
        rule_hook::ordered_kinds("ช่วยพุชหน่อย"),
        ["shell:push_main_non_solo"]
    );
    assert_eq!(rule_hook::ordered_kinds("Deploy it"), ["shell:deploy"]);
    assert_eq!(
        rule_hook::ordered_kinds(
            "\u{0e14}\u{0e35}\u{0e1e}\u{0e25}\u{0e2d}\u{0e22}\u{0e40}\u{0e25}\u{0e22}"
        ),
        ["shell:deploy"]
    );
    assert_eq!(
        rule_hook::ordered_kinds("rebase then reset"),
        ["shell:main_rewrite"]
    );
    assert_eq!(
        rule_hook::ordered_kinds("push and deploy"),
        ["shell:push_main_non_solo", "shell:deploy"]
    );
}

#[test]
fn ordered_kinds_ignores_substrings() {
    assert!(rule_hook::ordered_kinds("use pushover and prebase").is_empty());
    assert!(rule_hook::ordered_kinds("fix the bug").is_empty());
}

#[test]
fn ordered_kinds_never_lists_force_push() {
    let all = rule_hook::ordered_kinds("force push, push --force, reset, deploy, rebase");
    assert!(!all.contains(&"shell:force_push"));
}

#[test]
fn push_the_owner_asked_for_passes() {
    let repo = team();
    assert!(rule_hook::decide(&bash("git push"), &ctx("แก้แล้ว push เลย", repo.path())).is_none());
}

#[test]
fn push_in_the_owners_solo_repo_passes() {
    let repo = solo();
    assert!(rule_hook::decide(&bash("git push"), &ctx("แก้ bug", repo.path())).is_none());
}

#[test]
fn reset_hard_is_denied_even_in_a_solo_repo() {
    let repo = solo();
    let r = reason(&rule_hook::decide(
        &bash("git reset --hard HEAD~1"),
        &ctx("แก้ bug", repo.path()),
    ));
    assert!(r.contains("(matched: git reset --hard)"), "{r}");
}

#[test]
fn full_suite_is_denied_but_one_file_passes() {
    let repo = solo();
    let c = ctx("แก้ bug", repo.path());
    let r = reason(&rule_hook::decide(
        &bash("cd x && python -m pytest tests/ -q"),
        &c,
    ));
    assert!(
        r.contains("R6") && r.contains("(matched: python -m pytest tests/ -q)"),
        "{r}"
    );
    assert!(rule_hook::decide(&bash("python -m pytest tests/test_x.py -q"), &c).is_none());
    assert!(rule_hook::decide(&bash("pytest tests/"), &ctx("รันเทสทั้งหมด", repo.path())).is_none());
}

#[test]
fn suite_and_build_runners_are_caught_per_segment() {
    let repo = solo();
    let c = ctx("แก้ bug", repo.path());
    for cmd in [
        "npm test",
        "pnpm run build",
        "dotnet build x.sln",
        "mvn -q",
        "./gradlew check",
        "git status; yarn test",
    ] {
        assert!(rule_hook::decide(&bash(cmd), &c).is_some(), "{cmd}");
    }
    for cmd in [
        "npm install",
        "cargo test -p x",
        "pytest a::b",
        "echo pytest-cov",
    ] {
        assert!(rule_hook::decide(&bash(cmd), &c).is_none(), "{cmd}");
    }
}

#[test]
fn owner_words_grant_only_as_whole_english_words() {
    let team_repo = team();
    let solo_repo = solo();
    let denied = |cmd: &str, prompt: &str, repo: &Path| {
        rule_hook::decide(&bash(cmd), &ctx(prompt, repo)).is_some()
    };
    // A word that only contains the grant word grants nothing.
    assert!(denied(
        "npm test",
        "check the latest docs",
        solo_repo.path()
    ));
    assert!(denied(
        "cargo build",
        "fix the rebuilder module",
        solo_repo.path()
    ));
    assert!(denied(
        "git push",
        "add a pushover client",
        team_repo.path()
    ));
    assert!(denied(
        "git commit -m x",
        "keep the commitment text",
        team_repo.path()
    ));
    // Inflections, Thai text glued to the word, and Thai words still grant.
    assert!(!denied("npm test", "รันtestทั้งหมด", solo_repo.path()));
    assert!(!denied("npm test", "run the tests", solo_repo.path()));
    assert!(!denied("cargo build", "rebuild it", solo_repo.path()));
    assert!(!denied("git push", "pushed yet? push it", team_repo.path()));
    assert!(!denied("git commit -m x", "แก้แล้ว commit", team_repo.path()));
    assert!(!denied("npm test", "รันเทส", solo_repo.path()));
}

#[test]
fn wrappers_env_prefixes_and_more_runners_are_caught() {
    let repo = solo();
    let c = ctx("แก้ bug", repo.path());
    for cmd in [
        "FOO=1 npm test",
        "env CI=1 npm run build",
        "sudo -E npm test",
        "time cargo build --release",
        "timeout 600 npm test",
        "nice -n 10 make",
        "npm t",
        "cargo test",
        "cargo +nightly build",
        "cargo clippy --all-targets",
        "cargo check",
        "npx jest",
        "npx vitest run",
        "npx tsc -p x/tsconfig.json",
        "go test ./...",
        "go build",
        "make",
        "make -j4 test",
    ] {
        assert!(rule_hook::decide(&bash(cmd), &c).is_some(), "{cmd}");
    }
    for cmd in [
        "cargo test -p x",
        "cargo test --test rule_hook",
        "cargo fmt",
        "npx jest src/a.test.ts",
        "npx prettier --check .",
        "go test ./pkg/x",
        "make lint",
        "echo make test",
        "FOO=1 npm install",
    ] {
        assert!(rule_hook::decide(&bash(cmd), &c).is_none(), "{cmd}");
    }
}

#[test]
fn git_global_options_do_not_hide_push_commit_or_reset() {
    let repo = team();
    let c = ctx("แก้ bug", repo.path());
    for cmd in [
        "git -C . push",
        "git --no-pager push origin main",
        "git -c core.askPass=x push",
        "GIT_TRACE=1 git push",
    ] {
        let r = reason(&rule_hook::decide(&bash(cmd), &c));
        assert!(r.contains("(matched: git push)"), "{cmd}: {r}");
    }
    let r = reason(&rule_hook::decide(
        &bash("git -C repo reset --hard HEAD"),
        &c,
    ));
    assert!(r.contains("git reset --hard"), "{r}");
    let r = reason(&rule_hook::decide(&bash("git --no-pager commit -m x"), &c));
    assert!(r.contains("(matched: git commit)"), "{r}");
    assert!(rule_hook::decide(&bash("git -C . status"), &c).is_none());
}

#[test]
fn commit_in_a_team_repo_is_denied_unless_asked() {
    let repo = team();
    let r = reason(&rule_hook::decide(
        &bash("git commit -m \"fix\""),
        &ctx("แก้ bug", repo.path()),
    ));
    assert!(
        r.contains("R4 (Commits)") && r.contains("(matched: git commit)"),
        "{r}"
    );
    assert!(
        rule_hook::decide(
            &bash("git commit -m \"fix\""),
            &ctx("แก้แล้ว commit", repo.path())
        )
        .is_none()
    );
}

#[test]
fn commit_in_a_solo_repo_passes() {
    let repo = solo();
    assert!(
        rule_hook::decide(&bash("git commit -m \"fix\""), &ctx("แก้ bug", repo.path())).is_none()
    );
}

#[test]
fn two_authors_make_a_repo_not_solo() {
    let repo = solo();
    let p = repo.path();
    git(
        p,
        &[
            "-c",
            "user.email=other@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "b",
        ],
    );
    let why = rule_hook::not_solo_reasons(p, &[]);
    assert_eq!(why, vec!["ผู้เขียน 2 คน".to_string()]);
    assert!(rule_hook::decide(&bash("git push"), &ctx("แก้ bug", p)).is_some());
}

fn commit_as(p: &Path, email: &str) {
    git(
        p,
        &[
            "-c",
            &format!("user.email={email}"),
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "x",
        ],
    );
}

fn emails(list: &[&str]) -> Vec<String> {
    list.iter().map(|e| e.to_string()).collect()
}

#[test]
fn owner_emails_count_as_one_author() {
    let repo = solo();
    let p = repo.path();
    commit_as(p, "work@example.com");
    // both marked = one author
    let both = emails(&["owner@example.com", "work@example.com"]);
    assert!(rule_hook::not_solo_reasons(p, &both).is_empty());
    assert!(rule_hook::push_not_solo_reasons(p, &both).is_empty());
    // one marked + one unmarked = two authors
    let one = emails(&["owner@example.com"]);
    assert_eq!(
        rule_hook::not_solo_reasons(p, &one),
        vec!["ผู้เขียน 2 คน".to_string()]
    );
    // empty set = old behaviour
    assert_eq!(rule_hook::not_solo_reasons(p, &[]).len(), 1);
    // command_hits reads the set
    assert!(
        rule_hook::command_hits(&["git push"], "fix", &p.to_string_lossy(), false, &both)
            .is_empty()
    );
    assert!(
        !rule_hook::command_hits(&["git push"], "fix", &p.to_string_lossy(), false, &[]).is_empty()
    );
}

#[test]
fn more_than_25_authors_ignore_the_owner_set() {
    let repo = solo();
    let p = repo.path();
    let mut all = emails(&["owner@example.com"]);
    for i in 0..25 {
        let e = format!("a{i}@example.com");
        commit_as(p, &e);
        all.push(e);
    }
    let why = rule_hook::not_solo_reasons(p, &all);
    assert_eq!(why, vec!["ผู้เขียน 26 คน (เกิน 25)".to_string()]);
}

#[test]
fn harmless_and_non_bash_calls_pass() {
    let repo = team();
    let c = ctx("แก้ bug", repo.path());
    assert!(rule_hook::decide(&bash("git status"), &c).is_none());
    assert!(rule_hook::decide(&bash("   "), &c).is_none());
    let read = json!({"tool_name": "Read", "tool_input": {"file_path": "x"}});
    assert!(rule_hook::decide(&read, &c).is_none());
}

#[test]
fn rule_matches_are_sorted_and_joined() {
    let repo = team();
    let r = reason(&rule_hook::decide(
        &bash("git commit -m x && git push && npm test"),
        &ctx("แก้ bug", repo.path()),
    ));
    let (r4, r5, r6) = (
        r.find("R4 (").unwrap(),
        r.find("R5 (").unwrap(),
        r.find("R6 (").unwrap(),
    );
    assert!(r4 < r5 && r5 < r6, "{r}");
    assert!(r.contains("; R5 (Safety)"), "{r}");
}

#[test]
fn context_file_round_trip_and_respond_denies() {
    let repo = team();
    let session = tempfile::tempdir().unwrap();
    let path = rule_hook::write_context(
        session.path(),
        "แก้ bug",
        Some(&repo.path().to_string_lossy()),
    )
    .expect("written");
    assert_eq!(path, session.path().join(CONTEXT_NAME));
    let out = rule_hook::respond(&bash("git push").to_string(), &path);
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    assert_eq!(
        rule_hook::denial("git push", &path).as_deref(),
        v["hookSpecificOutput"]["permissionDecisionReason"].as_str()
    );
}

#[test]
fn respond_and_denial_fail_open() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.json");
    assert_eq!(rule_hook::respond("not json", &missing), "");
    assert_eq!(
        rule_hook::respond(&bash("git push").to_string(), &missing),
        ""
    );
    assert!(rule_hook::denial("git push", &missing).is_none());
    let bad = dir.path().join(CONTEXT_NAME);
    std::fs::write(&bad, "{not json").unwrap();
    assert!(rule_hook::denial("git push", &bad).is_none());
}

/// Owner 2026-11-19: a goal loop turn carries the owner's standing approval for the full suite
/// and builds, whatever its prompt says; R4/R5 still apply.
#[test]
fn allow_suite_lifts_r6_only() {
    let repo = solo();
    let mut c = ctx("keep going", repo.path());
    assert!(rule_hook::deny_reason("npm test", &c).is_some());
    c.allow_suite = true;
    assert!(rule_hook::deny_reason("npm test", &c).is_none());
    assert!(rule_hook::deny_reason("npm run build", &c).is_none());
    let team = tempfile::tempdir().unwrap();
    c.repo = team.path().to_string_lossy().into_owned();
    assert!(rule_hook::deny_reason("git push", &c).is_some(), "R5 stays");
    let dir = tempfile::tempdir().unwrap();
    let path = rule_hook::write_context_with(
        dir.path(),
        "keep going",
        Some(&repo.path().to_string_lossy()),
        true,
    )
    .unwrap();
    assert!(rule_hook::denial("npm test", &path).is_none());
    // An older context file (no `allow_suite` key) keeps R6 on.
    std::fs::write(&path, r#"{"owner_prompt": "keep going", "repo": ""}"#).unwrap();
    assert!(rule_hook::denial("npm test", &path).is_some());
}

/// Unattended-run D3: `--noEmit` makes `npx tsc` a typecheck, not a build.
#[test]
fn tsc_no_emit_is_narrow() {
    for cmd in [
        "npx tsc --noEmit --incremental false -p apps/api/tsconfig.json",
        "npx tsc --noemit",
        "npx tsc --noEmit=true -p x",
    ] {
        assert!(r6(cmd).is_none(), "{cmd}");
    }
    for cmd in [
        "npx tsc -p x/tsconfig.json",
        "npx tsc",
        "npx tsc --noEmit=false",
    ] {
        assert!(r6(cmd).is_some(), "{cmd}");
    }
}

/// Unattended-run D2: owner text naming tsc/typecheck/lint asks for the suite.
#[test]
fn typecheck_words_ask_for_the_suite() {
    for p in [
        "approve tsc",
        "run typecheck",
        "type-check it",
        "lint pls",
        "linted?",
    ] {
        assert!(rule_hook::suite_allowed(p, false), "{p}");
    }
    for p in ["typescript docs", "tscx", "linter docs"] {
        assert!(!rule_hook::suite_allowed(p, false), "{p}");
    }
}

fn r6(command: &str) -> Option<String> {
    let c = Context {
        owner_prompt: "แก้ bug".into(),
        repo: String::new(),
        allow_suite: false,
        ..Context::default()
    };
    rule_hook::deny_reason(command, &c)
}

/// Triage items 1 and 2 (W1-A1): `-p`/`--package` narrows `cargo check`/`clippy`; the
/// workspace flags, a bare run, args after `--` and `cargo build` do not.
#[test]
fn cargo_check_and_clippy_are_narrowed_by_a_package() {
    for cmd in [
        "cargo check -p x",
        "cargo clippy -p x --all-targets",
        "cargo check --package x --tests",
        "cargo clippy -p a -p b -- -D warnings",
        "cargo +nightly check -p x",
        "cargo c -p x",
        "cargo check -px",
        "cargo check --package=x",
    ] {
        assert!(r6(cmd).is_none(), "{cmd}");
    }
    for cmd in [
        "cargo check",
        "cargo clippy --all-targets",
        "cargo check --workspace -p x",
        "cargo clippy --all -p x",
        "cargo clippy -- -p x",
        "cargo build -p x",
        "cargo b -p x",
        "cargo check x",
        "cargo test",
    ] {
        assert!(r6(cmd).is_some(), "{cmd}");
    }
    for cmd in ["cargo test -p x", "cargo test x", "cargo test --lib"] {
        assert!(r6(cmd).is_none(), "{cmd}");
    }
}

/// W1-A2: a separator inside quotes does not split the command.
#[test]
fn segments_split_only_outside_quotes() {
    assert!(r6("grep -n 'clippy\\|cargo check' docs/x.md").is_none());
    assert!(r6("grep \"a; cargo check\" f").is_none());
    assert!(r6("echo hi && cargo check").is_some());
    assert!(r6("ls; cargo clippy").is_some());
    assert_eq!(
        rule_hook::segments("rg 'a|b' f | head -3"),
        ["rg 'a|b' f", "head -3"]
    );
    assert_eq!(
        rule_hook::segments("echo \"a\\\"; b\" ; ls"),
        ["echo \"a\\\"; b\"", "ls"]
    );
    assert_eq!(rule_hook::segments("echo a\\;b"), ["echo a\\;b"]);
}

/// W1-A3: a refused chain says the whole command did not run and how many segments it had.
#[test]
fn a_refused_chain_says_nothing_of_it_ran() {
    let r = r6("cargo fmt --check && cargo check && git diff --stat").unwrap();
    assert!(r.contains("(matched: cargo check)"), "{r}");
    assert!(r.contains("whole command (3 segments) was not run"), "{r}");
    assert!(r.contains("without the matched one"), "{r}");
    let one = r6("cargo check").unwrap();
    assert!(!one.contains("whole command"), "{one}");
}

/// Review W1/R1 D1-D3: where the quote scan cannot be trusted, the split falls back to the
/// naive one, so no runner hides behind a quote that bash reads differently.
#[test]
fn segments_fail_closed_when_the_quote_scan_cannot_be_trusted() {
    for cmd in [
        "echo $'a\\'b'; cargo build",
        "echo x # it's\ncargo build # that's",
        "cat <<EOF\nit's\nEOF\ncargo build\necho 'x'",
        "echo 'unclosed; cargo build",
        "echo \"$(true; cargo build)\"",
        "echo \"`true; cargo build`\"",
        "echo \"a\nb\"; cargo build",
    ] {
        assert!(r6(cmd).is_some(), "{cmd:?}");
    }
    // a commit-message heredoc names no runner and stays allowed
    let commit = "git commit -m \"$(cat <<'EOF'\nmsg\nEOF\n)\"";
    assert!(r6(commit).is_none());
    assert_eq!(
        rule_hook::segments("echo $'a\\'b;c' ; ls"),
        ["echo $'a\\'b;c'", "ls"]
    );
}

// ---- sync-docs guard (docs/sync-docs.md) ----

use common::rule_hook::sync_docs;

/// A solo repo (R4/R5 stay quiet) and a session dir whose context turns the guard on (min 3
/// turns), after the thread's first turn.
struct SyncRig {
    repo: tempfile::TempDir,
    session: tempfile::TempDir,
    ctx: std::path::PathBuf,
}

impl SyncRig {
    fn new() -> Self {
        let repo = solo();
        let session = tempfile::tempdir().unwrap();
        let repo_arg = repo.path().to_string_lossy().into_owned();
        let ctx = rule_hook::write_context_full(
            session.path(),
            "fix",
            Some(&repo_arg),
            false,
            Some(3),
            &[],
        )
        .unwrap();
        let rig = Self { repo, session, ctx };
        rig.turn();
        rig
    }
    fn state_path(&self) -> std::path::PathBuf {
        self.session.path().join(sync_docs::STATE_NAME)
    }
    fn turn(&self) {
        sync_docs::begin_turn(
            &self.state_path(),
            Some(&self.repo.path().to_string_lossy()),
        );
    }
    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.repo.path().join(name), text).unwrap();
    }
    fn deny(&self, command: &str) -> Option<String> {
        rule_hook::denial(command, &self.ctx)
    }
}

#[test]
fn sync_docs_first_commit_with_a_code_change_fires_once_then_the_retry_runs() {
    let r = SyncRig::new();
    let first = sync_docs::load(&r.state_path()).unwrap();
    assert_eq!(first.turn, 1);
    assert!(!first.synced && first.sync_head.len() == 40, "{first:?}");
    r.write("b.rs", "fn main() {}\n");
    let reason = r.deny("git add . && git commit -m x").expect("armed");
    assert!(
        reason.starts_with("Before this commit, sync the docs:\n"),
        "{reason}"
    );
    assert!(reason.contains(sync_docs::PROMPT), "{reason}");
    assert!(
        reason.ends_with("\nThen re-run the same command."),
        "{reason}"
    );
    let after = sync_docs::load(&r.state_path()).unwrap();
    assert!(after.synced && after.sync_turn == 1, "{after:?}");
    assert!(after.sync_dirty.contains_key("b.rs"), "{after:?}");
    assert_eq!(r.deny("git add . && git commit -m x"), None, "retry runs");
}

#[test]
fn sync_docs_first_commit_with_only_docs_changes_does_not_fire() {
    let r = SyncRig::new();
    r.write("README.md", "# notes\n");
    r.write("a.md", "x\n");
    assert_eq!(r.deny("git commit -am docs"), None);
    assert!(!sync_docs::load(&r.state_path()).unwrap().synced);
}

#[test]
fn sync_docs_merge_and_push_fire_but_abort_and_log_do_not() {
    for (cmd, verb) in [
        ("git merge feature", "merge"),
        ("git push origin main", "push"),
        ("git -C . commit -qm x", "commit"),
    ] {
        let r = SyncRig::new();
        r.write("a.py", "x = 2\n");
        for quiet in [
            "git merge --abort",
            "git log --oneline",
            "git commit --dry-run",
            "git merge-base a b",
            "echo merge",
        ] {
            assert_eq!(r.deny(quiet), None, "{quiet}");
        }
        let reason = r.deny(cmd).expect(cmd);
        assert!(
            reason.starts_with(&format!("Before this {verb},")),
            "{reason}"
        );
    }
}

#[test]
fn sync_docs_rearms_only_after_a_code_change_and_min_turns() {
    let r = SyncRig::new();
    r.write("b.rs", "fn a() {}\n");
    assert!(r.deny("git commit -m x").is_some());
    // The retried commit lands b.rs: covered by the sync, never re-arms by itself.
    git(r.repo.path(), &["add", "."]);
    git(r.repo.path(), &["commit", "-qm", "b"]);
    for _ in 0..3 {
        r.turn();
    }
    r.write("notes.md", "docs only\n");
    assert_eq!(
        r.deny("git commit -am docs"),
        None,
        "only .md since the sync"
    );
    // A new code change under 3 turns since the sync does not re-arm ...
    let r = SyncRig::new();
    r.write("b.rs", "fn a() {}\n");
    assert!(r.deny("git commit -m x").is_some());
    r.turn();
    r.turn();
    r.write("b.rs", "fn b() {}\n");
    assert_eq!(r.deny("git commit -m y"), None, "2 turns < 3");
    // ... the third turn does.
    r.turn();
    let reason = r.deny("git commit -m y").expect("re-armed");
    assert!(reason.contains(sync_docs::PROMPT));
    assert_eq!(r.deny("git commit -m y"), None, "retry runs");
}

#[test]
fn sync_docs_corrupt_state_or_no_repo_fails_open() {
    let r = SyncRig::new();
    r.write("b.rs", "fn a() {}\n");
    std::fs::write(r.state_path(), "{not json").unwrap();
    assert_eq!(r.deny("git commit -m x"), None);
    // A sync_head git does not know (rewritten history) = not armed.
    let r = SyncRig::new();
    r.write("b.rs", "fn a() {}\n");
    let mut s = sync_docs::load(&r.state_path()).unwrap();
    s.sync_head = "0123456789012345678901234567890123456789".into();
    sync_docs::save(&r.state_path(), &s).unwrap();
    assert_eq!(r.deny("git commit -m x"), None);
    // An unborn repo: every file counts; a commit with a code file fires.
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    std::fs::write(repo.path().join("m.go"), "package m\n").unwrap();
    let session = tempfile::tempdir().unwrap();
    let repo_arg = repo.path().to_string_lossy().into_owned();
    let ctx = rule_hook::write_context_full(
        session.path(),
        "commit",
        Some(&repo_arg),
        false,
        Some(3),
        &[],
    )
    .unwrap();
    sync_docs::begin_turn(&session.path().join(sync_docs::STATE_NAME), Some(&repo_arg));
    assert!(rule_hook::denial("git commit -m init", &ctx).is_some());
    // Guard off in the context (older file or setting off): never fires.
    let off =
        rule_hook::write_context_with(session.path(), "commit", Some(&repo_arg), false).unwrap();
    std::fs::remove_file(session.path().join(sync_docs::STATE_NAME)).unwrap();
    assert_eq!(rule_hook::denial("git commit -m init", &off), None);
}

/// `full_shell` is process-wide: the check runs in a child copy of this test binary so the
/// R4/R5 tests running in parallel never see it on.
#[test]
fn sync_docs_is_not_lifted_by_full_shell() {
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "rule_hook::sync_docs_full_shell_child",
            "--ignored",
            "--nocapture",
        ])
        .env("SYNC_DOCS_FULL_SHELL_CHILD", "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("1 passed"), "{text}");
}

#[test]
#[ignore = "child of sync_docs_is_not_lifted_by_full_shell"]
fn sync_docs_full_shell_child() {
    assert_eq!(
        std::env::var("SYNC_DOCS_FULL_SHELL_CHILD").as_deref(),
        Ok("1")
    );
    rule_hook::set_full_shell_role(true);
    let r = SyncRig::new();
    r.write("b.rs", "fn a() {}\n");
    let reason = r.deny("git commit -m x");
    rule_hook::set_full_shell_role(false);
    assert!(reason.is_some_and(|r| r.contains(sync_docs::PROMPT)));
}
