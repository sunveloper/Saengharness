//! Live smoke S11.266 (docs/smoke-checks.md, docs/orchestrator.md#guard-engine, ROADMAP M2):
//! the real `saengharness harness run --headless --json --agent orchestrator` binary in a real temp
//! git repo against a local scripted provider. A `str_replace` on the committed `src/lib.rs` is
//! refused by the pre-call file guard: exit 5, the file byte-identical, one
//! `orchestrator/violations.jsonl` line, the `policy_violation` event on stdout. A second run that
//! writes `docs/notes.md` exits 0 and the file exists.
//! Run: `cargo test --test all smoke_orchestrator_guard:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::json;

use crate::smoke_harness_background::{call, scripted_provider, tool_result};

const LIB: &str = "pub fn one() -> u8 {\n    1\n}\n";

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=smoke",
            "-c",
            "user.email=smoke@example.invalid",
        ])
        .args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn orchestrator_run(
    base: &str,
    repo: &Path,
    sessions: &Path,
    prompt: &str,
) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "main",
        ])
        .arg("--session-dir")
        .arg(sessions)
        .arg("--cwd")
        .arg(repo)
        .args([
            "--agent",
            "orchestrator",
            "--model",
            "scripted-model",
            "--read-allow-all",
            "--prompt",
            prompt,
        ])
        .envs(bot::harness::profile_env(base, Some("x"), None))
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .env_remove("SAENGHARNESS_AGENT_PROFILES")
        .env_remove("SAENGHARNESS_UNLOCKED_TOOLS")
        .env_remove("SAENGHARNESS_POLICY_SCOPE")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
#[ignore = "live: real saengharness binary + git in a temp repo; run with --ignored"]
fn an_orchestrator_source_edit_exits_5_and_a_docs_write_lands() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let sessions = tmp.path().join("session");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(repo.join("src/lib.rs"), LIB).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "src/lib.rs"]);
    git(&repo, &["commit", "-q", "-m", "lib"]);

    // Run 1: the orchestrator edits source.
    let edit =
        json!({"path": "src/lib.rs", "replacements": [{"oldString": "1", "newString": "2"}]});
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("c1", "str_replace", edit)]}),
        json!({"content": "should never be asked"}),
    ]);
    let out = orchestrator_run(&base, &repo, &sessions, "change one() to return 2");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert_eq!(out.status.code(), Some(5), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("error: policy violation: str_replace on src/lib.rs (class: source)"),
        "{stderr}"
    );
    assert_eq!(
        std::fs::read(repo.join("src/lib.rs")).unwrap(),
        LIB.as_bytes()
    );
    let event = stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find(|e| e["type"] == "policy_violation")
        .unwrap_or_else(|| panic!("no policy_violation event: {stdout}"));
    assert_eq!(
        event,
        json!({"type": "policy_violation", "role": "orchestrator", "tool": "str_replace",
               "paths": ["src/lib.rs"], "classes": ["source"], "layer": 2, "strike": 1,
               "restored": false, "quarantined": false})
    );
    let lines = std::fs::read_to_string(sessions.join("orchestrator/violations.jsonl")).unwrap();
    assert_eq!(lines.lines().count(), 1, "{lines}");
    assert!(lines.contains(r#""restored":false"#), "{lines}");
    assert_eq!(
        bodies.lock().unwrap().len(),
        1,
        "the turn must stop at the violation"
    );
    let saved = std::fs::read_to_string(sessions.join("main.json")).unwrap();
    assert!(saved.contains("POLICY VIOLATION"), "{saved}");
    // Scaffold seams (docs/orchestrator.md#seams): the warning's parts read the same as in M2.
    for part in [
        "Detected by: pre-call file guard. State: nothing was written.",
        "Do instead: delegate. For new work: agent {agent: \\\"coder\\\"",
    ] {
        assert!(saved.contains(part), "{part} in {saved}");
    }
    // The turn stopped, so the refused call's result is only in the saved session.
    assert!(
        saved.contains("Nothing was written (strike 1). [guard: file_write]"),
        "{saved}"
    );
    let run1_ms = started.elapsed().as_millis();

    // Run 2 (fresh session): the orchestrator writes a doc.
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("c2", "write_file", json!({"path": "docs/notes.md", "content": "# notes\n"}))]}),
        json!({"content": "GUARD-DOCS-OK"}),
    ]);
    std::fs::remove_file(sessions.join("main.json")).unwrap();
    let out = orchestrator_run(&base, &repo, &sessions, "write the notes");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("docs/notes.md")).unwrap(),
        "# notes\n"
    );
    assert!(stdout.contains("GUARD-DOCS-OK"), "{stdout}");
    let result = tool_result(&bodies.lock().unwrap(), "c2");
    assert!(!result.to_string().contains("POLICY_VIOLATION"), "{result}");
    // Still one line: the allowed write is no strike.
    let lines = std::fs::read_to_string(sessions.join("orchestrator/violations.jsonl")).unwrap();
    assert_eq!(lines.lines().count(), 1);
    eprintln!(
        "smoke_orchestrator_guard: refused run {run1_ms} ms, both runs {} ms",
        started.elapsed().as_millis()
    );
}
