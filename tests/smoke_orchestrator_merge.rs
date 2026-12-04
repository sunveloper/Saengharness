//! Live smoke S11.280 (docs/smoke-checks.md, docs/orchestrator.md#merge-and-handover,
//! docs/orchestrator.md#the-14-step-scenario, TODO.md O.M7 7d): the whole orchestrator loop on
//! a real temp git repo
//! with a planted defect. Steps 1-5 run through the bot's own phase functions and gate store
//! (owner message -> `intake`, design gate -> `design`, revise stays, approve -> `implementing` +
//! `base_sha`; S11.279 covers the same moves over real Discord). Steps 6-14 run in one real
//! `saengharness harness run --agent orchestrator` on a scripted provider: coder-1 (own worktree,
//! brief W1) commits `add()` with a planted bug; reviewer-1 fails it with a defect; a revision
//! to a fresh agent is refused, the revision to coder-1 (same session) commits the fix; the
//! re-review passes with verified evidence; `merge_branch` before the accept is refused
//! `[guard: merge]`; accept; `merge_branch` makes a real --no-ff merge commit on the
//! orchestrator's branch; `handover` without a drift review is refused; the drift reviewer
//! (`kind: drift`, persona `codebase_details` added by the system) passes; `handover` writes the
//! record. After the turn the bot's `on_turn_end` closes the task: `handover` -> `idle`, files
//! archived. The orchestrator's own turn-end tree diff does not restore the merged source file.
//!
//! Unverified: a real model (the provider is scripted); Discord (S11.279 drives the gate card).
//! Run: `cargo test --test all smoke_orchestrator_merge:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Instant;

use bot::gate::GateStore;
use bot::orchestrator::phase;
use bot::session::SessionStore;
use serde_json::{Value, json};

use crate::smoke_harness_background::{call, scripted_provider, tool_result};
use crate::smoke_orchestrator_brief_wiring::{calls, git, report};

const CH: u64 = 7801;
const KEY: &str = "github.com/sunveloper/smoke-merge";
const BUGGY: &str = "pub fn add(a: u8, b: u8) -> u8 {\n    a - b\n}\n";
const FIXED: &str = "pub fn add(a: u8, b: u8) -> u8 {\n    a + b\n}\n";

