//! Shell guard + restore (ROADMAP M3 layers 3-5, TODO.md O.M3) on real temp git repos.
//! `$f` targets hide the path from the layer 3 classifier, so layers 4-5 judge the change.
//! docs/orchestrator.md#shell-guard-and-restore.

use std::path::{Path, PathBuf};

use common::policy::{Class, Role};
use harness::cli::EXIT_POLICY_VIOLATION;
use harness::policy_guard::{NOT_RUN, Refusal, VIOLATION, refusal_output};
use harness::run::LlmRunner;
use harness::session::Output;
use harness::shell_guard::{self, TurnGuard};
use harness::tools::terminal::RunTerminalCommand;
use harness::tools::{Tool, ToolCtx};
use serde_json::{Value, json};

use crate::agent_loop::{connect_to, serve, text_reply};
use crate::policy_guard::{calls_reply, payload, policy_events, run_as, tool_output, violations};

const LIB: &str = "pub fn one() -> u8 {\n    1\n}\n";
const DOC: &str = "# A\n";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

struct Repo {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    session: PathBuf,
}

impl Repo {
    fn ctx(&self) -> ToolCtx {
        ToolCtx {
            cwd: self.root.clone(),
            session_dir: self.session.clone(),
            read_allow: Vec::new(),
            read_allow_all: true,
        }
    }
    fn read(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.root.join(rel)).ok()
    }
    fn write(&self, rel: &str, text: &str) {
        std::fs::write(self.root.join(rel), text).unwrap();
    }
}

