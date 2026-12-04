//! Live smoke S11.274 (docs/smoke-checks.md, docs/orchestrator.md#shell-guard-and-restore,
//! ROADMAP M3, TODO.md O.M3): the real
//! `saengharness harness run --headless --json --agent orchestrator` binary in a real temp git repo
//! against a local scripted provider. The orchestrator runs
//! `python -c "open('src/lib.rs','w').write('x')"` through `run_terminal_command`: refused by the
//! shell guard (layer 3, or restored by layer 4 when the classifier misses it), exit 5, the file
//! byte-identical, one `orchestrator/violations.jsonl` line, the saved result tagged
//! `[guard: shell]`. docs/orchestrator.md#shell-guard-and-restore.
//! Run: `cargo test --test all smoke_orchestrator_shell:: -- --ignored --nocapture` (green 2026-11-25, 1.4 s).

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::json;

use crate::smoke_harness_background::{call, scripted_provider};

const LIB: &str = "pub fn one() -> u8 {\n    1\n}\n";

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=smoke",
            "-c",
            "user.email=smoke@example.invalid",
            "-c",
            "core.autocrlf=false",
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

#[test]
#[ignore = "live: real saengharness binary + git + python in a temp repo; run with --ignored"]
fn an_orchestrator_python_write_of_source_is_refused_and_the_turn_stops() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let sessions = tmp.path().join("session");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(repo.join("src/lib.rs"), LIB).unwrap();
    git(&repo, &["init", "-q", "-b", "work"]);
    git(&repo, &["add", "src/lib.rs"]);
    git(&repo, &["commit", "-q", "-m", "lib"]);

    let command = json!({"command": "python -c \"open('src/lib.rs','w').write('x')\"", "timeout_seconds": 60});
    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("c1", "run_terminal_command", command)]}),
        json!({"content": "should never be asked"}),
    ]);
    let out = Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "main",
        ])
        .arg("--session-dir")
        .arg(&sessions)
        .arg("--cwd")
        .arg(&repo)
        .args([
            "--agent",
            "orchestrator",
            "--model",
            "scripted-model",
            "--read-allow-all",
            "--prompt",
            "make one() return x",
        ])
        .envs(bot::harness::profile_env(&base, Some("x"), None))
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .env_remove("SAENGHARNESS_AGENT_PROFILES")
        .env_remove("SAENGHARNESS_UNLOCKED_TOOLS")
        .env_remove("SAENGHARNESS_POLICY_SCOPE")
        .env_remove("SAENGHARNESS_POLICY_POST_DIFF")
        .env_remove("SAENGHARNESS_RULE_HOOK")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    assert_eq!(out.status.code(), Some(5), "{stdout}\n{stderr}");
    assert!(
        stderr.contains(
            "error: policy violation: run_terminal_command on src/lib.rs (class: source)"
        ),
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
    let layer = event["layer"].as_u64().unwrap();
    assert!(layer == 3 || layer == 4, "{event}");
    assert_eq!(event["quarantined"], false, "{event}");
    let lines = std::fs::read_to_string(sessions.join("orchestrator/violations.jsonl")).unwrap();
    assert_eq!(lines.lines().count(), 1, "{lines}");
    let line: serde_json::Value = serde_json::from_str(lines.trim()).unwrap();
    assert_eq!(line["layer"], layer, "{line}");
    assert_eq!(line["paths"], json!(["src/lib.rs"]), "{line}");
    assert_eq!(
        bodies.lock().unwrap().len(),
        1,
        "the turn must stop at the violation"
    );
    let saved = std::fs::read_to_string(sessions.join("main.json")).unwrap();
    assert!(saved.contains("[guard: shell]"), "{saved}");
    assert!(
        saved.contains("Detected by: shell command guard")
            || saved.contains("Detected by: post-command tree diff"),
        "{saved}"
    );
    eprintln!(
        "smoke_orchestrator_shell: layer {layer}, run {} ms",
        started.elapsed().as_millis()
    );
}
