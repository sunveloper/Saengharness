//! Live smoke S11.178 (docs/smoke-checks.md, docs/harness.md#sub-agents): the real
//! `saengharness harness run` binary in a real git repo on `main`, against a local scripted provider.
//! The parent's bare `agent` call is refused with the worktree fix and leaves no agent folder;
//! its call with `cwd` = a real worktree on a work branch spawns a real child harness there, and
//! that child's `write_file` into the parent's tree comes back `[BLOCKED_PARENT_TREE]` while its
//! write into its own worktree lands; a `read_only` child in the parent's tree gets no edit tools.
//! Requests arrive in order because a foreground child blocks the parent.
//! Run: `cargo test --test all smoke_harness_worktree_guard:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::{Value, json};

use crate::smoke_harness_background::{call, scripted_provider, tool_result};

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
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
}

fn tool_names(body: &Value) -> Vec<String> {
    body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["function"]["name"].as_str().map(str::to_string))
        .collect()
}

/// `saengharness harness run --json` of a parent turn rooted in `repo`, session under `session`.
fn parent_run(base: &str, repo: &Path, session: &Path, prompt: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_saengharness"))
        .args([
            "harness",
            "run",
            "--headless",
            "--json",
            "--session-id",
            "lead",
            "--session-dir",
            &session.to_string_lossy(),
            "--cwd",
            &repo.to_string_lossy(),
            "--model",
            "scripted-model",
            "--read-allow-all",
            "--prompt",
            prompt,
        ])
        .envs(bot::harness::profile_env(base, Some("x"), None))
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .env_remove("SAENGHARNESS_AGENT_PROFILES")
        .env_remove("SAENGHARNESS_AGENT_PARENT_TREE")
        .env_remove("SAENGHARNESS_UNLOCKED_TOOLS")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
#[ignore = "live: real saengharness binary, a real git repo + worktree, a child harness; run with --ignored"]
fn a_sub_agent_is_refused_in_the_parents_tree_and_cannot_write_there_from_its_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "a.txt"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let wt = tmp.path().join("wt").join("2026-11-16-150000");
    std::fs::create_dir_all(wt.parent().unwrap()).unwrap();
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            &wt.to_string_lossy(),
            "-b",
            "2026-11-16-150000",
            "HEAD",
        ],
    );
    let repo = repo.canonicalize().unwrap();
    let wt = wt.canonicalize().unwrap();
    let session = tmp.path().join("session");
    std::fs::create_dir_all(&session).unwrap();
    let parent_file = repo.join("a.txt");
    let wt_str = wt.to_string_lossy().into_owned();
    let parent_file_str = parent_file.to_string_lossy().into_owned();

    let (base, bodies) = scripted_provider(vec![
        // 1. The parent's bare call: refused, no child runs.
        json!({"tool_calls": [call("p1", "agent", json!({"description": "edit a", "prompt": "edit", "name": "w1"}))]}),
        // 2. The parent names its own tree as cwd: refused too.
        json!({"tool_calls": [call("p2", "agent", json!({"description": "edit a", "prompt": "edit", "name": "w1", "cwd": repo.to_string_lossy()}))]}),
        // 3. The parent gives the worktree: a real child runs there (requests 4-6 are its).
        json!({"tool_calls": [call("p3", "agent", json!({"description": "edit a", "prompt": "edit the files", "name": "w1", "cwd": wt_str}))]}),
        // 4. (child) write into the parent's tree by absolute path: blocked.
        json!({"tool_calls": [call("c1", "write_file", json!({"path": parent_file_str, "content": "from child\n"}))]}),
        // 5. (child) write into its own worktree: lands.
        json!({"tool_calls": [call("c2", "write_file", json!({"path": "b.txt", "content": "own\n"}))]}),
        // 6. (child) a command rooted in the parent tree: not run; then its answer.
        json!({"tool_calls": [call("c3", "run_terminal_command", json!({"command": "echo x > ran", "cwd": repo.to_string_lossy(), "timeout_seconds": 20}))]}),
        json!({"content": "CHILD-DONE"}),
        // 7. The parent's read-only child in the parent's tree: allowed, no edit tools (request 8).
        json!({"tool_calls": [call("p4", "agent", json!({"description": "review", "prompt": "review", "name": "r1", "read_only": true}))]}),
        json!({"content": "REVIEW-DONE"}),
        json!({"content": "GUARD-OK"}),
    ]);
    let started = Instant::now();
    let out = parent_run(&base, &repo, &session, "use sub-agents");
    let ms = started.elapsed().as_millis();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("GUARD-OK"), "{stdout}");

    let bodies = bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 10, "{bodies:#?}");

    // Layer 1: the refusals name the fix and leave no folder behind.
    let r1 = tool_result(&bodies, "p1");
    let r1_text = r1.to_string();
    assert!(r1_text.contains("Refused"), "{r1}");
    assert!(r1_text.contains("git worktree add"), "{r1}");
    assert!(r1_text.contains("read_only"), "{r1}");
    let r2 = tool_result(&bodies, "p2").to_string();
    assert!(r2.contains("same working tree"), "{r2}");
    // The refused `w1` left no folder, so the third call could create it.
    let spawned = tool_result(&bodies, "p3");
    assert_eq!(spawned["status"], "completed", "{spawned}");
    assert_eq!(spawned["result"], "CHILD-DONE", "{spawned}");

    // Layer 2: the child (requests 4-7: bodies[3..7]) ran in the worktree with the parent tree
    // in its env; its write into the parent tree was blocked, its own write landed, its command
    // in the parent tree did not run.
    let blocked = tool_result(&bodies, "c1");
    assert!(
        blocked["errorMessage"]
            .as_str()
            .is_some_and(|e| e.starts_with("[BLOCKED_PARENT_TREE]")),
        "{blocked}"
    );
    assert_eq!(
        std::fs::read_to_string(&parent_file).unwrap(),
        "a\n",
        "the parent's file changed"
    );
    let own = tool_result(&bodies, "c2");
    assert_eq!(own["message"], "Created file successfully.", "{own}");
    assert_eq!(std::fs::read_to_string(wt.join("b.txt")).unwrap(), "own\n");
    let cmd = tool_result(&bodies, "c3");
    assert!(
        cmd["message"]
            .as_str()
            .is_some_and(|m| m.contains("[BLOCKED_PARENT_TREE]")),
        "{cmd}"
    );
    assert!(!repo.join("ran").exists(), "the denied command ran");
    // The child had the edit tools (it is a writing child in its own worktree).
    let child_tools = tool_names(&bodies[3]);
    assert!(
        child_tools.iter().any(|n| n == "write_file"),
        "{child_tools:?}"
    );
    assert!(
        !child_tools.iter().any(|n| n == "agent"),
        "no nesting: {child_tools:?}"
    );
    // The child's meta remembers its worktree for `send_message`.
    let meta: Value = serde_json::from_str(
        &std::fs::read_to_string(session.join("agents").join("w1").join("agent.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(meta["cwd"], wt_str, "{meta}");
    assert_eq!(
        Path::new(meta["parent_tree"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        repo,
        "{meta}"
    );

    // The read-only child (request 9: bodies[8]) ran in the parent's tree without edit tools.
    let review = tool_result(&bodies, "p4");
    assert_eq!(review["result"], "REVIEW-DONE", "{review}");
    let ro_tools = tool_names(&bodies[8]);
    assert!(
        !ro_tools
            .iter()
            .any(|n| n == "write_file" || n == "str_replace"),
        "{ro_tools:?}"
    );
    assert!(ro_tools.iter().any(|n| n == "read_files"), "{ro_tools:?}");
    let ro_meta: Value = serde_json::from_str(
        &std::fs::read_to_string(session.join("agents").join("r1").join("agent.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(ro_meta["read_only"], true, "{ro_meta}");
    assert!(ro_meta.get("cwd").is_none(), "{ro_meta}");

    // The parent's tree is untouched: no new files, nothing modified.
    let status = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&status.stdout).trim(),
        "",
        "the parent's tree changed"
    );
    println!(
        "worktree guard: 2 refusals, 1 worktree child (1 blocked write, 1 own write, 1 blocked command), 1 read-only child: {ms} ms"
    );
}