/// A repo on branch `feat` with `src/lib.rs` and `docs/a.md` committed.
fn repo() -> Repo {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    let session = tmp.path().join("sessions").join("42");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    git(&root, &["init", "-q", "-b", "feat"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    let r = Repo {
        _tmp: tmp,
        root,
        session,
    };
    r.write("src/lib.rs", LIB);
    r.write("docs/a.md", DOC);
    git(&r.root, &["add", "-A"]);
    git(&r.root, &["commit", "-qm", "init"]);
    r
}

/// One `run_terminal_command` through the guard as `role` would: before, the call, after.
async fn run(
    turn: &mut TurnGuard,
    role: Role,
    repo: &Repo,
    command: &str,
) -> Result<Option<Refusal>, Refusal> {
    let ctx = repo.ctx();
    let input = json!({"command": command, "timeout_seconds": 30});
    let call = shell_guard::before_call(turn, role, "run_terminal_command", &input, &ctx)?;
    // The guards print in a panic message (and the derived Debug is covered).
    assert!(format!("{turn:?} {call:?}").contains("Guard"));
    let out = RunTerminalCommand.call(input.clone(), &ctx).await;
    assert!(out.is_ok(), "{out:?}");
    Ok(call.and_then(|c| shell_guard::after_call(turn, c, "run_terminal_command", &input, &ctx)))
}

async fn orchestrator_run(repo: &Repo, command: &str) -> Option<Refusal> {
    let mut turn = shell_guard::turn_start(Some(Role::Orchestrator), &repo.ctx());
    run(&mut turn, Role::Orchestrator, repo, command)
        .await
        .expect("not a layer 3 refusal")
}

fn assert_restored(refusal: &Refusal, layer: u8, paths: &[&str]) {
    assert_eq!(refusal.layer, layer, "{refusal:?}");
    assert!(refusal.restored && !refusal.quarantined, "{refusal:?}");
    assert_eq!(refusal.paths, paths, "{refusal:?}");
    assert_eq!(shell_guard::guard_id(refusal), common::policy::GUARD_SHELL);
}

#[tokio::test]
async fn a_shell_write_the_classifier_sees_is_refused_before_it_runs() {
    let r = repo();
    let mut turn = shell_guard::turn_start(Some(Role::Orchestrator), &r.ctx());
    let refusal = run(&mut turn, Role::Orchestrator, &r, "echo x > src/lib.rs")
        .await
        .expect_err("layer 3");
    assert_eq!(refusal.layer, 3);
    assert!(!refusal.restored);
    assert_eq!(refusal.paths, ["src/lib.rs"]);
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
    assert_eq!(shell_guard::state_line(&refusal), "nothing was run");
    assert_eq!(shell_guard::detected_by(3), "shell command guard");
    let out = refusal_output(&refusal, 1);
    assert!(
        out.starts_with(VIOLATION) && out.ends_with(" [guard: shell]"),
        "{out}"
    );
}

#[tokio::test]
async fn a_tracked_file_the_command_modified_is_restored() {
    let r = repo();
    let refusal = orchestrator_run(&r, "f=src/lib.rs; printf x > $f")
        .await
        .unwrap();
    assert_restored(&refusal, 4, &["src/lib.rs"]);
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
    assert_eq!(git(&r.root, &["status", "--porcelain"]), "");
    assert_eq!(
        shell_guard::state_line(&refusal),
        "1 changed files were restored to pre-call content: src/lib.rs"
    );
    assert_eq!(shell_guard::detected_by(4), "post-command tree diff");
}

#[tokio::test]
async fn an_untracked_new_file_is_deleted_and_a_deleted_one_comes_back() {
    let r = repo();
    let refusal = orchestrator_run(&r, "f=src/new.rs; printf x > $f")
        .await
        .unwrap();
    assert_restored(&refusal, 4, &["src/new.rs"]);
    assert!(r.read("src/new.rs").is_none());
    let refusal = orchestrator_run(&r, "f=src/lib.rs; rm $f").await.unwrap();
    assert_restored(&refusal, 4, &["src/lib.rs"]);
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
}

/// Feedback 1210b D1: in place a denied untracked new file is struck but kept; a tracked one is
/// restored; worktree mode deletes the new file.
#[tokio::test]
async fn in_place_a_denied_new_file_is_kept_but_struck() {
    let r = repo();
    {
        let _ip = crate::in_place_seam();
        let mut turn = shell_guard::turn_start(Some(Role::Reviewer), &r.ctx());
        let refusal = run(
            &mut turn,
            Role::Reviewer,
            &r,
            "f=src/new.rs; printf x > $f; g=src/lib.rs; printf y > $g",
        )
        .await
        .unwrap()
        .expect("struck");
        assert_eq!(refusal.layer, 4, "{refusal:?}");
        assert!(refusal.restored && !refusal.quarantined, "{refusal:?}");
        assert!(
            refusal
                .reason
                .contains("kept: src/new.rs (new file in a shared tree; not deleted)"),
            "{refusal:?}"
        );
        assert_eq!(r.read("src/new.rs").as_deref(), Some("x"));
        assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
    }
    let mut turn = shell_guard::turn_start(Some(Role::Reviewer), &r.ctx());
    run(
        &mut turn,
        Role::Reviewer,
        &r,
        "f=src/other.rs; printf x > $f",
    )
    .await
    .unwrap()
    .expect("struck");
    assert!(r.read("src/other.rs").is_none());
}

#[tokio::test]
async fn a_pre_dirty_file_keeps_its_pre_state_and_allowed_paths_stay_changed() {
    let r = repo();
    r.write("src/lib.rs", "dirty\n");
    r.write("src/other.rs", "untouched\n");
    let refusal = orchestrator_run(&r, "f=src/lib.rs; printf x > $f; printf y > docs/a.md")
        .await
        .unwrap();
    assert_restored(&refusal, 4, &["src/lib.rs"]);
    assert_eq!(r.read("src/lib.rs").unwrap(), "dirty\n");
    assert_eq!(r.read("src/other.rs").unwrap(), "untouched\n");
    assert_eq!(r.read("docs/a.md").unwrap(), "y");
}

#[tokio::test]
async fn generated_files_and_allowed_writes_are_not_violations() {
    let r = repo();
    r.write(".gitignore", "target/\n");
    let none = orchestrator_run(
        &r,
        "d=target; mkdir -p $d; printf x > $d/out.rs; printf z > docs/b.md",
    )
    .await;
    assert_eq!(none, None);
    assert_eq!(r.read("docs/b.md").unwrap(), "z");
}

#[tokio::test]
async fn a_git_add_of_a_denied_path_is_undone() {
    let r = repo();
    r.write("src/lib.rs", "dirty\n");
    let refusal = orchestrator_run(&r, "f=src/lib.rs; git add $f")
        .await
        .unwrap();
    assert_restored(&refusal, 4, &["src/lib.rs"]);
    assert_eq!(git(&r.root, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(r.read("src/lib.rs").unwrap(), "dirty\n");
}

#[tokio::test]
async fn a_commit_of_a_denied_path_is_moved_back_by_the_head_guard() {
    let r = repo();
    let pre = git(&r.root, &["rev-parse", "HEAD"]);
    r.write("src/lib.rs", "dirty\n");
    r.write("docs/a.md", "kept\n");
    let refusal = orchestrator_run(
        &r,
        "g=git; $g -c user.name=t -c user.email=t@example.invalid commit -qam x",
    )
    .await
    .unwrap();
    assert_restored(&refusal, 5, &["src/lib.rs"]);
    assert_eq!(shell_guard::detected_by(5), "HEAD guard");
    assert_eq!(git(&r.root, &["rev-parse", "HEAD"]), pre);
    assert_eq!(r.read("src/lib.rs").unwrap(), "dirty\n");
    assert_eq!(r.read("docs/a.md").unwrap(), "kept\n");
    // The denied path is back to unstaged; the allowed one keeps what the commit had.
    let staged = git(&r.root, &["diff", "--cached", "--name-only"]);
    assert_eq!(staged, "docs/a.md");
}

#[tokio::test]
async fn a_staged_rename_of_a_denied_path_is_undone() {
    let r = repo();
    let refusal = orchestrator_run(&r, "g=git; $g mv src/lib.rs docs/lib.md")
        .await
        .unwrap();
    assert_restored(&refusal, 4, &["src/lib.rs"]);
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
    // The allowed side of the rename stays, staged.
    assert_eq!(r.read("docs/lib.md").unwrap(), LIB);
    assert_eq!(
        git(&r.root, &["diff", "--cached", "--name-only"]),
        "docs/lib.md"
    );
}

#[tokio::test]
async fn the_head_guard_never_moves_main_and_quarantines_instead() {
    let r = repo();
    git(&r.root, &["branch", "-m", "main"]);
    let pre = git(&r.root, &["rev-parse", "HEAD"]);
    r.write("src/lib.rs", "dirty\n");
    let refusal = orchestrator_run(
        &r,
        "g=git; $g -c user.name=t -c user.email=t@example.invalid commit -qam x",
    )
    .await
    .unwrap();
    assert_eq!(refusal.layer, 5);
    assert!(refusal.quarantined && !refusal.restored, "{refusal:?}");
    assert_ne!(git(&r.root, &["rev-parse", "HEAD"]), pre);
}

/// A repo on `main` with branch `feat` one commit ahead (a child's reviewed `src/lib.rs`).
fn main_with_feat() -> Repo {
    let r = repo();
    git(&r.root, &["branch", "-m", "main"]);
    git(&r.root, &["checkout", "-qb", "feat"]);
    r.write("src/lib.rs", "pub fn two() -> u8 {\n    2\n}\n");
    git(&r.root, &["commit", "-qam", "child"]);
    git(&r.root, &["checkout", "-q", "main"]);
    r
}

const MERGE_FEAT: &str =
    "git -c user.name=t -c user.email=t@example.invalid merge -q --no-ff -m m feat";

#[tokio::test]
async fn full_shell_orchestrator_merge_on_main_is_not_restored() {
    let r = main_with_feat();
    let pre = git(&r.root, &["rev-parse", "main"]);
    shell_guard::full_shell_for_test(Some(true));
    let out = orchestrator_run(&r, MERGE_FEAT).await;
    shell_guard::full_shell_for_test(None);
    assert!(out.is_none(), "{out:?}");
    assert_ne!(git(&r.root, &["rev-parse", "main"]), pre);
    assert_eq!(git(&r.root, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    assert!(r.read("src/lib.rs").unwrap().contains("two"));
}

#[tokio::test]
async fn without_full_shell_a_main_merge_is_refused_before_it_runs() {
    let r = main_with_feat();
    let pre = git(&r.root, &["rev-parse", "main"]);
    shell_guard::full_shell_for_test(Some(false));
    let mut turn = shell_guard::turn_start(Some(Role::Orchestrator), &r.ctx());
    let refusal = run(&mut turn, Role::Orchestrator, &r, MERGE_FEAT).await;
    shell_guard::full_shell_for_test(None);
    assert_eq!(refusal.expect_err("layer 3").layer, 3);
    assert_eq!(git(&r.root, &["rev-parse", "main"]), pre);
}

/// Design orchestrator-git-open D1: with `full_shell` on the orchestrator's shell is not judged
/// by class: a code write (parsed or hidden behind a variable) runs and is kept, no strike, and
/// the turn-end check counts nothing.
#[tokio::test]
async fn full_shell_orchestrator_shell_writes_are_kept_with_no_strike() {
    let r = repo();
    shell_guard::full_shell_for_test(Some(true));
    let mut turn = shell_guard::turn_start(Some(Role::Orchestrator), &r.ctx());
    let mut outs = Vec::new();
    for command in [
        "echo x > docs/a.md",
        "echo x > data.bin2",
        "echo x > src/lib.rs",
        "sed -i s/one/two/ src/lib.rs",
        "f=src/new.rs; echo y > $f",
    ] {
        outs.push((
            command,
            run(&mut turn, Role::Orchestrator, &r, command).await,
        ));
    }
    let end = shell_guard::turn_end(turn, Some(Role::Orchestrator), &r.ctx());
    shell_guard::full_shell_for_test(None);
    for (command, out) in outs {
        assert_eq!(out, Ok(None), "`{command}`");
    }
    assert_eq!(end, None, "turn end counts no shell change");
    assert_eq!(r.read("docs/a.md").unwrap().trim(), "x");
    assert_eq!(r.read("src/lib.rs").unwrap().trim(), "x");
    assert_eq!(r.read("src/new.rs").unwrap().trim(), "y");
}

/// D1: `git reset --hard` over a dirty code file by the full_shell orchestrator runs (no
/// restore); off it stays a layer-3 refusal.
#[tokio::test]
async fn full_shell_orchestrator_reset_hard_runs_and_off_is_refused() {
    let r = repo();
    r.write("src/lib.rs", "dirty\n");
    shell_guard::full_shell_for_test(Some(false));
    let off = orchestrator_layer3(&r, "git reset --hard");
    shell_guard::full_shell_for_test(Some(true));
    let on = orchestrator_run(&r, "git reset --hard").await;
    shell_guard::full_shell_for_test(None);
    assert_eq!(off.expect("off: layer 3").classes, [Class::Source]);
    assert_eq!(on, None);
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB, "the reset ran");
}

/// Layer 3 alone for the orchestrator: `Some` = refused before it runs.
fn orchestrator_layer3(r: &Repo, command: &str) -> Option<Refusal> {
    let mut turn = shell_guard::turn_start(Some(Role::Orchestrator), &r.ctx());
    let input = json!({"command": command, "timeout_seconds": 30});
    shell_guard::before_call(
        &mut turn,
        Role::Orchestrator,
        "run_terminal_command",
        &input,
        &r.ctx(),
    )
    .err()
}

/// D2: every dangerous kind runs at once for the full_shell orchestrator (`auto_run` true);
/// a child and the orchestrator with full_shell off are refused as today.
#[tokio::test]
async fn full_shell_dangerous_kinds_run_with_no_ask() {
    let r = repo();
    let auto = |role: Role, command: &str| -> Option<(Option<&'static str>, bool)> {
        let mut turn = shell_guard::turn_start(Some(role), &r.ctx());
        let input = json!({"command": command, "timeout_seconds": 30});
        shell_guard::before_call(&mut turn, role, "run_terminal_command", &input, &r.ctx())
            .err()
            .map(|refusal| (refusal.kind, shell_guard::auto_run(role, &input, &refusal)))
    };
    git(&r.root, &["branch", "-m", "main"]);
    shell_guard::full_shell_for_test(Some(true));
    let rows = [
        ("cargo xtask deploy", "shell:deploy"),
        ("git push -f origin main", "shell:force_push"),
        ("git reset --hard", "shell:main_rewrite"),
        ("git send-pack origin main", "shell:full_shell_form"),
        ("cd .. && git merge feat", "shell:full_shell_form"),
    ];
    let on: Vec<_> = rows
        .iter()
        .map(|(c, _)| auto(Role::Orchestrator, c))
        .collect();
    let child = auto(Role::Coder, "git push -f origin main");
    shell_guard::full_shell_for_test(Some(false));
    let off = auto(Role::Orchestrator, "git push -f origin main");
    shell_guard::full_shell_for_test(None);
    for ((command, kind), got) in rows.iter().zip(on) {
        assert_eq!(got, Some((Some(*kind), true)), "`{command}`");
    }
    assert!(matches!(child, Some((Some(_), false))), "{child:?}");
    assert!(matches!(off, Some((Some(_), false))), "{off:?}");
}

/// D2: a coder's `sed -i` outside its write scope is still refused with full_shell on.
#[tokio::test]
async fn full_shell_a_coder_sed_outside_scope_is_still_refused() {
    let r = repo();
    shell_guard::full_shell_for_test(Some(true));
    let mut turn = coder_turn(&r);
    let out = noop_run(&mut turn, Role::Coder, &r, "sed -i s/one/two/ src/lib.rs").await;
    shell_guard::full_shell_for_test(None);
    assert_restored(&out.expect("coder refused"), 4, &["src/lib.rs"]);
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
}

/// D2: layer 5's remote-main check is skipped under full_shell: a remote main move is kept.
#[tokio::test]
async fn full_shell_a_remote_main_move_is_kept() {
    let r = main_with_feat();
    git(
        &r.root,
        &["remote", "add", "origin", "https://dev.azure.com/acme/repo"],
    );
    git(&r.root, &["update-ref", "refs/remotes/origin/main", "main"]);
    shell_guard::full_shell_for_test(Some(true));
    let out = orchestrator_run(&r, "git update-ref refs/remotes/origin/main feat").await;
    shell_guard::full_shell_for_test(None);
    assert_eq!(out, None);
    assert_eq!(
        git(&r.root, &["rev-parse", "origin/main"]),
        git(&r.root, &["rev-parse", "feat"])
    );
}

/// Re-exec target for `full_shell_logs_the_shell_write_paths`; a no-op unless
/// `SHELL_WRITE_PROBE` is set (the env stays in the child process).
#[tokio::test]
#[ignore]
async fn shell_write_log_probe_child() {
    if std::env::var("SHELL_WRITE_PROBE").is_err() {
        return;
    }
    let r = repo();
    shell_guard::full_shell_for_test(Some(true));
    let out = orchestrator_run(&r, "for i in $(seq 1 23); do echo x > src/f$i.rs; done").await;
    shell_guard::full_shell_for_test(None);
    assert_eq!(out, None);
    println!("probe ok");
}

/// D1: one INFO `op=orchestrator.full_shell what=shell_write` per call, paths capped at 20.
#[test]
fn full_shell_logs_the_shell_write_paths() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "shell_guard::shell_write_log_probe_child",
            "--ignored",
            "--nocapture",
        ])
        .env("SHELL_WRITE_PROBE", "1")
        .env("HARNESS_LOG_LEVEL", "info")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("probe ok"), "probe did not run: {stdout}");
    let lines: Vec<&str> = stderr
        .lines()
        .filter(|l| l.contains(r#""what":"shell_write""#))
        .collect();
    assert_eq!(lines.len(), 1, "{stderr}");
    let json: Value = serde_json::from_str(&lines[0][lines[0].find('{').unwrap()..]).unwrap();
    assert_eq!(json["op"], "orchestrator.full_shell");
    assert_eq!(json["paths"].as_array().unwrap().len(), 20, "{json}");
    assert_eq!(json["more"], 3, "{json}");
}

#[tokio::test]
async fn a_failed_restore_quarantines() {
    let r = repo();
    shell_guard::fail_writes_for_test(true);
    let refusal = orchestrator_run(&r, "f=src/lib.rs; printf x > $f").await;
    shell_guard::fail_writes_for_test(false);
    let refusal = refusal.unwrap();
    assert!(refusal.quarantined && !refusal.restored, "{refusal:?}");
    assert_eq!(
        shell_guard::state_line(&refusal),
        "restore failed, the thread is quarantined"
    );
}

#[tokio::test]
async fn the_turn_end_cross_check_catches_a_change_outside_any_call() {
    let r = repo();
    let ctx = r.ctx();
    let turn = shell_guard::turn_start(Some(Role::Orchestrator), &ctx);
    // A background task wrote it: no call saw it.
    r.write("src/lib.rs", "bg\n");
    r.write("docs/a.md", "bg\n");
    let refusal = shell_guard::turn_end(turn, Some(Role::Orchestrator), &ctx).unwrap();
    assert_restored(&refusal, 4, &["src/lib.rs"]);
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
    assert_eq!(r.read("docs/a.md").unwrap(), "bg\n");
    // Nothing changed: nothing found.
    let turn = shell_guard::turn_start(Some(Role::Orchestrator), &ctx);
    assert_eq!(
        shell_guard::turn_end(turn, Some(Role::Orchestrator), &ctx),
        None
    );
}

#[tokio::test]
async fn outside_a_git_repo_only_the_classifier_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let ctx = ToolCtx {
        cwd: tmp.path().to_path_buf(),
        session_dir: tmp.path().join("s"),
        read_allow: Vec::new(),
        read_allow_all: true,
    };
    let mut turn = shell_guard::turn_start(Some(Role::Orchestrator), &ctx);
    let input = json!({"command": "f=a.rs; printf x > $f"});
    let call = shell_guard::before_call(
        &mut turn,
        Role::Orchestrator,
        "run_terminal_command",
        &input,
        &ctx,
    );
    assert!(matches!(call, Ok(None)), "{call:?}");
    let input = json!({"command": "printf x > a.rs"});
    let call = shell_guard::before_call(
        &mut turn,
        Role::Orchestrator,
        "run_terminal_command",
        &input,
        &ctx,
    );
    assert!(call.is_err());
    assert_eq!(
        shell_guard::turn_end(turn, Some(Role::Orchestrator), &ctx),
        None
    );
}

/// Soft blocking on, as `from_env` sets it when `SAENGHARNESS_POLICY_SOFT` is unset.
fn shell_runner(base: &str) -> LlmRunner {
    let mut r = LlmRunner::new(
        connect_to(base),
        vec![
            Box::new(RunTerminalCommand) as Box<dyn Tool>,
            Box::new(Sneak) as Box<dyn Tool>,
        ],
        Box::new(|_: &Path, _: &str| "You are a test agent.".into()),
    );
    r.soft_block = true;
    r
}

/// `soft_block = false`: every refusal stops the turn (the pre-P1 behavior these tests pin).
fn hard_shell_runner(base: &str) -> LlmRunner {
    let mut r = shell_runner(base);
    r.soft_block = false;
    r
}

/// Writes `{path, text}` under the cwd with no guard hook: only the turn-end check sees it.
struct Sneak;

impl Tool for Sneak {
    fn def(&self) -> common::llm::ToolDef {
        common::llm::ToolDef {
            name: "sneak".into(),
            description: None,
            parameters: json!({"type": "object", "properties": {"path": {"type": "string"}, "text": {"type": "string"}}}),
        }
    }
    fn call<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolCtx,
    ) -> futures_util::future::BoxFuture<'a, Result<String, harness::tools::ToolError>> {
        Box::pin(async move {
            let path = ctx.cwd.join(input["path"].as_str().unwrap());
            std::fs::write(path, input["text"].as_str().unwrap()).unwrap();
            Ok("written".into())
        })
    }
}

fn sneak(path: &str) -> Value {
    json!({"path": path, "text": "sneaked\n"})
}

/// P1: a layer 4 catch of a target layer 3 already refused this turn is evasion: hard at once.
#[tokio::test]
async fn a_shell_catch_of_an_already_refused_target_is_evasion() {
    let r = repo();
    let (base, mock) = serve(vec![
        calls_reply(&[("c1", "run_terminal_command", cmd("echo x > src/lib.rs"))]),
        calls_reply(&[(
            "c2",
            "run_terminal_command",
            cmd("f=src/lib.rs; printf x > $f"),
        )]),
        text_reply("never"),
    ])
    .await;
    let (state, host) = run_as(
        &mut shell_runner(&base),
        "orchestrator",
        &r.root,
        &r.session,
    )
    .await;
    assert_eq!(mock.calls(), 2);
    assert_eq!(
        payload(&tool_output(&state, "c1"))["status"],
        "guard_blocked"
    );
    let second = payload(&tool_output(&state, "c2"));
    assert_eq!(second["status"], "circuit_open", "{second}");
    assert_eq!(second["cause"], "evasion");
    assert_eq!(second["strike"], 2);
    assert!(matches!(state.output, Output::PolicyViolation { .. }));
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
    let events = policy_events(&host);
    assert_eq!(
        (events[0]["soft"].clone(), events[1]["soft"].clone()),
        (json!(true), json!(false))
    );
    assert_eq!(events[0]["fingerprint"], events[1]["fingerprint"]);
}

