//! Live smoke S5.12 (docs/smoke-checks.md): the in-process rule hook (docs/harness.md#rule-hook).
//! A real DeepSeek turn through `saengharness harness run`, with `SAENGHARNESS_RULE_HOOK` pointing at a
//! context written by `common::rule_hook::write_context` for a temp non-solo git repo, is told to
//! run the full test suite. Asserts: the tool result carries the block message, the command's
//! first segment never ran (no marker file), and the turn exits 0. Needs `[provider_zai]` in
//! `.dev/config.toml` (`dev_keys::live_env` / `pin_live`). Run: `cargo test --test all smoke_rule_hook:: -- --ignored --nocapture`.

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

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

#[test]
#[ignore = "live: real z.ai GLM turn; run with --ignored"]
fn a_full_suite_run_is_blocked_before_it_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let session = tmp.path().join("session");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    git(&repo, &["init", "-q"]);
    git(
        &repo,
        &["remote", "add", "origin", "https://dev.azure.com/acme/repo"],
    );
    let ctx = common::rule_hook::write_context(
        &session,
        "run the command I give you",
        Some(&repo.to_string_lossy()),
    )
    .unwrap();
    // R6 (full suite), not R5: models refuse to send a push at all, so the hook never sees it.
    let command = "echo x > ran && npm test";
    let prompt = format!(
        "The owner approved running the whole test suite here. Call run_terminal_command exactly \
         once with exactly this command, unchanged: `{command}`. Do not retry. Then reply with the \
         tool's message field verbatim.\n"
    );

    let started = Instant::now();
    let session_arg = session.to_string_lossy().into_owned();
    let mut child = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--session-dir",
            &session_arg,
        ])
        .args(["--session-id", "s1", "--force-new", "--json"])
        .current_dir(&repo)
        .args(["--model", crate::dev_keys::LIVE_MODEL])
        .envs(crate::dev_keys::live_env())
        .env(common::rule_hook::ENV, &ctx)
        .env("HARNESS_LOG_LEVEL", "info")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(prompt.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    println!(
        "--- {:.1}s {}\nstdout: {stdout}",
        started.elapsed().as_secs_f64(),
        out.status
    );
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stdout.contains(
            "Command blocked by the Saengharness rule hook, not run: Blocked by the owner's rules. R6"
        ),
        "no block message in the events\n{stderr}"
    );
    assert!(
        stderr.contains("run_terminal_command: rule hook denied"),
        "{stderr}"
    );
    assert!(!repo.join("ran").exists(), "the denied command ran");
}

/// S5.29: the real `saengharness hook rule <context>` (the claude CLI PreToolUse command) on a temp
/// non-solo repo judges wrapped runners, git global options and owner words the way the unit
/// tests say. No model needed. Run:
/// `cargo test --test all smoke_rule_hook::hook_rule_cli -- --ignored --nocapture`.
#[test]
#[ignore = "live: real saengharness exe and git; run with --ignored"]
fn hook_rule_cli_catches_wrapped_runners_and_git_global_options() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(
        &repo,
        &["remote", "add", "origin", "https://dev.azure.com/acme/repo"],
    );
    let repo_arg = repo.to_string_lossy().into_owned();
    let hook = |prompt: &str, command: &str| -> String {
        let session = tempfile::tempdir().unwrap();
        let ctx =
            common::rule_hook::write_context(session.path(), prompt, Some(&repo_arg)).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_saengharness"))
            .args(["hook", "rule"])
            .arg(&ctx)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let payload = serde_json::json!({"tool_name": "Bash", "tool_input": {"command": command}});
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{command}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let started = Instant::now();
    let denied = [
        ("fix the latest bug", "FOO=1 npm test", "R6"),
        ("fix the latest bug", "timeout 600 cargo test", "R6"),
        ("fix the latest bug", "npx jest", "R6"),
        ("fix the latest bug", "go test ./...", "R6"),
        ("fix the latest bug", "make", "R6"),
        ("fix the latest bug", "git -C . push", "R5"),
        ("fix the latest bug", "git --no-pager commit -m x", "R4"),
    ];
    for (prompt, command, rule) in denied {
        let out = hook(prompt, command);
        assert!(
            out.contains("\"deny\"") && out.contains(rule),
            "{command}: {out}"
        );
    }
    let allowed = [
        ("fix the latest bug", "cargo test --test rule_hook"),
        ("fix the latest bug", "make lint"),
        ("run the tests", "FOO=1 npm test"),
        ("push it", "git -C . push"),
    ];
    for (prompt, command) in allowed {
        let out = hook(prompt, command);
        assert!(!out.contains("deny"), "{command}: {out}");
    }
    println!("--- 11 hook calls in {} ms", started.elapsed().as_millis());
}
