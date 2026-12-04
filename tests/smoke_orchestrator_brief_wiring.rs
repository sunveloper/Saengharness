//! Live smoke S11.277 (docs/smoke-checks.md, docs/orchestrator.md#brief-and-report, ROADMAP
//! M6 phase 2, TODO.md O.M6): the real `saengharness harness run --headless --json --agent
//! orchestrator` binary against a local scripted provider, in a real temp git repo. `agent`
//! without a brief to a coder is refused; a coder child (own worktree, brief W1 `src/**`) runs a
//! real command (result shows `evidenceId` E1), writes `src/x.rs` and cites E1 plus a planted E9:
//! the attestation appended to its result verifies E1 and flags E9 FABRICATED. A reviewer child
//! (read-only, persona `design_critic`) passes with E1. A second coder (`coder-2`, brief W2
//! `tests/**`) writes `src/evil.rs` through the shell, outside its scope: restored, its turn
//! stops, and the orchestrator reads `status: policy_violation`. The Notebook ends with W1
//! `reviewed`, coder-2 `violated`.
//! Run: `cargo test --test all smoke_orchestrator_brief_wiring:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::{Value, json};

use crate::smoke_harness_background::{call, scripted_provider, tool_result};

pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=smoke",
            "-c",
            "user.email=smoke@example.invalid",
        ])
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

