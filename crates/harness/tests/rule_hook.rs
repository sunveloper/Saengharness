// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! run_terminal_command consults the in-process rule hook (env `SAENGHARNESS_RULE_HOOK` = this
//! turn's context file) before it spawns.
//! One test fn: the env var is process-wide. docs/harness.md#rule-hook.

use std::path::Path;

use harness::tools::terminal::RunTerminalCommand;
use harness::tools::{Tool, ToolCtx};
use serde_json::{Value, json};

fn git(repo: &Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?}");
}

async fn run(dir: &Path, command: &str) -> Value {
    let ctx = ToolCtx {
        cwd: dir.to_path_buf(),
        session_dir: dir.to_path_buf(),
        read_allow: Vec::new(),
        read_allow_all: false,
    };
    let out = RunTerminalCommand
        .call(json!({"command": command, "timeout_seconds": 20}), &ctx)
        .await
        .unwrap();
    serde_json::from_str(&out).unwrap()
}

#[tokio::test]
async fn denied_command_never_runs_and_hook_fails_open() {
    let repo = tempfile::tempdir().unwrap();
    let p = repo.path();
    git(p, &["init", "-q"]);
    git(
        p,
        &["remote", "add", "origin", "https://dev.azure.com/acme/repo"],
    );
    let session = tempfile::tempdir().unwrap();
    let ctx_file =
        common::rule_hook::write_context(session.path(), "แก้ bug", Some(&p.to_string_lossy()))
            .unwrap();
    let marker = p.join("ran");
    let cmd = "echo x > ran && git push origin main";

    // SAFETY: the only test in this binary; nothing else reads the env concurrently.
    unsafe { std::env::set_var(common::rule_hook::ENV, &ctx_file) };
    let out = run(p, cmd).await;
    let message = out["message"].as_str().unwrap_or_default();
    assert!(
        message.starts_with(
            "Command blocked by the Saengharness rule hook, not run: Blocked by the owner's rules. R5"
        ),
        "{out}"
    );
    assert_eq!(out["command"], cmd);
    assert!(!marker.exists(), "denied command ran");

    // A harmless command runs under the same context.
    let out = run(p, "echo ok").await;
    assert_eq!(out["stdout"], "ok\n", "{out}");

    // full_shell orchestrator (design unattended-run D1): R4/R5 step aside, R7 judges; R6 stays.
    common::rule_hook::set_full_shell_role(true);
    let lifted = run(
        p,
        "echo x > ran && git commit -qm x && git push origin main",
    )
    .await;
    let suite = run(p, "cargo test").await;
    common::rule_hook::set_full_shell_role(false);
    assert!(lifted.get("message").is_none(), "{lifted}");
    assert!(marker.exists(), "lifted command did not run");
    std::fs::remove_file(&marker).unwrap();
    let message = suite["message"].as_str().unwrap_or_default();
    assert!(message.contains("R6"), "{suite}");
    let out = run(p, cmd).await;
    assert!(
        out["message"].as_str().unwrap_or_default().contains("R5"),
        "{out}"
    );
    assert!(!marker.exists(), "switch off: denied again");

    // Fail open: unreadable context file, then unset env.
    unsafe { std::env::set_var(common::rule_hook::ENV, session.path().join("missing.json")) };
    run(p, "echo x > ran").await;
    assert!(marker.exists(), "fail-open run did not happen");
    std::fs::remove_file(&marker).unwrap();
    unsafe { std::env::remove_var(common::rule_hook::ENV) };
    run(p, "echo x > ran").await;
    assert!(marker.exists());
}

/// Design orchestrator-git-open G1: full_shell opens the shell only; the orchestrator's
/// `write_file`/`str_replace` on a code path is still refused before it runs (layer 2).
#[test]
fn full_shell_orchestrator_write_file_on_code_is_still_refused() {
    use common::policy::{Class, Role};
    use harness::policy_guard::{Judgement, judge};
    let dir = tempfile::tempdir().unwrap();
    let ctx = ToolCtx {
        cwd: dir.path().to_path_buf(),
        session_dir: dir.path().join("session"),
        read_allow: Vec::new(),
        read_allow_all: false,
    };
    harness::shell_guard::full_shell_for_test(Some(true));
    let write = judge(
        Role::Orchestrator,
        "write_file",
        &json!({"path": "src/x.rs", "content": "fn x() {}\n"}),
        &ctx,
        None,
    );
    let replace = judge(
        Role::Orchestrator,
        "str_replace",
        &json!({"path": "src/x.rs", "replacements": [{"oldString": "a", "newString": "b"}]}),
        &ctx,
        None,
    );
    harness::shell_guard::full_shell_for_test(None);
    for got in [write, replace] {
        match got {
            Judgement::Refused(r) => assert_eq!(r.classes, [Class::Source], "{r:?}"),
            _ => panic!("not refused"),
        }
    }
    assert!(!dir.path().join("src/x.rs").exists());
}