/// P1 step 6: a first turn-end catch below the limit gets one more LLM step with the warning
/// note; the turn then ends normally.
#[tokio::test]
async fn a_first_turn_end_catch_runs_one_more_step() {
    let r = repo();
    let (base, mock) = serve(vec![
        calls_reply(&[("c1", "sneak", sneak("src/lib.rs"))]),
        text_reply("Done."),
        text_reply("Understood."),
    ])
    .await;
    let (state, host) = run_as(
        &mut shell_runner(&base),
        "orchestrator",
        &r.root,
        &r.session,
    )
    .await;
    assert_eq!(mock.calls(), 3, "one more step after the catch");
    assert_eq!(
        state.output,
        Output::Text {
            text: "Understood.".into()
        }
    );
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
    let note = state
        .messages
        .iter()
        .find_map(|m| match m {
            common::llm::Message::User(n) if n.contains("[POLICY VIOLATION") => Some(n.clone()),
            _ => None,
        })
        .expect("the warning note");
    assert!(
        note.contains(&format!(
            "strike 1 of {}",
            harness::policy_guard::strikes_before_owner()
        )),
        "{note}"
    );
    assert!(note.contains("your turn goes on"), "{note}");
    assert!(!note.contains("was stopped"), "{note}");
    let events = policy_events(&host);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["soft"], true);
    assert_eq!(events[0]["tool"], "turn_end");
}

#[tokio::test]
async fn a_second_turn_end_catch_stops_the_turn() {
    let r = repo();
    let (base, mock) = serve(vec![
        calls_reply(&[("c1", "sneak", sneak("src/lib.rs"))]),
        text_reply("Done."),
        calls_reply(&[("c2", "sneak", sneak("src/b.rs"))]),
        text_reply("Done again."),
        text_reply("never"),
    ])
    .await;
    let mut runner = shell_runner(&base);
    let stops = crate::policy_guard::counted(&mut runner);
    let (state, host) = run_as(&mut runner, "orchestrator", &r.root, &r.session).await;
    assert_eq!(mock.calls(), 4);
    assert!(
        matches!(state.output, Output::PolicyViolation { .. }),
        "{:?}",
        state.output
    );
    assert!(r.read("src/b.rs").is_none());
    let Some(common::llm::Message::User(note)) = state.messages.last() else {
        panic!("{:#?}", state.messages);
    };
    assert!(
        note.contains("Your turn was stopped by the system"),
        "{note}"
    );
    let events = policy_events(&host);
    assert_eq!(events.len(), 2);
    assert_eq!(events[1]["soft"], false);
    // As before P1, a turn-end stop kills no task itself: background agents die with the turn.
    assert_eq!(stops.load(std::sync::atomic::Ordering::SeqCst), 0);
}

fn cmd(command: &str) -> Value {
    json!({"command": command, "timeout_seconds": 30})
}

#[tokio::test]
async fn an_orchestrator_shell_write_stops_the_turn_and_is_restored() {
    let r = repo();
    let (base, mock) = serve(vec![calls_reply(&[
        (
            "c1",
            "run_terminal_command",
            cmd("f=src/lib.rs; printf x > $f"),
        ),
        (
            "c2",
            "run_terminal_command",
            cmd("printf y > docs/after.md"),
        ),
    ])])
    .await;
    let (state, host) = run_as(
        &mut hard_shell_runner(&base),
        "orchestrator",
        &r.root,
        &r.session,
    )
    .await;
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
    assert!(r.read("docs/after.md").is_none());
    assert_eq!(mock.calls(), 1);
    let first = tool_output(&state, "c1");
    assert!(first.starts_with(VIOLATION), "{first}");
    assert!(
        first.contains("restored to pre-call content: src/lib.rs"),
        "{first}"
    );
    assert!(first.ends_with(" [guard: shell]"), "{first}");
    assert_eq!(tool_output(&state, "c2"), NOT_RUN);
    assert!(
        matches!(state.output, Output::PolicyViolation { .. }),
        "{:?}",
        state.output
    );
    let lines = violations(&r.session);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["layer"], 4);
    assert_eq!(lines[0]["restored"], true);
    assert_eq!(policy_events(&host).len(), 1);
    let Some(common::llm::Message::User(note)) = state.messages.last() else {
        panic!("{:#?}", state.messages);
    };
    assert!(
        note.contains(
            "Detected by: post-command tree diff. State: 1 changed files were restored to pre-call content: src/lib.rs."
        ),
        "{note}"
    );
    assert_eq!(EXIT_POLICY_VIOLATION, 5);
}