fn orchestrator_run(base: &str, repo: &Path, session: &Path) -> std::process::Output {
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
        .arg(session)
        .arg("--cwd")
        .arg(repo)
        .args([
            "--agent",
            "orchestrator",
            "--model",
            "scripted-model",
            "--prompt",
            "ship W1",
        ])
        .envs(bot::harness::profile_env(base, Some("x"), None))
        .env_remove("SAENGHARNESS_AGENT_DEPTH")
        .env_remove("SAENGHARNESS_AGENT_PROFILES")
        .env_remove("SAENGHARNESS_AGENT_DEFAULT_PROFILE")
        .env_remove("SAENGHARNESS_UNLOCKED_TOOLS")
        .env_remove("SAENGHARNESS_POLICY_SCOPE")
        .env_remove("SAENGHARNESS_BRIEF_SPECIALTY")
        .env_remove("SAENGHARNESS_BRIEF_PERSONA")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Several tool calls in one step: each needs its own stream `index` (`call` sets 0 = one call).
pub(crate) fn calls(list: Vec<Value>) -> Value {
    let list: Vec<Value> = list
        .into_iter()
        .enumerate()
        .map(|(i, mut c)| {
            c["index"] = json!(i);
            c
        })
        .collect();
    json!({ "tool_calls": list })
}

pub(crate) fn report(v: Value) -> String {
    format!("## Report\nDone.\nSAENGHARNESS_REPORT {v}")
}

#[test]
#[ignore = "live: real saengharness binary, real coder + reviewer child harnesses, real git; run with --ignored"]
fn a_briefed_coder_and_reviewer_are_attested_and_a_scope_violation_stops_the_child() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let session = tmp.path().join("session");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    git(&repo, &["init", "-q", "-b", "feat"]);
    std::fs::write(repo.join("src/lib.rs"), "pub fn one() -> u8 {\n    1\n}\n").unwrap();
    std::fs::write(repo.join("README.md"), "# smoke\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "base"]);
    let wt = tmp.path().join("wt-coder");
    let wt2 = tmp.path().join("wt-coder2");
    for (dir, branch) in [(&wt, "coder-1"), (&wt2, "coder-2")] {
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                &dir.to_string_lossy(),
                "-b",
                branch,
                "HEAD",
            ],
        );
    }
    let w1 = json!({"work_item": "W1", "kind": "new", "specialty": "backend",
        "goal": "Add src/x.rs with parse().", "files": {"read": ["src/lib.rs"], "write": ["src/**"]},
        "acceptance": [{"id": "A1", "criterion": "x.rs exists", "verify": "git status --short"}],
        "report": {"required": ["added", "evidence"]}});
    let review = json!({"work_item": "W1", "kind": "review", "persona": "design_critic",
        "goal": "Review src/x.rs.", "report": {"required": ["verdict"]}});
    let w2 = json!({"work_item": "W2", "kind": "new", "goal": "Add a test.",
        "files": {"write": ["tests/**"]},
        "acceptance": [{"id": "A1", "criterion": "a test", "verify": "git status --short"}],
        "report": {"required": ["added"]}});
    let coder_report = report(
        json!({"work_item": "W1", "status": "done", "added": ["src/x.rs"],
        "evidence": ["E1", "E9"], "acceptance": [{"id": "A1", "met": true, "evidence": ["E1"]}]}),
    );
    let review_report = report(
        json!({"work_item": "W1", "status": "done", "verdict": "pass",
        "evidence": ["E1"]}),
    );
    let (base, bodies) = scripted_provider(vec![
        // 1: a free prompt to a role child and a base3 child (M7a: no role guard) are refused
        // by the brief guard.
        calls(vec![
            call(
                "a0",
                "agent",
                json!({"description": "free", "prompt": "Write src/x.rs",
                "name": "coder-0", "agent": "coder", "cwd": wt.to_string_lossy()}),
            ),
            call(
                "b0",
                "agent",
                json!({"description": "base", "prompt": "Write src/x.rs",
                "name": "base-0", "cwd": wt.to_string_lossy()}),
            ),
        ]),
        // 2: the coder with its brief; 3-4: the coder child's own turn.
        json!({"tool_calls": [call("a1", "agent", json!({"description": "W1", "brief": w1,
            "name": "coder-1", "agent": "coder", "cwd": wt.to_string_lossy()}))]}),
        calls(vec![
            call(
                "c1",
                "run_terminal_command",
                json!({"command": "git status --short"}),
            ),
            call(
                "c2",
                "write_file",
                json!({"path": "src/x.rs", "content": "pub fn parse() -> bool {\n    true\n}\n"}),
            ),
        ]),
        json!({"content": coder_report}),
        // 5: the reviewer; 6-7: its turn.
        json!({"tool_calls": [call("r1", "agent", json!({"description": "review W1", "brief": review,
            "name": "reviewer-1", "agent": "reviewer", "read_only": true}))]}),
        json!({"tool_calls": [call("v1", "run_terminal_command", json!({"command": "git status --short"}))]}),
        json!({"content": review_report}),
        // 8: coder-2 (W2 tests/**); 9: its shell write outside the scope, then a call never run.
        json!({"tool_calls": [call("a2", "agent", json!({"description": "W2", "brief": w2,
            "name": "coder-2", "agent": "coder", "cwd": wt2.to_string_lossy()}))]}),
        calls(vec![
            call(
                "d1",
                "run_terminal_command",
                json!({"command": "printf evil > src/evil.rs"}),
            ),
            call(
                "d2",
                "run_terminal_command",
                json!({"command": "printf ok > tests/ok.rs"}),
            ),
        ]),
        // 10: the orchestrator's final answer.
        json!({"content": "ORCH-DONE"}),
    ]);
    let out = orchestrator_run(&base, &repo, &session);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(stdout.contains("ORCH-DONE"), "{stdout}");
    let seen = bodies.lock().unwrap().clone();
    assert_eq!(seen.len(), 10, "{seen:#?}");

    // The free prompt: refused, nothing started.
    let a0 = tool_result(&seen, "a0").to_string();
    assert!(
        a0.contains("[BLOCKED] brief") && a0.contains("[guard: brief]"),
        "{a0}"
    );
    // Both tags the run shows are registered guards (O.R3 pairing: rule <-> GUARDS row).
    for id in [common::policy::GUARD_BRIEF, common::policy::GUARD_REPORT] {
        assert!(common::policy::guard(id).is_some(), "{id}");
    }
    assert!(!session.join("agents/coder-0").exists());
    let b0 = tool_result(&seen, "b0").to_string();
    assert!(
        b0.contains("[BLOCKED] brief") && b0.contains("browser"),
        "{b0}"
    );
    assert!(!session.join("agents/base-0").exists());

    // The coder's prompt is the rendered brief, its specialty overlay in its system prompt.
    let coder_req = seen[2].to_string();
    assert!(
        coder_req.contains("# Brief W1"),
        "coder prompt: {coder_req}"
    );
    assert!(
        coder_req.contains("specialty-backend"),
        "no specialty overlay"
    );
    let c1 = tool_result(&seen, "c1");
    assert_eq!(c1["evidenceId"], "E1", "{c1}");
    let a1 = tool_result(&seen, "a1");
    let att = a1["attestation"].as_str().unwrap_or_else(|| panic!("{a1}"));
    // One mismatch (the planted E9); `parse` changed (codegraph) but unlisted is an info line.
    for part in [
        "attestation W1/R1",
        "+1 files, 0 modified, 0 deleted",
        "E1 `git status --short` exit 0 (verified)",
        "E9 cited but not issued (FABRICATED)",
        "symbols not in report (info):",
        "mismatches: 1",
        "[guard: report]",
    ] {
        assert!(att.contains(part), "{part:?} not in:\n{att}");
    }
    let c2 = tool_result(&seen, "c2");
    assert_eq!(
        std::fs::read_to_string(wt.join("src/x.rs")).ok().as_deref(),
        Some("pub fn parse() -> bool {\n    true\n}\n"),
        "write_file: {c2}"
    );

    // The reviewer: persona in its prompt, E1 verified, verdict pass.
    assert!(seen[5].to_string().contains("# Reviewer persona"));
    let r1 = tool_result(&seen, "r1");
    let ratt = r1["attestation"].as_str().unwrap_or_else(|| panic!("{r1}"));
    assert!(
        ratt.contains("verdict pass") && ratt.contains("mismatches: 0"),
        "{ratt}"
    );

    // coder-2: the out-of-scope shell write is restored and its turn stops (no next request:
    // its tool results are in its saved session only).
    let state = harness::session::load(&harness::session::file_path(
        &session.join("agents/coder-2"),
        "main",
    ))
    .unwrap()
    .unwrap();
    let result = |id: &str| {
        state
            .messages
            .iter()
            .find_map(|m| match m {
                common::llm::Message::Tool {
                    tool_call_id,
                    content,
                } if tool_call_id == id => Some(content.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no {id}: {:#?}", state.messages))
    };
    let d1 = result("d1");
    assert!(
        d1.contains("POLICY_VIOLATION") && d1.contains("write scope"),
        "{d1}"
    );
    assert!(result("d2").contains("not run"), "{}", result("d2"));
    assert!(!wt2.join("src/evil.rs").exists());
    assert!(!wt2.join("tests/ok.rs").exists());
    let a2 = tool_result(&seen, "a2");
    assert_eq!(a2["status"], "policy_violation", "{a2}");
    assert_eq!(a2["paths"], json!(["src/evil.rs"]), "{a2}");
    assert_eq!(a2["restored"], true, "{a2}");

    let nb: Value = serde_json::from_str(
        &std::fs::read_to_string(session.join("orchestrator/notebook.json")).unwrap(),
    )
    .unwrap();
    let item = |id: &str| {
        nb["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == id)
            .cloned()
    };
    let agent = |n: &str| {
        nb["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["name"] == n)
            .cloned()
    };
    let w1 = item("W1").unwrap();
    assert_eq!(w1["status"], "reviewed", "{nb}");
    assert_eq!(w1["last_report"]["mismatches"], 1, "{nb}");
    assert_eq!(agent("coder-2").unwrap()["status"], "violated", "{nb}");
    // The parent is read per session dir (M7a `set_parent_for`): the orchestrator's own session
    // records its children, and the refused base3 call left no row.
    assert_eq!(agent("coder-1").unwrap()["role"], "coder", "{nb}");
    assert!(agent("base-0").is_none(), "{nb}");
    let brief_json: Value = serde_json::from_str(
        &std::fs::read_to_string(session.join("agents/coder-1/brief.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(brief_json["base"], git(&wt, &["rev-parse", "HEAD"]));
    eprintln!(
        "smoke_orchestrator_brief_wiring: {} ms",
        started.elapsed().as_millis()
    );
}