fn orchestrator_run(base: &str, cwd: &Path, session: &Path) -> std::process::Output {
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
        .arg(cwd)
        .args([
            "--agent",
            "orchestrator",
            "--model",
            "scripted-model",
            "--prompt",
            "approve",
        ])
        .envs(bot::harness::profile_env(base, Some("x"), None))
        .env(harness::tools::merge::MERGE_MAIN_ENV, "auto")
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

fn commit_cmd(file: &str, msg: &str) -> Value {
    json!({"command": format!("git add {file} && git -c user.name=smoke -c user.email=smoke@example.invalid commit -qm \"{msg}\" && git status --short")})
}

#[test]
#[ignore = "live: real saengharness binary, real coder + reviewer child harnesses, real git merge; run with --ignored"]
fn the_fourteen_step_scenario_merges_a_fixed_defect_and_closes_the_task() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(repo.join("docs/designs")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    // The harness's own git calls (merge_branch) read the repo config, not `-c` flags.
    git(&repo, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("src/lib.rs"), "pub mod math;\n").unwrap();
    std::fs::write(repo.join("src/math.rs"), "").unwrap();
    std::fs::write(
        repo.join("docs/designs/add.md"),
        "# add\n\n## Design\n`math::add(a, b)` returns a + b.\n",
    )
    .unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "base"]);
    // The orchestrator works on its own branch in its own worktree (the thread checkout).
    let orch = tmp.path().join("wt-orch");
    let wt = tmp.path().join("wt-coder-1");
    for (dir, branch) in [(&orch, "orch"), (&wt, "coder-1")] {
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

    // Steps 1-5: the bot side (owner message, design gate, revise, approve).
    let db = || common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let sessions = Arc::new(SessionStore::new(tmp.path(), "anvil", db()));
    let gates = GateStore::new(db());
    phase::attach(&gates, sessions.clone());
    sessions.save_pending_repo(CH, &orch.to_string_lossy());
    let session = sessions.dir(CH);
    std::fs::create_dir_all(&session).unwrap();
    assert_eq!(
        phase::on_owner_turn(&session, "add math::add"),
        Some(phase::Phase::Intake)
    );
    let line = format!(
        "{} {{\"question\": \"approve design docs/designs/add.md?\", \"options\": [\"approve\", \"revise: <what>\"], \"resume_when\": \"approve starts the implementation\", \"kind\": \"orchestrator_design\"}}",
        bot::gate::MARKER
    );
    let (_, gate) = gates.apply_markers(&line, KEY, CH);
    phase::on_design_gate(&session, &gate.unwrap().question);
    gates.resume_prompt_for_reply(KEY, CH, "revise: name the overflow case");
    assert_eq!(phase::state(&session).unwrap().phase, "design");
    let (_, gate) = gates.apply_markers(&line, KEY, CH);
    phase::on_design_gate(&session, &gate.unwrap().question);
    gates.resume_prompt_for_reply(KEY, CH, "approve");
    let task = phase::state(&session).unwrap();
    let base_sha = git(&orch, &["rev-parse", "HEAD"]);
    assert_eq!(
        (
            task.phase.as_str(),
            task.design_doc.as_str(),
            task.base_sha.as_str()
        ),
        ("implementing", "docs/designs/add.md", base_sha.as_str())
    );

    // Steps 6-14: one orchestrator turn on the real harness binary.
    let w1 = json!({"work_item": "W1", "kind": "new", "goal": "Add math::add(a, b) returning a + b; commit it.",
        "files": {"read": ["docs/designs/add.md"], "write": ["src/**"]},
        "acceptance": [{"id": "A1", "criterion": "add is committed", "verify": "git status --short"}],
        "report": {"required": ["modified", "evidence"]}});
    let review = json!({"work_item": "W1", "kind": "review", "goal": "Review math::add against docs/designs/add.md.",
        "report": {"required": ["verdict", "evidence"]}});
    let defect = json!({"id": "D1", "where": "src/math.rs:2", "what": "add subtracts: a - b", "evidence": "E1"});
    let revision = json!({"work_item": "W1", "kind": "revision", "goal": "Fix D1 and commit.",
        "files": {"write": ["src/**"]},
        "acceptance": [{"id": "A1", "criterion": "add returns a + b", "verify": "git status --short"}],
        "revision": {"of_report": "R1", "defects": [defect]},
        "report": {"required": ["modified", "evidence"]}});
    let re_review = json!({"work_item": "W1", "kind": "re_review", "goal": "Re-check D1.",
        "report": {"required": ["verdict", "evidence"]}});
    let drift = json!({"work_item": "DRIFT", "kind": "drift", "goal": "Compare the merged code with the approved design.",
        "report": {"required": ["verdict", "evidence"]}});
    let modified = |e: &str| {
        report(json!({"work_item": "W1", "status": "done",
            "modified": [{"path": "src/math.rs", "lines": "1-3"}], "symbols": ["add"],
            "evidence": [e], "acceptance": [{"id": "A1", "met": true, "evidence": [e]}]}))
    };
    let verdict = |item: &str, v: &str, e: &str, defects: Value| {
        report(
            json!({"work_item": item, "status": "done", "verdict": v, "evidence": [e], "defects": defects}),
        )
    };
    let (base, bodies) = scripted_provider(vec![
        // 6: coder-1 with brief W1 in its own worktree.
        json!({"tool_calls": [call("a1", "agent", json!({"description": "W1", "brief": w1,
            "name": "coder-1", "agent": "coder", "cwd": wt.to_string_lossy()}))]}),
        // 7: coder-1 writes the planted bug, commits (E1), reports.
        calls(vec![
            call(
                "c1",
                "write_file",
                json!({"path": "src/math.rs", "content": BUGGY}),
            ),
            call(
                "c2",
                "run_terminal_command",
                commit_cmd("src/math.rs", "add"),
            ),
        ]),
        json!({"content": modified("E1")}),
        // 8-9: reviewer-1 on coder-1's tree; it fails W1 with D1.
        json!({"tool_calls": [call("r1", "agent", json!({"description": "review W1", "brief": review,
            "name": "reviewer-1", "agent": "reviewer", "read_only": true, "cwd": wt.to_string_lossy()}))]}),
        json!({"tool_calls": [call("v1", "run_terminal_command", json!({"command": "git show HEAD:src/math.rs"}))]}),
        json!({"content": verdict("W1", "fail", "E1", json!([defect]))}),
        // 10: a revision to a fresh agent is refused; the one to coder-1 runs (same session).
        calls(vec![
            call(
                "a2",
                "agent",
                json!({"description": "fix W1", "brief": revision,
                "name": "coder-9", "agent": "coder", "cwd": wt.to_string_lossy()}),
            ),
            call(
                "s1",
                "send_message",
                json!({"to": "coder-1", "brief": revision}),
            ),
        ]),
        // 11: coder-1 fixes and commits (E2), reports.
        calls(vec![
            call(
                "c3",
                "write_file",
                json!({"path": "src/math.rs", "content": FIXED}),
            ),
            call(
                "c4",
                "run_terminal_command",
                commit_cmd("src/math.rs", "fix add"),
            ),
        ]),
        json!({"content": modified("E2")}),
        // 12-13: re_review to reviewer-1; it passes with its new evidence E2.
        json!({"tool_calls": [call("s2", "send_message", json!({"to": "reviewer-1", "brief": re_review}))]}),
        json!({"tool_calls": [call("v2", "run_terminal_command", json!({"command": "git show HEAD:src/math.rs"}))]}),
        json!({"content": verdict("W1", "pass", "E2", json!([]))}),
        // 14: merge before the accept is refused; accept; merge; handover before the drift
        // review is refused; the drift reviewer passes; handover.
        json!({"tool_calls": [call("m0", "merge_branch", json!({"agent": "coder-1"}))]}),
        json!({"tool_calls": [call("n1", "notebook", json!({"action": "verdict", "item": "W1", "verdict": "accept"}))]}),
        json!({"tool_calls": [call("m1", "merge_branch", json!({"agent": "coder-1"}))]}),
        json!({"tool_calls": [call("h0", "notebook", json!({"action": "handover"}))]}),
        json!({"tool_calls": [call("d1", "agent", json!({"description": "drift", "brief": drift,
            "name": "reviewer-2", "agent": "reviewer", "read_only": true}))]}),
        json!({"tool_calls": [call("v3", "run_terminal_command", json!({"command": format!("git diff {base_sha}..HEAD --stat")}))]}),
        json!({"content": verdict("DRIFT", "pass", "E1", json!([]))}),
        json!({"tool_calls": [call("h1", "notebook", json!({"action": "handover"}))]}),
        json!({"content": "ORCH-HANDOVER"}),
    ]);
    let out = orchestrator_run(&base, &orch, &session);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(stdout.contains("ORCH-HANDOVER"), "{stdout}");
    let seen = bodies.lock().unwrap().clone();
    // One request per scripted step: 21 (the last answers ORCH-HANDOVER).
    assert_eq!(seen.len(), 21, "{seen:#?}");

    // 6-7: the coder's report is attested against its real commit.
    let a1 = tool_result(&seen, "a1");
    let att = a1["attestation"].as_str().unwrap_or_else(|| panic!("{a1}"));
    assert!(att.contains("attestation W1/R1"), "{att}");
    assert!(att.contains("mismatches: 0"), "{att}");
    // 8-9: the failed review.
    let r1 = tool_result(&seen, "r1");
    let ratt = r1["attestation"].as_str().unwrap_or_else(|| panic!("{r1}"));
    assert!(ratt.contains("verdict fail"), "{ratt}");
    // 10: the fresh agent is refused, the same session takes the revision.
    let a2 = tool_result(&seen, "a2").to_string();
    assert!(
        a2.contains("goes to its owner \\\"coder-1\\\"") && a2.contains("[guard: brief]"),
        "{a2}"
    );
    assert!(!session.join("agents/coder-9").exists());
    let s1 = tool_result(&seen, "s1");
    let satt = s1["attestation"].as_str().unwrap_or_else(|| panic!("{s1}"));
    assert!(satt.contains("attestation W1/R2"), "{satt}");
    // 12-13: the re-review passes on verified evidence.
    let s2 = tool_result(&seen, "s2");
    let ratt2 = s2["attestation"].as_str().unwrap_or_else(|| panic!("{s2}"));
    assert!(
        ratt2.contains("verdict pass") && ratt2.contains("mismatches: 0"),
        "{ratt2}"
    );
    // 14: the merge gate, the merge, the drift gate, the drift persona, the handover.
    let m0 = tool_result(&seen, "m0").to_string();
    assert!(
        m0.contains("W1 is reviewed") && m0.contains("[guard: merge]"),
        "{m0}"
    );
    let m1 = tool_result(&seen, "m1");
    assert_eq!(m1["merged"], true, "{m1}");
    assert_eq!(m1["into"], "orch", "{m1}");
    assert_eq!(m1["files"], json!(["src/math.rs"]), "{m1}");
    let parents = git(&orch, &["rev-list", "--parents", "-n", "1", "HEAD"]);
    assert_eq!(parents.split(' ').count(), 3, "a merge commit: {parents}");
    // The orchestrator's own turn-end tree diff left the merged source file alone.
    assert_eq!(
        std::fs::read_to_string(orch.join("src/math.rs")).unwrap(),
        FIXED
    );
    assert_eq!(git(&orch, &["status", "--porcelain"]), "");
    assert_eq!(
        git(&repo, &["rev-list", "--count", "main"]),
        "1",
        "main untouched"
    );
    let h0 = tool_result(&seen, "h0").to_string();
    assert!(
        h0.contains("no passed drift review of docs/designs/add.md")
            && h0.contains("[guard: merge]"),
        "{h0}"
    );
    let drift_req = seen
        .iter()
        .find(|b| b.to_string().contains("# Brief DRIFT"))
        .expect("the drift reviewer's request")
        .to_string();
    for part in [
        "# Reviewer persona",
        "Design doc (approved): docs/designs/add.md",
        &format!("git diff {base_sha}..HEAD"),
    ] {
        assert!(drift_req.contains(part), "{part:?} not in the drift brief");
    }
    let h1 = tool_result(&seen, "h1");
    assert_eq!(h1["handover"], true, "{h1}");
    assert_eq!(h1["drift"], "pass", "{h1}");
    let record = common::orchestrator_turn::read_handover(&session).expect("handover.json");
    assert_eq!(record.items, ["W1 merged", "DRIFT reviewed"]);
    assert_eq!(record.head, git(&orch, &["rev-parse", "HEAD"]));
    assert_eq!(record.base_sha, base_sha);

    // After the turn: the bot closes the task.
    let closed = phase::on_turn_end(&session).expect("closed");
    assert_eq!(closed.title, "add math::add");
    assert_eq!(phase::state(&session).unwrap().phase, "idle");
    let history: Vec<String> = std::fs::read_dir(session.join("orchestrator/history"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    for label in ["-handover.json", "-notebook.json", "-turn.json"] {
        assert!(
            history.iter().any(|n| n.ends_with(label)),
            "{label}: {history:?}"
        );
    }
    // Every task file (`orchestrator_turn::task_files`) left `orchestrator/`; none reads back.
    for (file, _) in common::orchestrator_turn::task_files(&session) {
        assert!(!file.exists(), "{file:?} archived");
    }
    assert_eq!(common::orchestrator_turn::read_handover(&session), None);
    eprintln!(
        "S11.280 ok: 14 steps, merge {}, {:.1} s",
        &record.head[..7],
        started.elapsed().as_secs_f64()
    );
}

/// S11.287 (W1 2026-11-27, docs/designs/orchestrator-merge-main.md D1/D4): a task on a repo
/// checked out on `main` gets its own integration worktree; the real orchestrator harness runs
/// there and hands over (`branch` named, `main` = `owner`); the empty branch is removed at close.
#[test]
#[ignore = "live: real saengharness binary, real git worktree; run with --ignored"]
fn an_orchestrator_task_on_main_runs_in_its_own_worktree_and_an_empty_one_is_removed() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "base"]);
    let session = tmp.path().join("session");
    std::fs::create_dir_all(&session).unwrap();
    let root = tmp.path().join("repo-wt");
    assert_eq!(
        phase::on_owner_turn_in(&session, "what does a.txt hold?", Some(&repo)),
        Some(phase::Phase::Intake)
    );
    let task = phase::state(&session).unwrap();
    let work = std::path::PathBuf::from(&task.work_dir);
    assert_eq!(work, root.join(&task.work_branch));
    assert_eq!(git(&work, &["branch", "--show-current"]), task.work_branch);
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main");

    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("h1", "notebook", json!({"action": "handover"}))]}),
        json!({"content": "ORCH-HANDOVER"}),
    ]);
    let out = orchestrator_run(&base, &work, &session);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let seen = bodies.lock().unwrap().clone();
    let h1 = tool_result(&seen, "h1");
    assert_eq!(h1["handover"], true, "{h1}");
    assert_eq!(h1["branch"], task.work_branch, "{h1}");
    assert_eq!(h1["main"], "owner", "{h1}");
    let record = common::orchestrator_turn::read_handover(&session).expect("handover.json");
    assert_eq!(
        (record.branch.as_str(), record.main.as_str()),
        (task.work_branch.as_str(), "owner")
    );

    // Close: no commit of its own and a clean tree, so the branch and its worktree go.
    assert!(phase::on_turn_end(&session).is_some());
    assert!(!work.exists(), "worktree removed");
    assert_eq!(git(&repo, &["branch", "--list", &task.work_branch]), "");
    eprintln!(
        "S11.287 ok: worktree {}, {:.1} s",
        task.work_branch,
        started.elapsed().as_secs_f64()
    );
}