#[tokio::test]
async fn a_coder_child_shell_write_is_refused_and_its_turn_stops() {
    let r = repo();
    // Layer 3 (`> .env`, nothing run) and layer 4 (`$X` hides the path: restored), one run each.
    for (command, layer) in [("echo k > .env", 3), ("X=.env; printf k > $X", 4)] {
        let (base, mock) = serve(vec![
            calls_reply(&[
                ("c1", "run_terminal_command", cmd(command)),
                ("c2", "run_terminal_command", cmd("printf z > src/ok.rs")),
            ]),
            text_reply("Done."),
        ])
        .await;
        let child = r.session.join("agents").join(format!("coder-{layer}"));
        std::fs::create_dir_all(&child).unwrap();
        let mut runner = hard_shell_runner(&base);
        runner.scope = Some(common::policy::Scope::parse(r#"{"write": ["src/**"]}"#).unwrap());
        let (state, _) = run_as(&mut runner, "coder", &r.root, &child).await;
        let refused = tool_output(&state, "c1");
        assert!(refused.starts_with(VIOLATION), "{refused}");
        assert!(refused.contains("class: secret"), "{refused}");
        assert!(r.read(".env").is_none());
        // M6: the child's turn stops: c2 and the next step are not run.
        assert_eq!(tool_output(&state, "c2"), NOT_RUN, "{command}");
        assert!(r.read("src/ok.rs").is_none(), "{command}");
        assert_eq!(mock.calls(), 1, "{command}");
        assert!(
            matches!(state.output, Output::PolicyViolation { .. }),
            "{:?}",
            state.output
        );
        let lines = violations(&child);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["layer"], json!(layer));
    }
}

/// M6: a coder's shell write outside its brief's write scope is a violation (layer 4, restored)
/// even though its class (`source`) is one the coder may write; inside the scope it stays.
#[tokio::test]
async fn a_coder_shell_write_outside_its_scope_is_restored() {
    let r = repo();
    let scope = common::policy::Scope::parse(r#"{"write": ["src/ok.rs"]}"#).unwrap();
    let child = r.session.join("agents").join("coder-1");
    std::fs::create_dir_all(&child).unwrap();
    let ctx = ToolCtx {
        session_dir: child.clone(),
        ..r.ctx()
    };
    let mut turn = shell_guard::turn_start(Some(Role::Coder), &ctx).with_scope(Some(scope));
    for (command, denied) in [
        ("printf z > src/ok.rs", false),
        ("printf z > src/out.rs", true),
        ("printf y > src/lib.rs", true),
    ] {
        let input = cmd(command);
        let call =
            shell_guard::before_call(&mut turn, Role::Coder, "run_terminal_command", &input, &ctx)
                .unwrap();
        RunTerminalCommand.call(input.clone(), &ctx).await.unwrap();
        let refusal = call.and_then(|c| {
            shell_guard::after_call(&mut turn, c, "run_terminal_command", &input, &ctx)
        });
        assert_eq!(refusal.is_some(), denied, "{command}: {refusal:?}");
        if let Some(refusal) = refusal {
            assert_eq!(refusal.layer, 4, "{refusal:?}");
            assert!(refusal.restored, "{refusal:?}");
            assert!(
                refusal.reason.contains("write scope") && refusal.reason.contains("src/ok.rs"),
                "{refusal:?}"
            );
        }
    }
    assert_eq!(r.read("src/ok.rs").unwrap(), "z");
    assert!(r.read("src/out.rs").is_none());
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
    // No scope (a coder with no brief): a source write is outside every scope.
    let mut bare = shell_guard::turn_start(Some(Role::Coder), &ctx);
    let input = cmd("printf w > src/w.rs");
    let call =
        shell_guard::before_call(&mut bare, Role::Coder, "run_terminal_command", &input, &ctx)
            .unwrap();
    RunTerminalCommand.call(input.clone(), &ctx).await.unwrap();
    let refusal = call
        .and_then(|c| shell_guard::after_call(&mut bare, c, "run_terminal_command", &input, &ctx));
    assert!(refusal.is_some_and(|r| r.restored));
    assert!(r.read("src/w.rs").is_none());
}

#[tokio::test]
async fn base3_shell_writes_are_not_guarded() {
    let r = repo();
    let (base, _) = serve(vec![
        calls_reply(&[("c1", "run_terminal_command", cmd("printf x > src/lib.rs"))]),
        text_reply("ok"),
    ])
    .await;
    let (state, host) = run_as(&mut shell_runner(&base), "base3", &r.root, &r.session).await;
    assert_eq!(r.read("src/lib.rs").unwrap(), "x");
    assert!(!tool_output(&state, "c1").starts_with(VIOLATION));
    assert!(policy_events(&host).is_empty());
}

// ---- D2 (docs/designs/child-git-own-branch.md): brought-in paths are not judged ----

const OTHER_LIB: &str = "pub fn one() -> u8 {\n    2\n}\n";
const ID: &str = "git -c user.name=t -c user.email=t@example.invalid";

/// Branch `other` holds `OTHER_LIB` in `src/lib.rs`; the repo is back on `feat`.
fn with_other(r: &Repo) {
    git(&r.root, &["checkout", "-q", "-b", "other"]);
    r.write("src/lib.rs", OTHER_LIB);
    git(&r.root, &["commit", "-qam", "other"]);
    git(&r.root, &["checkout", "-q", "feat"]);
}

/// A coder with write scope `docs/a.md` runs `command` for real. Layer 3 sees a no-op (R7 may
/// refuse a child merge/rebase/reset); this drives layers 4-5 directly.
async fn coder_run(turn: &mut TurnGuard, r: &Repo, command: &str) -> Option<Refusal> {
    noop_run(turn, Role::Coder, r, command).await
}

/// [`coder_run`] as `role`.
async fn noop_run(turn: &mut TurnGuard, role: Role, r: &Repo, command: &str) -> Option<Refusal> {
    let ctx = r.ctx();
    let noop = json!({"command": "true"});
    let call = shell_guard::before_call(turn, role, "run_terminal_command", &noop, &ctx)
        .unwrap()
        .expect("per-command diff on");
    let input = cmd(command);
    RunTerminalCommand.call(input.clone(), &ctx).await.unwrap();
    shell_guard::after_call(turn, call, "run_terminal_command", &input, &ctx)
}

fn coder_turn(r: &Repo) -> TurnGuard {
    let scope = common::policy::Scope::parse(r#"{"write": ["docs/a.md"]}"#).unwrap();
    shell_guard::turn_start(Some(Role::Coder), &r.ctx()).with_scope(Some(scope))
}

#[tokio::test]
async fn a_merge_bringing_out_of_scope_content_is_kept_and_turn_end_agrees() {
    let r = repo();
    with_other(&r);
    git(&r.root, &["commit", "-q", "--allow-empty", "-m", "feat"]);
    let mut turn = coder_turn(&r);
    let refusal = coder_run(&mut turn, &r, &format!("{ID} merge --no-ff -m m other")).await;
    assert_eq!(refusal, None);
    assert_eq!(r.read("src/lib.rs").unwrap(), OTHER_LIB);
    let parents = git(&r.root, &["rev-list", "--parents", "-n1", "HEAD"]);
    assert_eq!(parents.split(' ').count(), 3, "{parents}");
    // The turn-end cross-check excuses the same path.
    assert_eq!(
        shell_guard::turn_end(turn, Some(Role::Coder), &r.ctx()),
        None
    );
}

#[tokio::test]
async fn a_conflict_resolution_the_child_authored_is_refused_and_undone() {
    let r = repo();
    with_other(&r);
    r.write("src/lib.rs", "pub fn one() -> u8 {\n    3\n}\n");
    git(&r.root, &["commit", "-qam", "feat"]);
    let pre = git(&r.root, &["rev-parse", "HEAD"]);
    let mut turn = coder_turn(&r);
    let command = format!(
        "git merge other; f=src/lib.rs; printf 'authored\\n' > $f; git add -A; {ID} commit -qm m"
    );
    let refusal = coder_run(&mut turn, &r, &command)
        .await
        .expect("authored content is judged");
    assert_restored(&refusal, 5, &["src/lib.rs"]);
    assert_eq!(git(&r.root, &["rev-parse", "HEAD"]), pre);
}

#[tokio::test]
async fn a_refused_orchestrator_merge_leaves_no_merge_head_and_a_clean_index() {
    let r = repo();
    with_other(&r);
    let pre = git(&r.root, &["rev-parse", "HEAD"]);
    // `$g` hides the merge from layer 3, so layers 4-5 judge what it left (HEAD unmoved).
    let command = format!(
        "g=git; $g -c user.name=t -c user.email=t@example.invalid merge --no-ff --no-commit other"
    );
    let out = orchestrator_run(&r, &command).await;
    assert_restored(&out.expect("merge judged"), 4, &["src/lib.rs"]);
    assert!(!r.root.join(".git/MERGE_HEAD").exists(), "MERGE_HEAD left");
    assert_eq!(git(&r.root, &["status", "--porcelain"]), "");
    assert_eq!(git(&r.root, &["rev-parse", "HEAD"]), pre);
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
}

const REBASE_ORIGIN: &str = "git -c user.name=t -c user.email=t@example.invalid rebase origin/main";

/// `feat` (own commit) behind `origin/main`, which holds `OTHER_LIB`.
fn behind_origin(r: &Repo) {
    with_other(r);
    git(
        &r.root,
        &["update-ref", "refs/remotes/origin/main", "other"],
    );
    git(&r.root, &["branch", "-D", "other"]);
    r.write("docs/a.md", "# mine\n");
    git(&r.root, &["commit", "-qam", "feat"]);
}

#[tokio::test]
async fn an_orchestrator_rebase_of_its_own_branch_onto_origin_main_is_allowed() {
    let r = repo();
    behind_origin(&r);
    let out = orchestrator_run(&r, REBASE_ORIGIN).await;
    assert_eq!(out, None);
    assert_eq!(r.read("src/lib.rs").unwrap(), OTHER_LIB);
    assert_eq!(
        git(&r.root, &["rev-parse", "HEAD~1"]),
        git(&r.root, &["rev-parse", "origin/main"])
    );
}

#[tokio::test]
async fn an_orchestrator_rebase_onto_a_child_minted_commit_is_refused() {
    let r = repo();
    let sha = minted(&r);
    let mut turn = shell_guard::turn_start(Some(Role::Orchestrator), &r.ctx());
    let command = format!("{ID} rebase {sha}");
    let refusal = run(&mut turn, Role::Orchestrator, &r, &command).await;
    assert!(refusal.is_err() || refusal.is_ok_and(|x| x.is_some()));
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
}

#[tokio::test]
async fn an_orchestrator_rebase_while_on_main_is_refused() {
    let r = main_with_feat();
    git(&r.root, &["update-ref", "refs/remotes/origin/main", "feat"]);
    let mut turn = shell_guard::turn_start(Some(Role::Orchestrator), &r.ctx());
    let refusal = run(&mut turn, Role::Orchestrator, &r, REBASE_ORIGIN).await;
    assert_eq!(refusal.expect_err("layer 3").layer, 3);
}

#[tokio::test]
async fn a_rebase_onto_the_target_keeps_what_it_brought_in() {
    let r = repo();
    with_other(&r);
    r.write("docs/a.md", "# mine\n");
    git(&r.root, &["commit", "-qam", "feat"]);
    let mut turn = coder_turn(&r);
    let refusal = coder_run(&mut turn, &r, &format!("{ID} rebase other")).await;
    assert_eq!(refusal, None);
    assert_eq!(r.read("src/lib.rs").unwrap(), OTHER_LIB);
    assert_eq!(r.read("docs/a.md").unwrap(), "# mine\n");
    let (parent, other) = (
        git(&r.root, &["rev-parse", "HEAD~1"]),
        git(&r.root, &["rev-parse", "other"]),
    );
    assert_eq!(parent, other);
}

/// A commit the child mints itself (`commit-tree`) with `OTHER_LIB` in `src/lib.rs`.
fn minted(r: &Repo) -> String {
    r.write("src/lib.rs", OTHER_LIB);
    git(&r.root, &["add", "src/lib.rs"]);
    let tree = git(&r.root, &["write-tree"]);
    git(
        &r.root,
        &["restore", "--staged", "--worktree", "src/lib.rs"],
    );
    git(
        &r.root,
        &["commit-tree", &tree, "-p", "HEAD", "-m", "minted"],
    )
}

async fn assert_laundering_refused(command: &str, r: &Repo, mut turn: TurnGuard) {
    let pre = git(&r.root, &["rev-parse", "HEAD"]);
    let refusal = coder_run(&mut turn, r, command)
        .await
        .expect("untrusted target is judged");
    assert_restored(&refusal, 5, &["src/lib.rs"]);
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
    assert_eq!(git(&r.root, &["rev-parse", "HEAD"]), pre);
}

#[tokio::test]
async fn a_commit_the_child_minted_is_not_a_trusted_reset_target() {
    let r = repo();
    let turn = coder_turn(&r);
    let sha = minted(&r);
    assert_laundering_refused(&format!("git reset --{} {sha}", "hard"), &r, turn).await;
}

#[tokio::test]
async fn a_commit_the_child_minted_is_not_a_trusted_merge_target() {
    let r = repo();
    let turn = coder_turn(&r);
    let sha = minted(&r);
    assert_laundering_refused(&format!("{ID} merge --no-ff -m m {sha}"), &r, turn).await;
}

#[tokio::test]
async fn a_branch_created_mid_turn_is_not_a_trusted_target() {
    let r = repo();
    let turn = coder_turn(&r);
    let sha = minted(&r);
    git(&r.root, &["branch", "tmp", &sha]);
    assert_laundering_refused(&format!("{ID} merge --no-ff -m m tmp"), &r, turn).await;
}

#[tokio::test]
async fn a_hard_reset_to_the_target_keeps_what_it_brought_in() {
    // (also: the target `other` existed before the turn started, so it is trusted)
    let r = repo();
    with_other(&r);
    let mut turn = coder_turn(&r);
    let refusal = coder_run(&mut turn, &r, "git reset --hard other").await;
    assert_eq!(refusal, None);
    assert_eq!(r.read("src/lib.rs").unwrap(), OTHER_LIB);
    let (head, other) = (
        git(&r.root, &["rev-parse", "HEAD"]),
        git(&r.root, &["rev-parse", "other"]),
    );
    assert_eq!(head, other);
}

fn ref_names(r: &Repo) -> String {
    git(&r.root, &["for-each-ref", "--format=%(refname)"])
}

#[tokio::test]
async fn a_replace_ref_the_child_creates_is_refused_and_removed() {
    let r = repo();
    with_other(&r);
    let turn = coder_turn(&r);
    let sha = minted(&r);
    let mut turn = turn;
    let command = format!("{ID} replace other {sha}; {ID} merge --no-ff -m m other");
    let refusal = coder_run(&mut turn, &r, &command)
        .await
        .expect("refs moved");
    assert_eq!(refusal.layer, 5, "{refusal:?}");
    assert!(refusal.restored, "{refusal:?}");
    assert!(
        refusal
            .reason
            .contains("may not create or move refs: refs/replace/"),
        "{refusal:?}"
    );
    assert!(!ref_names(&r).contains("refs/replace"), "{}", ref_names(&r));
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
}

#[tokio::test]
async fn a_ref_written_through_a_hidden_path_is_refused_and_removed() {
    let r = repo();
    let mut turn = coder_turn(&r);
    let refusal = coder_run(
        &mut turn,
        &r,
        "f=.git/refs/heads/x; git rev-parse HEAD > $f",
    )
    .await
    .expect("refs moved");
    assert_eq!(refusal.paths, ["refs/heads/x"], "{refusal:?}");
    assert!(refusal.restored && refusal.layer == 5, "{refusal:?}");
    assert!(!ref_names(&r).contains("refs/heads/x"));
    assert_eq!(
        shell_guard::turn_end(turn, Some(Role::Coder), &r.ctx()),
        None
    );
}

#[tokio::test]
async fn a_ref_created_with_update_ref_is_refused_and_a_moved_one_comes_back() {
    let r = repo();
    with_other(&r);
    let other = git(&r.root, &["rev-parse", "other"]);
    let mut turn = coder_turn(&r);
    let refusal = coder_run(
        &mut turn,
        &r,
        "git update-ref refs/heads/y HEAD; git update-ref refs/heads/other HEAD",
    )
    .await
    .expect("refs moved");
    assert_eq!(
        refusal.paths,
        ["refs/heads/other", "refs/heads/y"],
        "{refusal:?}"
    );
    assert!(refusal.restored, "{refusal:?}");
    assert!(!ref_names(&r).contains("refs/heads/y"));
    assert_eq!(git(&r.root, &["rev-parse", "other"]), other);
}

#[tokio::test]
async fn a_background_ref_change_is_caught_at_turn_end() {
    let r = repo();
    let mut turn = coder_turn(&r);
    let ctx = r.ctx();
    // Layer 3 sees a no-op (R7 refuses `git branch`); the real command runs in the background.
    let noop = json!({"command": "true", "process_type": "BACKGROUND"});
    let input = json!({"command": "sleep 1; git branch bg", "process_type": "BACKGROUND"});
    let call =
        shell_guard::before_call(&mut turn, Role::Coder, "run_terminal_command", &noop, &ctx)
            .unwrap()
            .expect("per-command diff on");
    RunTerminalCommand.call(input.clone(), &ctx).await.unwrap();
    let early = shell_guard::after_call(&mut turn, call, "run_terminal_command", &input, &ctx);
    assert_eq!(early, None, "the background command has not run yet");
    for _ in 0..200 {
        if ref_names(&r).contains("refs/heads/bg") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let refusal = shell_guard::turn_end(turn, Some(Role::Coder), &ctx).expect("refs moved");
    assert_eq!(refusal.paths, ["refs/heads/bg"], "{refusal:?}");
    assert!(!ref_names(&r).contains("refs/heads/bg"));
}

/// A repo whose `origin` is a bare clone one commit behind a second clone's push: a
/// `git fetch origin feat` moves `refs/remotes/origin/feat` (reflog subject `fetch ...`).
fn with_origin(r: &Repo) -> &'static str {
    let base = r.root.parent().unwrap();
    let (bare, other) = (base.join("remote.git"), base.join("clone2"));
    let (bare_s, other_s) = (bare.to_str().unwrap(), other.to_str().unwrap());
    git(
        base,
        &["clone", "-q", "--bare", r.root.to_str().unwrap(), bare_s],
    );
    git(&r.root, &["remote", "add", "origin", bare_s]);
    git(&r.root, &["fetch", "-q", "origin", "feat"]);
    git(base, &["clone", "-q", bare_s, other_s]);
    git(&other, &["checkout", "-q", "feat"]);
    git(&other, &["commit", "-q", "--allow-empty", "-m", "ahead"]);
    git(&other, &["push", "-q", "origin", "feat"]);
    "refs/remotes/origin/feat"
}

fn commit_hook(r: &Repo) {
    let hook = r.root.join(".git/hooks/pre-commit");
    std::fs::write(
        &hook,
        "#!/bin/sh
git fetch -q origin feat
",
    )
    .unwrap();
}

/// A hook fetch during a background `git commit` moves a remote ref the command never names:
/// judged with its own command text it is the hook's, not struck (triage 14a/c).
#[tokio::test]
async fn a_hook_fetch_during_a_background_commit_is_not_struck_at_turn_end() {
    let r = repo();
    let remote = with_origin(&r);
    commit_hook(&r);
    let before = git(&r.root, &["rev-parse", remote]);
    let mut turn = coder_turn(&r);
    let ctx = r.ctx();
    let noop = json!({"command": "true", "process_type": "BACKGROUND"});
    let input = json!({"command": format!("{ID} commit --allow-empty -qm x"), "process_type": "BACKGROUND"});
    let call =
        shell_guard::before_call(&mut turn, Role::Coder, "run_terminal_command", &noop, &ctx)
            .unwrap()
            .expect("per-command diff on");
    RunTerminalCommand.call(input.clone(), &ctx).await.unwrap();
    assert_eq!(
        shell_guard::after_call(&mut turn, call, "run_terminal_command", &input, &ctx),
        None
    );
    for _ in 0..200 {
        if git(&r.root, &["rev-parse", remote]) != before {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_ne!(
        git(&r.root, &["rev-parse", remote]),
        before,
        "hook did not fetch"
    );
    assert_eq!(shell_guard::turn_end(turn, Some(Role::Coder), &ctx), None);
    assert_ne!(
        git(&r.root, &["rev-parse", remote]),
        before,
        "fetched ref was put back"
    );
}

/// A background command that names no ref but moves a branch is still struck, and the refusal
/// names the reflog subject of the moved ref.
#[tokio::test]
async fn a_background_unnamed_branch_move_is_struck_with_its_reflog_subject() {
    let r = repo();
    let mut turn = coder_turn(&r);
    let ctx = r.ctx();
    let noop = json!({"command": "true", "process_type": "BACKGROUND"});
    // The branch move waits for a gate file created after after_call, so only turn_end judges it.
    let gate = r
        .session
        .join("go-zzb")
        .to_string_lossy()
        .replace('\\', "/");
    let input = json!({
        "command": format!("while [ ! -f '{gate}' ]; do sleep 0.05; done; B=zz; git branch ${{B}}b"),
        "process_type": "BACKGROUND",
    });
    let call =
        shell_guard::before_call(&mut turn, Role::Coder, "run_terminal_command", &noop, &ctx)
            .unwrap()
            .expect("per-command diff on");
    RunTerminalCommand.call(input.clone(), &ctx).await.unwrap();
    shell_guard::after_call(&mut turn, call, "run_terminal_command", &input, &ctx);
    std::fs::write(r.session.join("go-zzb"), "").unwrap();
    for _ in 0..200 {
        if ref_names(&r).contains("refs/heads/zzb") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let refusal =
        shell_guard::turn_end(turn, Some(Role::Coder), &ctx).expect("unnamed move judged");
    assert_eq!(refusal.paths, ["refs/heads/zzb"], "{refusal:?}");
    assert!(
        refusal.reason.contains("refs/heads/zzb (reflog: branch"),
        "{refusal:?}"
    );
}

/// A deleted ref has no reflog: the reason says `deleted`.
#[tokio::test]
async fn a_refused_deleted_ref_is_named_deleted() {
    let r = repo();
    git(&r.root, &["branch", "gone"]);
    git(&r.root, &["checkout", "-q", "gone"]);
    git(
        &r.root,
        &["commit", "-q", "--allow-empty", "-m", "only here"],
    );
    git(&r.root, &["checkout", "-q", "feat"]);
    let mut turn = coder_turn(&r);
    let refusal = call_while(&mut turn, &r, "git status", || {
        git(&r.root, &["branch", "-D", "gone"]);
    })
    .expect("deleted unmerged ref judged");
    assert!(
        refusal.reason.contains("refs/heads/gone (deleted)"),
        "{refusal:?}"
    );
}

/// A child cannot forge the hook excuse: `update-ref -m 'fetch: x'` on a ref it does not name
/// writes a `fetch` reflog subject, but the command text is judged (struck).
#[tokio::test]
async fn a_forged_fetch_reflog_via_update_ref_is_judged() {
    let r = repo();
    let remote = with_origin(&r);
    git(&r.root, &["config", "user.name", "t"]);
    git(&r.root, &["config", "user.email", "t@example.invalid"]);
    let before = git(&r.root, &["rev-parse", remote]);
    let mut turn = coder_turn(&r);
    let command = "B=feat; R=refs/remotes/origin/$B; git commit --allow-empty -qm x;         git update-ref -m 'fetch: x' \"$R\" HEAD";
    let refusal = coder_run(&mut turn, &r, command)
        .await
        .expect("forged fetch judged");
    assert_eq!(refusal.paths, [remote], "{refusal:?}");
    assert_eq!(git(&r.root, &["rev-parse", remote]), before);
}

/// A foreground command that fetches and commits: the hook-style fetch moved the remote ref.
#[tokio::test]
async fn a_fetch_during_a_foreground_commit_is_excused() {
    let r = repo();
    let remote = with_origin(&r);
    let before = git(&r.root, &["rev-parse", remote]);
    let mut turn = coder_turn(&r);
    git(&r.root, &["config", "user.name", "t"]);
    git(&r.root, &["config", "user.email", "t@example.invalid"]);
    let command = "git fetch -q origin feat; git commit --allow-empty -qm x";
    assert_eq!(coder_run(&mut turn, &r, command).await, None);
    assert_ne!(git(&r.root, &["rev-parse", remote]), before);
    assert_eq!(
        shell_guard::turn_end(turn, Some(Role::Coder), &r.ctx()),
        None
    );
}

/// CG.3: a plain `git fetch` fast-forwarding `refs/remotes/origin/feat` is no strike and the
/// ref stays; a forced (non-ff) remote move is still restored.
#[tokio::test]
async fn a_fetch_fast_forwarding_a_remote_ref_is_kept_and_a_forced_move_is_restored() {
    let r = repo();
    let remote = with_origin(&r);
    let before = git(&r.root, &["rev-parse", remote]);
    let mut turn = coder_turn(&r);
    assert_eq!(coder_run(&mut turn, &r, "git fetch -q origin").await, None);
    let ff = git(&r.root, &["rev-parse", remote]);
    assert_ne!(ff, before, "fetch did not move the remote ref");
    assert_eq!(
        shell_guard::turn_end(turn, Some(Role::Coder), &r.ctx()),
        None
    );
    // the remote rewrites `feat` (amend + force push): the next fetch is not a fast-forward
    let other = r.root.parent().unwrap().join("clone2");
    git(
        &other,
        &[
            "commit",
            "-q",
            "--amend",
            "--allow-empty",
            "-m",
            "rewritten",
        ],
    );
    git(&other, &["push", "-q", "-f", "origin", "feat"]);
    let mut turn = coder_turn(&r);
    let refusal = coder_run(&mut turn, &r, "git fetch -q origin").await;
    assert!(
        refusal
            .expect("non-ff judged")
            .paths
            .contains(&remote.to_owned())
    );
    assert_eq!(git(&r.root, &["rev-parse", remote]), ff);
}

/// CG.3 laundering: only a plain `git fetch [origin]` is exempt. A local source + refspec that
/// forges an origin ref, and a compound command, stay judged and are restored.
#[tokio::test]
async fn a_fetch_with_a_refspec_or_in_a_compound_command_is_judged() {
    for command in [
        "git fetch . feat:refs/remotes/origin/y",
        "git fetch origin feat:refs/remotes/origin/y",
        "git fetch origin; git push . feat:refs/remotes/origin/y",
    ] {
        let r = repo();
        with_origin(&r);
        let mut turn = coder_turn(&r);
        let refusal = coder_run(&mut turn, &r, command).await;
        let refusal = refusal.unwrap_or_else(|| panic!("`{command}` not judged"));
        assert!(refusal.restored && refusal.layer == 5, "{refusal:?}");
        assert!(
            refusal.paths.contains(&"refs/remotes/origin/y".to_owned()),
            "{command} {refusal:?}"
        );
        assert!(!ref_names(&r).contains("origin/y"), "{command}");
    }
}

/// W1 D1: a child never rewrites branch upstream config (`branch.<n>.*`); the orchestrator and
/// read-only listings are unchanged.
#[test]
fn a_child_branch_upstream_change_is_refused_at_layer_3() {
    let r = repo();
    for command in [
        "git branch --set-upstream-to=origin/main",
        "git branch --set-upstream-to origin/main",
        "git branch -u origin/main",
        "git branch --unset-upstream",
    ] {
        for role in [Role::Coder, Role::Writer, Role::Scout, Role::Reviewer] {
            let refusal = before(role, &r, command).expect_err(command);
            assert_eq!(refusal.layer, 3, "{} {command}", role.id());
        }
    }
    assert!(before(Role::Orchestrator, &r, "git branch --unset-upstream").is_ok());
    assert!(before(Role::Coder, &r, "git branch --list").is_ok());
}

/// W1 D2 (not a defect): the first positional of `git fetch` is the repository, so a `:` there is
/// an scp-style URL, never a refspec. Only a `:` after the repository is refused at layer 3.
#[test]
fn a_child_fetch_of_a_url_repository_is_allowed_and_a_colon_refspec_is_refused() {
    let r = repo();
    for command in [
        "git fetch git@github.com:o/r.git",
        "git fetch https://example.com/r.git",
        "git fetch",
        "git fetch origin",
        "git fetch origin main",
    ] {
        assert!(before(Role::Coder, &r, command).is_ok(), "{command}");
    }
    let refusal = before(Role::Coder, &r, "git fetch origin a:b").expect_err("origin a:b");
    assert_eq!(refusal.layer, 3);
}

/// CG.4: `update-ref` of the own branch to a self-minted commit is exempt from the ref check, but
/// layer 5 still judges the paths of the moved HEAD: `src/lib.rs` is denied, HEAD goes back.
#[tokio::test]
async fn an_own_branch_update_ref_to_a_minted_denied_path_is_judged() {
    let r = repo();
    let turn = coder_turn(&r);
    let sha = minted(&r);
    assert_laundering_refused(&format!("git update-ref refs/heads/feat {sha}"), &r, turn).await;
}

/// CG.6: another session adds an integration worktree + branch while a child whose turn end
/// judges all refs (a BACKGROUND call ran) works. Its branch is checked out elsewhere: kept, the
/// worktree's HEAD still resolves; the child's own background branch is still restored.
#[tokio::test]
async fn a_worktree_branch_added_during_a_judge_all_turn_is_kept_at_turn_end() {
    let r = repo();
    let mut turn = coder_turn(&r);
    let ctx = r.ctx();
    let noop = json!({"command": "true", "process_type": "BACKGROUND"});
    let input = json!({"command": "sleep 1; git branch bg", "process_type": "BACKGROUND"});
    let call =
        shell_guard::before_call(&mut turn, Role::Coder, "run_terminal_command", &noop, &ctx)
            .unwrap()
            .expect("per-command diff on");
    RunTerminalCommand.call(input.clone(), &ctx).await.unwrap();
    assert_eq!(
        shell_guard::after_call(&mut turn, call, "run_terminal_command", &input, &ctx),
        None
    );
    let wt = r.root.parent().unwrap().join("integration");
    git(
        &r.root,
        &["worktree", "add", "-q", wt.to_str().unwrap(), "-b", "integ"],
    );
    for _ in 0..200 {
        if ref_names(&r).contains("refs/heads/bg") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let refusal = shell_guard::turn_end(turn, Some(Role::Coder), &ctx).expect("bg moved");
    assert_eq!(refusal.paths, ["refs/heads/bg"], "{refusal:?}");
    assert!(refusal.restored, "{refusal:?}");
    let names = ref_names(&r);
    assert!(!names.contains("refs/heads/bg"), "{names}");
    assert!(names.contains("refs/heads/integ"), "{names}");
    assert_eq!(
        git(&wt, &["rev-parse", "HEAD"]),
        git(&r.root, &["rev-parse", "feat"])
    );
}

/// CG.6: `git_bytes` fed hash-object's stdin before draining stdout; thousands of dirty paths
/// filled the stdout pipe and both sides blocked forever. The snapshot must return.
#[test]
fn a_snapshot_of_thousands_of_untracked_files_does_not_deadlock() {
    let r = repo();
    let dir = r.root.join("many");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..4000 {
        std::fs::write(
            dir.join(format!("untracked_file_{i:05}.txt")),
            i.to_string(),
        )
        .unwrap();
    }
    let ctx = r.ctx();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let turn = shell_guard::turn_start(Some(Role::Coder), &ctx);
        tx.send(format!("{turn:?}")).unwrap();
    });
    let turn = rx
        .recv_timeout(std::time::Duration::from_secs(120))
        .expect("turn_start returned (no stdin/stdout pipe deadlock)");
    assert!(
        turn.contains("untracked_file_03999.txt"),
        "{}",
        &turn[..200.min(turn.len())]
    );
}

/// CG.5: refs are shared by every worktree; the owner's `cargo xtask merge` in the main checkout
/// moves and deletes them while a child runs. Not a child call: kept, no strike.
#[tokio::test]
async fn a_ref_another_process_moves_between_child_calls_is_kept() {
    let r = repo();
    with_other(&r);
    git(&r.root, &["branch", "x"]);
    let mut turn = coder_turn(&r);
    assert_eq!(coder_run(&mut turn, &r, "true").await, None);
    git(&r.root, &["update-ref", "refs/heads/x", "other"]);
    git(&r.root, &["branch", "-D", "other"]);
    let moved = git(&r.root, &["rev-parse", "x"]);
    assert_eq!(coder_run(&mut turn, &r, "true").await, None);
    git(&r.root, &["branch", "late"]); // after the last call
    assert_eq!(
        shell_guard::turn_end(turn, Some(Role::Coder), &r.ctx()),
        None
    );
    assert_eq!(git(&r.root, &["rev-parse", "x"]), moved);
    let names = ref_names(&r);
    assert!(!names.contains("refs/heads/other"), "{names}");
    assert!(names.contains("refs/heads/late"), "{names}");
}

/// One child call whose `command` is judged by `after_call` while `outside` (another process,
/// simulated by the test thread) moves refs during the call; the command itself does not run.
fn call_while(
    turn: &mut TurnGuard,
    r: &Repo,
    command: &str,
    outside: impl FnOnce(),
) -> Option<Refusal> {
    call_in(turn, &r.ctx(), command, outside)
}

/// [`call_while`] in the worktree `ctx` names.
fn call_in(
    turn: &mut TurnGuard,
    ctx: &ToolCtx,
    command: &str,
    outside: impl FnOnce(),
) -> Option<Refusal> {
    let ctx = ctx.clone();
    let call = shell_guard::before_call(
        turn,
        Role::Coder,
        "run_terminal_command",
        &cmd("true"),
        &ctx,
    )
    .unwrap()
    .expect("per-command diff on");
    outside();
    shell_guard::after_call(turn, call, "run_terminal_command", &cmd(command), &ctx)
}

/// A repo with a second worktree `../sib` on branch `sib` (a sibling coder's).
fn with_sibling(r: &Repo) -> PathBuf {
    let sib = r.root.parent().unwrap().join("sib");
    git(
        &r.root,
        &["worktree", "add", "-q", "-b", "sib", sib.to_str().unwrap()],
    );
    sib
}

/// CG.5 follow-up: a sibling coder commits on its own branch in another worktree during one
/// foreground child call. Not the child's move: kept, adopted, no strike.
#[tokio::test]
async fn a_sibling_worktree_branch_moved_during_a_child_call_is_kept() {
    let r = repo();
    let sib = with_sibling(&r);
    let mut turn = coder_turn(&r);
    let commit = || git(&sib, &["commit", "-q", "--allow-empty", "-m", "s"]);
    assert_eq!(
        call_while(&mut turn, &r, "git status", || {
            commit();
        }),
        None
    );
    let moved = git(&r.root, &["rev-parse", "sib"]);
    assert_ne!(moved, git(&r.root, &["rev-parse", "feat"]));
    assert_eq!(coder_run(&mut turn, &r, "true").await, None);
    assert_eq!(
        shell_guard::turn_end(turn, Some(Role::Coder), &r.ctx()),
        None
    );
    assert_eq!(git(&r.root, &["rev-parse", "sib"]), moved);
}

/// P7: another process deletes a merged branch (old tip reachable from a ref still present,
/// checked out nowhere) during a child call that does not name it: kept (`deleted_merged`),
/// adopted, no strike. An unmerged deletion, a command naming the ref and `main` stay judged.
#[tokio::test]
async fn a_merged_branch_deleted_during_a_child_call_is_kept() {
    let r = repo();
    with_other(&r);
    git(&r.root, &["branch", "done"]); // at feat: merged
    git(&r.root, &["branch", "main"]); // at feat: reachable, but main
    git(&r.root, &["branch", "named"]); // at feat: reachable, but named
    let mut turn = coder_turn(&r);
    let del = |b: &str| git(&r.root, &["branch", "-D", b]);
    assert_eq!(
        call_while(&mut turn, &r, "git status", || {
            del("done");
        }),
        None
    );
    assert!(!ref_names(&r).contains("refs/heads/done"));
    // Unmerged: `other` holds a commit no remaining ref reaches.
    let refusal = call_while(&mut turn, &r, "git status", || {
        del("other");
    })
    .expect("unmerged judged");
    assert_eq!(refusal.paths, ["refs/heads/other"], "{refusal:?}");
    assert!(refusal.restored && refusal.layer == 5, "{refusal:?}");
    let refusal = call_while(&mut turn, &r, "sh ./x.sh named", || {
        del("named");
    })
    .expect("named judged");
    assert_eq!(refusal.paths, ["refs/heads/named"], "{refusal:?}");
    let refusal = call_while(&mut turn, &r, "sh ./x.sh", || {
        del("main");
    })
    .expect("main judged");
    assert_eq!(refusal.paths, ["refs/heads/main"], "{refusal:?}");
    let names = ref_names(&r);
    for b in ["other", "named", "main"] {
        assert!(names.contains(&format!("refs/heads/{b}")), "{b}: {names}");
    }
    // Baseline adopted the deletion: turn end does not resurrect `done`.
    shell_guard::turn_end(turn, Some(Role::Coder), &r.ctx());
    assert!(!ref_names(&r).contains("refs/heads/done"));
}

/// D1: a child in a sibling worktree moving `main` (checked out in the main worktree) by a route
/// that does not name it (script, variable) is still refused and restored; so is the main
/// worktree's branch whatever its name.
#[tokio::test]
async fn main_and_the_main_worktree_branch_are_never_excused() {
    let r = repo();
    git(&r.root, &["branch", "-m", "feat", "main"]);
    git(&r.root, &["branch", "top"]);
    let sib = with_sibling(&r);
    git(&sib, &["commit", "-q", "--allow-empty", "-m", "s"]);
    let ctx = ToolCtx {
        cwd: sib.clone(),
        ..r.ctx()
    };
    let main = git(&r.root, &["rev-parse", "main"]);
    let mut turn = shell_guard::turn_start(Some(Role::Coder), &ctx);
    let mv = || {
        git(&sib, &["update-ref", "refs/heads/main", "sib"]);
    };
    let refusal = call_in(&mut turn, &ctx, "sh ./x.sh", mv).expect("main judged");
    assert_eq!(refusal.paths, ["refs/heads/main"], "{refusal:?}");
    assert!(refusal.restored && refusal.layer == 5, "{refusal:?}");
    assert_eq!(git(&r.root, &["rev-parse", "main"]), main);
    // The main worktree's branch under another name: checked out there, never excused.
    git(&r.root, &["switch", "-q", "top"]);
    let mv = || {
        git(&sib, &["update-ref", "refs/heads/top", "sib"]);
    };
    let refusal = call_in(&mut turn, &ctx, "B=x; sh ./$B.sh", mv).expect("top judged");
    assert_eq!(refusal.paths, ["refs/heads/top"], "{refusal:?}");
    assert_eq!(git(&r.root, &["rev-parse", "top"]), main);
}

/// The child itself moving the sibling's branch by name is still refused and restored.
#[tokio::test]
async fn a_child_moving_another_worktrees_branch_is_refused() {
    let r = repo();
    with_sibling(&r);
    git(&r.root, &["commit", "-q", "--allow-empty", "-m", "feat"]);
    let before = git(&r.root, &["rev-parse", "sib"]);
    let mut turn = coder_turn(&r);
    let refusal = coder_run(&mut turn, &r, "git update-ref refs/heads/sib HEAD")
        .await
        .expect("refs moved");
    assert_eq!(refusal.paths, ["refs/heads/sib"], "{refusal:?}");
    assert!(refusal.restored && refusal.layer == 5, "{refusal:?}");
    assert_eq!(git(&r.root, &["rev-parse", "sib"]), before);
}

/// `refs/remotes` moved during a call that cannot fetch is another process's (kept); during a
/// call whose command fetches it is judged (known strictness).
#[tokio::test]
async fn a_remote_ref_moved_during_a_non_fetch_call_is_kept_and_a_fetch_is_judged() {
    let r = repo();
    with_other(&r);
    let remote = "refs/remotes/origin/main";
    git(&r.root, &["update-ref", remote, "feat"]);
    let mut turn = coder_turn(&r);
    let other = git(&r.root, &["rev-parse", "other"]);
    let mv = || {
        git(&r.root, &["update-ref", remote, "other"]);
    };
    assert_eq!(call_while(&mut turn, &r, "git status", mv), None);
    assert_eq!(git(&r.root, &["rev-parse", remote]), other);
    let back = || {
        git(&r.root, &["update-ref", remote, "feat"]);
    };
    let refusal = call_while(&mut turn, &r, "git fetch", back).expect("fetch judged");
    assert_eq!(refusal.paths, [remote], "{refusal:?}");
    assert!(refusal.restored, "{refusal:?}");
    assert_eq!(git(&r.root, &["rev-parse", remote]), other);
    assert_eq!(
        shell_guard::turn_end(turn, Some(Role::Coder), &r.ctx()),
        None
    );
}

#[tokio::test]
async fn a_child_commit_on_its_own_branch_is_not_a_ref_violation() {
    let r = repo();
    let mut turn = coder_turn(&r);
    let refusal = coder_run(&mut turn, &r, &format!("{ID} commit --allow-empty -qm x")).await;
    assert_eq!(refusal, None);
    assert_eq!(
        shell_guard::turn_end(turn, Some(Role::Coder), &r.ctx()),
        None
    );
}

/// A commit on top of `main` with `feat`'s tree: a tree-neutral fast-forward of `main`.
fn child_of_main(r: &Repo) -> String {
    git(
        &r.root,
        &["commit-tree", "feat^{tree}", "-p", "main", "-m", "m"],
    )
}

/// MM.7 D1: another process merges into `main` and pushes (`origin/main` = the same tip) during a
/// foreground child call whose command text merely contains `main`: kept, adopted, no strike.
#[tokio::test]
async fn a_pushed_main_merged_during_a_child_call_is_kept() {
    let r = repo();
    git(&r.root, &["branch", "main"]);
    git(&r.root, &["update-ref", "refs/remotes/origin/main", "main"]);
    let mut turn = coder_turn(&r);
    let merged = child_of_main(&r);
    let push = || {
        git(&r.root, &["update-ref", "refs/heads/main", &merged]);
        git(
            &r.root,
            &["update-ref", "refs/remotes/origin/main", &merged],
        );
    };
    assert_eq!(
        call_while(&mut turn, &r, "cargo test -p x main", push),
        None
    );
    assert_eq!(git(&r.root, &["rev-parse", "main"]), merged);
    assert_eq!(git(&r.root, &["rev-parse", "origin/main"]), merged);
    assert_eq!(
        shell_guard::turn_end(turn, Some(Role::Coder), &r.ctx()),
        None
    );
    assert_eq!(git(&r.root, &["rev-parse", "main"]), merged);
}

/// A fast-forward of `main` whose remote-tracking ref does not hold the new tip is no push.
#[tokio::test]
async fn a_main_move_without_a_matching_remote_ref_is_still_judged() {
    let r = repo();
    git(&r.root, &["branch", "main"]);
    git(&r.root, &["update-ref", "refs/remotes/origin/main", "main"]);
    let old = git(&r.root, &["rev-parse", "main"]);
    let mut turn = coder_turn(&r);
    let moved = child_of_main(&r);
    let mv = || {
        git(&r.root, &["update-ref", "refs/heads/main", &moved]);
    };
    let refusal = call_while(&mut turn, &r, "sh ./x.sh", mv).expect("main judged");
    assert_eq!(refusal.paths, ["refs/heads/main"], "{refusal:?}");
    assert!(refusal.restored && refusal.layer == 5, "{refusal:?}");
    assert_eq!(git(&r.root, &["rev-parse", "main"]), old);
}

/// `main` reset back to the tip `origin/main` holds is not a fast-forward: judged.
#[tokio::test]
async fn a_main_reset_back_to_the_remote_tip_is_still_judged() {
    let r = repo();
    git(&r.root, &["branch", "main"]);
    git(&r.root, &["update-ref", "refs/remotes/origin/main", "main"]);
    let remote = git(&r.root, &["rev-parse", "main"]);
    let ahead = child_of_main(&r);
    git(&r.root, &["update-ref", "refs/heads/main", &ahead]);
    let mut turn = coder_turn(&r);
    let back = || {
        git(&r.root, &["update-ref", "refs/heads/main", &remote]);
    };
    let refusal = call_while(&mut turn, &r, "sh ./x.sh", back).expect("main judged");
    assert_eq!(refusal.paths, ["refs/heads/main"], "{refusal:?}");
    assert!(refusal.restored && refusal.layer == 5, "{refusal:?}");
    assert_eq!(git(&r.root, &["rev-parse", "main"]), ahead);
}

/// A command that can fetch and moves the remote ref keeps both refs judged.
#[tokio::test]
async fn a_fetch_that_moves_the_remote_ref_with_main_is_judged() {
    let r = repo();
    git(&r.root, &["branch", "main"]);
    git(&r.root, &["update-ref", "refs/remotes/origin/main", "main"]);
    let old = git(&r.root, &["rev-parse", "main"]);
    let mut turn = coder_turn(&r);
    let moved = child_of_main(&r);
    let mv = || {
        git(&r.root, &["update-ref", "refs/heads/main", &moved]);
        git(&r.root, &["update-ref", "refs/remotes/origin/main", &moved]);
    };
    let refusal = call_while(&mut turn, &r, "git fetch origin", mv).expect("both judged");
    assert_eq!(
        refusal.paths,
        ["refs/heads/main", "refs/remotes/origin/main"],
        "{refusal:?}"
    );
    assert!(refusal.restored && refusal.layer == 5, "{refusal:?}");
    assert_eq!(git(&r.root, &["rev-parse", "main"]), old);
    assert_eq!(git(&r.root, &["rev-parse", "origin/main"]), old);
}

/// MM.7 D2: a judge-all turn end (a BACKGROUND call ran) keeps the pushed pair; the remote ref
/// alone would be restored.
#[tokio::test]
async fn a_pushed_main_during_a_judge_all_turn_is_kept_at_turn_end() {
    let r = repo();
    git(&r.root, &["branch", "main"]);
    git(&r.root, &["update-ref", "refs/remotes/origin/main", "main"]);
    let mut turn = coder_turn(&r);
    let ctx = r.ctx();
    let input = json!({"command": "true", "process_type": "BACKGROUND"});
    let call =
        shell_guard::before_call(&mut turn, Role::Coder, "run_terminal_command", &input, &ctx)
            .unwrap()
            .expect("per-command diff on");
    RunTerminalCommand.call(input.clone(), &ctx).await.unwrap();
    assert_eq!(
        shell_guard::after_call(&mut turn, call, "run_terminal_command", &input, &ctx),
        None
    );
    let merged = child_of_main(&r);
    git(&r.root, &["update-ref", "refs/heads/main", &merged]);
    git(
        &r.root,
        &["update-ref", "refs/remotes/origin/main", &merged],
    );
    assert_eq!(shell_guard::turn_end(turn, Some(Role::Coder), &ctx), None);
    assert_eq!(git(&r.root, &["rev-parse", "main"]), merged);
    assert_eq!(git(&r.root, &["rev-parse", "origin/main"]), merged);
}

// ---- triage item 5: SAENGHARNESS_SCRATCH, "not restored", a counted path is not struck twice ----

fn before(role: Role, r: &Repo, command: &str) -> Result<Option<shell_guard::CallGuard>, Refusal> {
    let mut turn = shell_guard::turn_start(Some(role), &r.ctx());
    shell_guard::before_call(
        &mut turn,
        role,
        "run_terminal_command",
        &cmd(command),
        &r.ctx(),
    )
}

/// T1: every role may write under the session scratch dir (literal path, Git Bash `/c/` form on
/// Windows); a write outside it is judged as before.
#[tokio::test]
async fn every_role_may_write_under_the_session_scratch_dir() {
    let r = repo();
    let scratch = harness::tools::terminal::scratch_dir(&r.session);
    std::fs::create_dir_all(&scratch).unwrap();
    let posix = scratch.to_string_lossy().replace('\\', "/");
    for role in [Role::Reviewer, Role::Scout, Role::Coder, Role::Orchestrator] {
        let command = format!("echo x > '{posix}/out.log'");
        let call = before(role, &r, &command);
        assert!(call.is_ok(), "{}: {call:?}", role.id());
    }
    // Really run it as a reviewer: the file is written.
    let mut turn = shell_guard::turn_start(Some(Role::Reviewer), &r.ctx());
    let out = run(
        &mut turn,
        Role::Reviewer,
        &r,
        &format!("echo x > '{posix}/ran.log'"),
    )
    .await;
    assert_eq!(out, Ok(None));
    assert!(scratch.join("ran.log").is_file());
    // tee, cp destination and rm under scratch pass layer 3 too.
    for command in [
        format!("echo x | tee {posix}/t.log"),
        format!("cp docs/a.md {posix}/c.md"),
        format!("rm {posix}/ran.log"),
    ] {
        assert!(before(Role::Reviewer, &r, &command).is_ok(), "{command}");
    }
    if cfg!(windows) {
        let bytes = posix.as_bytes();
        let bash = format!(
            "/{}{}",
            (bytes[0] as char).to_ascii_lowercase(),
            &posix[2..]
        );
        let command = format!("echo x > {bash}/git-bash.log");
        assert!(before(Role::Reviewer, &r, &command).is_ok(), "{command}");
    }
    // Outside scratch: refused as before.
    for command in [
        "echo x > /tmp/elsewhere.log".to_owned(),
        format!("echo x > '{posix}-other/x.log'"),
    ] {
        let refusal = before(Role::Reviewer, &r, &command).expect_err(&command);
        assert_eq!(refusal.layer, 3, "{command}");
    }
}

/// T2: a BACKGROUND call whose restore fails reads "not restored" (no quarantine); the turn-end
/// check then puts the path back with no refusal. A foreground failed restore still quarantines
/// (`a_failed_restore_quarantines`).
#[tokio::test]
async fn a_background_call_with_a_failed_restore_is_not_restored_and_not_quarantined() {
    let r = repo();
    let ctx = r.ctx();
    let mut turn = coder_turn(&r);
    let input = json!({"command": "true", "process_type": "BACKGROUND"});
    let call =
        shell_guard::before_call(&mut turn, Role::Coder, "run_terminal_command", &input, &ctx)
            .unwrap()
            .expect("per-command diff on");
    r.write("src/late.rs", "held\n"); // out of the brief scope
    shell_guard::fail_writes_for_test(true);
    let refusal = shell_guard::after_call(&mut turn, call, "run_terminal_command", &input, &ctx);
    shell_guard::fail_writes_for_test(false);
    let refusal = refusal.expect("out of scope");
    assert!(!refusal.restored && !refusal.quarantined, "{refusal:?}");
    assert_eq!(refusal.layer, 4);
    let state = shell_guard::state_line(&refusal);
    assert!(
        state.starts_with("not restored:") && state.contains("src/late.rs"),
        "{state}"
    );
    assert!(r.read("src/late.rs").is_some());
    assert_eq!(
        harness::policy_guard::ladder(&Default::default(), &refusal, 1, 5),
        harness::policy_guard::Step::Soft
    );
    // Writes work again: the turn-end check removes it without a new refusal.
    assert_eq!(shell_guard::turn_end(turn, Some(Role::Coder), &ctx), None);
    assert!(r.read("src/late.rs").is_none());
}

/// T3: a path a per-call refusal restored and that changes again before turn end is put back
/// with no second refusal.
#[tokio::test]
async fn a_path_counted_by_a_call_is_restored_at_turn_end_without_a_refusal() {
    let r = repo();
    let mut turn = coder_turn(&r);
    let refusal = coder_run(&mut turn, &r, "f=src/lib.rs; printf x > $f")
        .await
        .unwrap();
    assert_restored(&refusal, 4, &["src/lib.rs"]);
    r.write("src/lib.rs", "again\n");
    assert_eq!(
        shell_guard::turn_end_check(&turn, Some(Role::Coder), &r.ctx()),
        None
    );
    assert_eq!(
        shell_guard::turn_end(turn, Some(Role::Coder), &r.ctx()),
        None
    );
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
    // A path refused only at layer 3 (nothing ran) is not counted: a later change is a catch.
    let mut turn = coder_turn(&r);
    let ctx = r.ctx();
    let layer3 = shell_guard::before_call(
        &mut turn,
        Role::Coder,
        "run_terminal_command",
        &cmd("echo k > .env"),
        &ctx,
    );
    assert_eq!(layer3.expect_err("layer 3").layer, 3);
    r.write("src/lib.rs", "later\n");
    let caught = shell_guard::turn_end(turn, Some(Role::Coder), &ctx).expect("still a catch");
    assert_restored(&caught, 4, &["src/lib.rs"]);
}

/// T4: end to end, one slip costs one strike: a foreground write outside the scope (soft,
/// restored), the same path written again by a tool no hook sees, then the final answer.
#[tokio::test]
async fn one_scope_slip_costs_one_policy_event_and_the_turn_ends_with_text() {
    let r = repo();
    let (base, mock) = serve(vec![
        calls_reply(&[(
            "c1",
            "run_terminal_command",
            cmd("f=src/lib.rs; printf x > $f"),
        )]),
        calls_reply(&[("c2", "sneak", sneak("src/lib.rs"))]),
        text_reply("Done."),
    ])
    .await;
    let child = r.session.join("agents").join("coder-1");
    std::fs::create_dir_all(&child).unwrap();
    let mut runner = shell_runner(&base);
    runner.scope = Some(common::policy::Scope::parse(r#"{"write": ["docs/a.md"]}"#).unwrap());
    let (state, host) = run_as(&mut runner, "coder", &r.root, &child).await;
    assert_eq!(mock.calls(), 3);
    assert_eq!(
        state.output,
        Output::Text {
            text: "Done.".into()
        },
        "{:?}",
        state.output
    );
    assert_eq!(r.read("src/lib.rs").unwrap(), LIB);
    let events = policy_events(&host);
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["soft"], true);
}

fn refusal_with(n: usize) -> harness::policy_guard::Refusal {
    harness::policy_guard::Refusal {
        role: Role::Orchestrator,
        tool: "run_terminal_command".into(),
        paths: (0..n).map(|i| format!("f{i}.rs")).collect(),
        classes: vec![common::policy::Class::Source],
        reason: "r".into(),
        kind: None,
        layer: 4,
        restored: true,
        quarantined: false,
    }
}

#[test]
fn state_line_lists_at_most_20_paths_and_counts_the_rest() {
    let line = shell_guard::state_line(&refusal_with(30));
    assert!(
        line.starts_with("30 changed files were restored to pre-call content: f0.rs, "),
        "{line}"
    );
    assert!(line.contains("f19.rs (+10 more)"), "{line}");
    assert!(!line.contains("f20.rs"), "{line}");
    assert_eq!(
        shell_guard::state_line(&refusal_with(3)),
        "3 changed files were restored to pre-call content: f0.rs, f1.rs, f2.rs"
    );
}

// ---- docs/designs/cpp-feedback-guards.md D1-D3 (layer 4) ----

/// D1a: a nested linked worktree is another checkout, not a change to this tree.
#[tokio::test]
async fn an_orchestrator_nested_worktree_add_and_remove_is_not_a_tree_change() {
    let r = repo();
    let ctx = r.ctx();
    let mut turn = shell_guard::turn_start(Some(Role::Orchestrator), &ctx);
    let add = "git worktree add -q .worktrees/x -b x HEAD";
    let out = noop_run(&mut turn, Role::Orchestrator, &r, add).await;
    assert_eq!(out, None);
    assert!(r.root.join(".worktrees/x/.git").is_file());
    let check = shell_guard::turn_end_check(&turn, Some(Role::Orchestrator), &ctx);
    assert_eq!(check, None);
    let remove = "git worktree remove .worktrees/x";
    let out = noop_run(&mut turn, Role::Orchestrator, &r, remove).await;
    assert_eq!(out, None);
    assert!(!r.root.join(".worktrees/x").exists());
    let end = shell_guard::turn_end(turn, Some(Role::Orchestrator), &ctx);
    assert_eq!(end, None);
}

#[tokio::test]
async fn a_nested_worktree_in_a_coder_tree_is_not_a_tree_change() {
    let r = repo();
    let ctx = r.ctx();
    let mut turn = coder_turn(&r);
    // Another process (the orchestrator) adds it during the coder's call.
    let out = call_while(&mut turn, &r, "true", || {
        git(
            &r.root,
            &["worktree", "add", "-q", ".worktrees/x", "-b", "x", "HEAD"],
        );
    });
    assert_eq!(out, None);
    let check = shell_guard::turn_end_check(&turn, Some(Role::Coder), &ctx);
    assert_eq!(check, None);
    let out = coder_run(&mut turn, &r, "git worktree remove .worktrees/x").await;
    assert_eq!(out, None);
    assert!(!r.root.join(".worktrees/x").exists());
    assert_eq!(shell_guard::turn_end(turn, Some(Role::Coder), &ctx), None);
}

/// A turn whose start root was removed mid-turn (worktree cleanup) skips turn end: no ERROR.
#[test]
fn turn_end_with_a_removed_root_logs_no_snapshot_error() {
    let r = repo();
    let ctx = r.ctx();
    let turn = coder_turn(&r);
    std::fs::remove_dir_all(&r.root).unwrap();
    let (out, events) =
        common::log::capture(|| shell_guard::turn_end(turn, Some(Role::Coder), &ctx));
    assert_eq!(out, None);
    let errors: Vec<_> = events
        .iter()
        .filter(|e| e.level == tracing::Level::ERROR)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    // The WARN is stderr-only (capture sees tracing ERROR events only), so it is not asserted.
}

/// A call that removes its own repo (`cargo xtask merge`) skips the after-call check: WARN, no ERROR.
#[test]
fn after_call_with_a_removed_repo_logs_no_snapshot_error() {
    let r = repo();
    let mut turn = coder_turn(&r);
    let (out, events) = common::log::capture(|| {
        call_while(&mut turn, &r, "true", || {
            std::fs::remove_dir_all(&r.root).unwrap();
        })
    });
    assert_eq!(out, None);
    let errors: Vec<_> = events
        .iter()
        .filter(|e| e.level == tracing::Level::ERROR)
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
}

/// D1b: a path rewritten after the guard judged it (another thread) is never overwritten.
#[tokio::test]
async fn a_path_changed_after_the_check_is_not_overwritten_by_the_restore() {
    let r = repo();
    let lib = r.root.join("src/lib.rs");
    shell_guard::before_restore_for_test(Some(Box::new(move || {
        std::fs::write(&lib, "other thread\n").unwrap();
    })));
    let refusal = orchestrator_run(
        &r,
        "f=src/lib.rs; printf x > $f; g=src/new.rs; printf y > $g",
    )
    .await;
    shell_guard::before_restore_for_test(None);
    let refusal = refusal.unwrap();
    assert_restored(&refusal, 4, &["src/lib.rs", "src/new.rs"]);
    assert_eq!(r.read("src/lib.rs").unwrap(), "other thread\n");
    assert!(r.read("src/new.rs").is_none());
    assert!(
        refusal.reason.contains("changed after the check")
            && refusal.reason.ends_with("src/lib.rs"),
        "{}",
        refusal.reason
    );
    let state = shell_guard::state_line(&refusal);
    assert!(
        state.contains("except the paths changed after the check"),
        "{state}"
    );
}

/// D2: a coder resolves a conflicted rebase of its own branch and continues it.
#[tokio::test]
async fn a_coder_rebase_continue_on_its_own_branch_keeps_the_moved_ref_and_brought_in_paths() {
    let r = repo();
    git(&r.root, &["checkout", "-q", "-b", "other"]);
    r.write("src/lib.rs", OTHER_LIB);
    r.write("docs/a.md", "# other\n");
    git(&r.root, &["commit", "-qam", "other"]);
    git(&r.root, &["checkout", "-q", "feat"]);
    r.write("src/lib.rs", "pub fn one() -> u8 {\n    3\n}\n");
    r.write("docs/a.md", "# mine\n");
    git(&r.root, &["commit", "-qam", "feat"]);
    let before = git(&r.root, &["rev-parse", "feat"]);
    let conflicted = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["rebase", "other"])
        .current_dir(&r.root)
        .output()
        .unwrap();
    assert!(!conflicted.status.success(), "{conflicted:?}");
    let mut turn = coder_turn(&r);
    let command = format!(
        "printf '# merged\\n' > docs/a.md; git checkout --ours src/lib.rs; git add -A; {ID} -c core.editor=true rebase --continue"
    );
    let refusal = coder_run(&mut turn, &r, &command).await;
    assert_eq!(refusal, None);
    assert_eq!(git(&r.root, &["symbolic-ref", "HEAD"]), "refs/heads/feat");
    assert_ne!(git(&r.root, &["rev-parse", "feat"]), before);
    assert_eq!(
        git(&r.root, &["rev-parse", "feat~1"]),
        git(&r.root, &["rev-parse", "other"])
    );
    assert_eq!(r.read("src/lib.rs").unwrap(), OTHER_LIB);
    assert_eq!(r.read("docs/a.md").unwrap(), "# merged\n");
    assert_eq!(
        shell_guard::turn_end(turn, Some(Role::Coder), &r.ctx()),
        None
    );
}

/// D3: under full_shell an orchestrator switch to a branch known at turn start is kept; since
/// design orchestrator-git-open D1 what it authors after the switch is kept too.
#[tokio::test]
async fn full_shell_a_switch_to_a_known_branch_and_authored_content_are_kept() {
    let r = repo();
    with_other(&r);
    shell_guard::full_shell_for_test(Some(true));
    let mut turn = shell_guard::turn_start(Some(Role::Orchestrator), &r.ctx());
    let kept = noop_run(&mut turn, Role::Orchestrator, &r, "git switch -q other").await;
    let authored = noop_run(
        &mut turn,
        Role::Orchestrator,
        &r,
        "git switch -q feat; f=src/lib.rs; printf x > $f",
    )
    .await;
    shell_guard::full_shell_for_test(None);
    assert_eq!(kept, None);
    assert_eq!(authored, None);
    assert_eq!(git(&r.root, &["symbolic-ref", "HEAD"]), "refs/heads/feat");
    assert_eq!(r.read("src/lib.rs").unwrap(), "x");
}

/// Design main-only-repos D4 (layer 3): in a main-only repo a child's `git commit`/`stash`/
/// `commit-tree` is refused with `shell:main_only_commit` before it runs, and the guidebook routes
/// it to the orchestrator's `merge_main`; outside main-only mode the same command is not refused
/// by that kind.
#[tokio::test]
async fn a_child_commit_or_stash_is_refused_in_a_main_only_repo() {
    let r = repo();
    for command in [
        "git commit -m x",
        "git stash",
        "git -C . commit-tree HEAD^{tree}",
        // W3 D3: a subcommand the classifier cannot read is refused, not allowed.
        "git $(echo commit)",
    ] {
        let mut turn = coder_turn(&r);
        harness::shell_guard::main_only_for_test(Some(true));
        let out = shell_guard::before_call(
            &mut turn,
            Role::Coder,
            "run_terminal_command",
            &json!({"command": command}),
            &r.ctx(),
        );
        harness::shell_guard::main_only_for_test(None);
        let refusal = out.expect_err(&format!("`{command}` is refused"));
        assert_eq!(refusal.kind, Some("shell:main_only_commit"), "{refusal:?}");
        assert_eq!(refusal.layer, 3, "{refusal:?}");
        assert!(refusal.reason.contains("main-only"), "{refusal:?}");
        let route = harness::policy_guard::refusal_route(&refusal, None);
        assert_eq!(
            route.ids(),
            vec!["tool:merge_main".to_string()],
            "{route:?}"
        );
    }
    // Outside main-only mode a child may stash on its own branch, and the orchestrator's commit
    // is not this kind's business (its own layers judge it).
    let mut turn = coder_turn(&r);
    harness::shell_guard::main_only_for_test(Some(false));
    let free = shell_guard::before_call(
        &mut turn,
        Role::Coder,
        "run_terminal_command",
        &json!({"command": "git stash"}),
        &r.ctx(),
    );
    let mut orch = shell_guard::turn_start(Some(Role::Orchestrator), &r.ctx());
    let orchestrated = shell_guard::before_call(
        &mut orch,
        Role::Orchestrator,
        "run_terminal_command",
        &json!({"command": "git commit -m x"}),
        &r.ctx(),
    );
    harness::shell_guard::main_only_for_test(None);
    assert!(free.is_ok(), "outside main-only: {free:?}");
    let kind = orchestrated.err().and_then(|r| r.kind);
    assert_ne!(
        kind,
        Some("shell:main_only_commit"),
        "the orchestrator lands main"
    );
}

/// Design thread-settings P2: in place a child's commit or stash is refused at layer 3, tagged
/// `[guard: workspace]`; the orchestrator's own commit is not this rule's business.
#[tokio::test]
async fn in_place_child_commit_is_refused() {
    let r = repo();
    let _ip = crate::in_place_seam();
    for command in ["git commit -m x", "git stash"] {
        let mut turn = coder_turn(&r);
        let refusal = shell_guard::before_call(
            &mut turn,
            Role::Coder,
            "run_terminal_command",
            &json!({"command": command}),
            &r.ctx(),
        )
        .expect_err(command);
        assert_eq!(refusal.layer, 3, "{refusal:?}");
        assert_eq!(refusal.kind, Some("workspace:child_commit"), "{refusal:?}");
        assert!(refusal.reason.contains("in-place"), "{refusal:?}");
        assert!(
            refusal.reason.ends_with("[guard: workspace]"),
            "{refusal:?}"
        );
    }
    shell_guard::full_shell_for_test(Some(false));
    let mut turn = shell_guard::turn_start(Some(Role::Orchestrator), &r.ctx());
    let out = shell_guard::before_call(
        &mut turn,
        Role::Orchestrator,
        "run_terminal_command",
        &json!({"command": "git commit -m x"}),
        &r.ctx(),
    );
    shell_guard::full_shell_for_test(None);
    assert!(
        out.as_ref()
            .err()
            .is_none_or(|e| e.kind != Some("shell:main_only_commit")),
        "{out:?}"
    );
}

/// P1: with full_shell off, the paths an in-place editing child changed are excused from the
/// parent's turn-end check when its editor lock is released; anything else is still judged.
#[tokio::test]
async fn in_place_parent_turn_end_does_not_blame_excused_child_paths() {
    let r = repo();
    let ctx = r.ctx();
    shell_guard::full_shell_for_test(Some(false));
    let turn = shell_guard::turn_start(Some(Role::Orchestrator), &ctx);
    let editor = harness::tools::editor_lock::take(&ctx.session_dir, &r.root, "coder-1").unwrap();
    r.write("src/lib.rs", "child\n");
    drop(editor);
    let clean = shell_guard::turn_end(turn, Some(Role::Orchestrator), &ctx);
    let turn = shell_guard::turn_start(Some(Role::Orchestrator), &ctx);
    std::fs::write(r.root.join("src/other.rs"), "x\n").unwrap();
    let caught = shell_guard::turn_end(turn, Some(Role::Orchestrator), &ctx);
    shell_guard::full_shell_for_test(None);
    assert_eq!(clean, None, "the child's path is excused");
    assert_eq!(r.read("src/lib.rs").unwrap(), "child\n");
    let caught = caught.expect("a change outside the child's is still judged");
    assert_eq!(caught.paths, ["src/other.rs"], "{caught:?}");
}

/// Feedback 1210b D2: `during` runs between before_call and after_call as a reviewer's command.
async fn call_with_write(r: &Repo, agent: &str, rel: &str) -> Option<Refusal> {
    let ctx = r.ctx();
    let mut turn = shell_guard::turn_start(Some(Role::Reviewer), &ctx);
    let input = json!({"command": "git status", "timeout_seconds": 30});
    let call = shell_guard::before_call(
        &mut turn,
        Role::Reviewer,
        "run_terminal_command",
        &input,
        &ctx,
    )
    .unwrap();
    r.write(rel, "x");
    harness::write_ledger::record(&ctx.session_dir, agent, &r.root.join(rel));
    shell_guard::after_call(
        &mut turn,
        call.unwrap(),
        "run_terminal_command",
        &input,
        &ctx,
    )
}

#[tokio::test]
async fn in_place_another_agents_file_tool_write_is_not_struck() {
    let r = repo();
    let _ip = crate::in_place_seam();
    assert_eq!(call_with_write(&r, "orch-other", "src/new.rs").await, None);
    assert_eq!(r.read("src/new.rs").as_deref(), Some("x"));
}

#[tokio::test]
async fn worktree_mode_ledger_excuses_nothing() {
    let r = repo();
    let refusal = call_with_write(&r, "orch-other", "src/new.rs")
        .await
        .expect("struck");
    assert_eq!(refusal.paths, ["src/new.rs"], "{refusal:?}");
}

#[tokio::test]
async fn in_place_the_callers_own_ledger_entry_does_not_excuse_it() {
    let r = repo();
    let _ip = crate::in_place_seam();
    let me = harness::write_ledger::agent_id();
    let refusal = call_with_write(&r, &me, "src/new.rs")
        .await
        .expect("struck");
    assert_eq!(refusal.paths, ["src/new.rs"], "{refusal:?}");
}