/// S11.289: `merge_main` in `auto` mode on the real harness binary lands the task's integration
/// branch in a temp `main` with a --no-ff merge commit, removes its worktree and branch, and
/// the handover that follows reads `main = merged`.
#[test]
#[ignore = "live: real saengharness binary, real git worktree and merge; run with --ignored"]
fn merge_main_in_auto_mode_lands_a_no_ff_merge_on_main() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "base"]);
    let session = tmp.path().join("session");
    std::fs::create_dir_all(&session).unwrap();
    phase::on_owner_turn_in(&session, "add b.txt", Some(&repo));
    let task = phase::state(&session).unwrap();
    let work = std::path::PathBuf::from(&task.work_dir);
    // The integration branch has work of its own; main moved meanwhile (catch-up merge).
    std::fs::write(work.join("b.txt"), "b\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-qm", "work"]);
    std::fs::write(repo.join("c.txt"), "c\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "main moved"]);

    let (base, bodies) = scripted_provider(vec![
        json!({"tool_calls": [call("m1", "merge_main", json!({}))]}),
        json!({"tool_calls": [call("h1", "notebook", json!({"action": "handover"}))]}),
        json!({"content": "ORCH-MERGED"}),
    ]);
    let out = orchestrator_run(&base, &work, &session);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    let seen = bodies.lock().unwrap().clone();
    let m1 = tool_result(&seen, "m1");
    assert_eq!(m1["merged"], true, "{m1}");
    assert_eq!(m1["branch"], task.work_branch, "{m1}");
    let h1 = tool_result(&seen, "h1");
    assert_eq!(h1["main"], "merged", "{h1}");
    // main: a --no-ff merge commit (two parents) holding both lines of work.
    let parents = git(&repo, &["rev-list", "--parents", "-n", "1", "main"]);
    assert_eq!(parents.split(' ').count(), 3, "{parents}");
    assert_eq!(std::fs::read_to_string(repo.join("b.txt")).unwrap(), "b\n");
    assert!(repo.join("c.txt").is_file());
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main");
    assert_eq!(git(&repo, &["branch", "--list", &task.work_branch]), "");
    assert!(!work.exists(), "worktree removed");
    let record = common::orchestrator_turn::read_handover(&session).expect("handover.json");
    assert_eq!(record.main, "merged");
    assert!(phase::on_turn_end(&session).is_some());
    assert_eq!(phase::state(&session).unwrap().phase, "idle");
    eprintln!(
        "S11.289 ok: {} merged, {:.1} s",
        task.work_branch,
        started.elapsed().as_secs_f64()
    );
}
