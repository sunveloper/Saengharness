//! Brief wiring (ROADMAP M6 phase 2, TODO.md O.M6): an orchestrator's role child takes a
//! `brief` (refusals start nothing and carry `[guard: brief]`), a recorded brief renders the
//! child's prompt, binds the Notebook item and sets the child's scope/specialty/persona env, a
//! child's command result shows its system evidence id, the child's end attests its report into
//! the Notebook and the agent result (`[guard: report]`), a violation reads `policy_violation`.
//! The seams take the parent id explicitly (the process-global parent would race other tests).
//! docs/orchestrator.md#brief-and-report.

use std::path::{Path, PathBuf};

use harness::brief::{self, REPORT_MARKER};
use harness::session::{self, Output, RunState};
use harness::tools::agents::{self, parse_agent};
use harness::tools::background::{AgentTask, Registry};
use harness::tools::notebook::{self, Spawn};
use harness::tools::terminal::RunTerminalCommand;
use harness::tools::{Tool, ToolCtx, ToolError};
use serde_json::{Value, json};

const ORCH: &str = "orchestrator";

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

/// `tmp/session` (the orchestrator's) and `tmp/wt` (a git tree on `coder-1`, `src/lib.rs`).
struct Rig {
    _tmp: tempfile::TempDir,
    session: PathBuf,
    tree: PathBuf,
}

impl Rig {
    fn child(&self, name: &str) -> PathBuf {
        agents::agents_dir(&self.session).join(name)
    }
}

fn rig() -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let session = tmp.path().join("session");
    let tree = tmp.path().join("wt");
    std::fs::create_dir_all(tree.join("src")).unwrap();
    std::fs::create_dir_all(&session).unwrap();
    git(&tree, &["init", "-q", "-b", "coder-1"]);
    std::fs::write(tree.join("src/lib.rs"), "pub fn one() -> u8 {\n    1\n}\n").unwrap();
    git(&tree, &["add", "-A"]);
    git(&tree, &["commit", "-qm", "base"]);
    Rig {
        _tmp: tmp,
        session,
        tree,
    }
}

fn coder_brief() -> Value {
    json!({
        "work_item": "W1", "kind": "new", "specialty": "backend",
        "goal": "Add a parser for the x format.",
        "files": {"read": ["src/lib.rs"], "write": ["src/**"]},
        "acceptance": [{"id": "A1", "criterion": "x parses", "verify": "git status --short"}],
        "report": {"required": ["added", "evidence"]}
    })
}

fn review_brief() -> Value {
    json!({"work_item": "W1", "kind": "review", "persona": "design_critic",
           "goal": "Review the x parser.", "report": {"required": ["verdict"]}})
}

fn spawn(name: &str, role: &str) -> Spawn {
    Spawn {
        name: name.into(),
        role: role.into(),
        ..Spawn::default()
    }
}

fn refusal(out: Result<Option<brief::Brief>, String>) -> String {
    let text = out.expect_err("refused");
    let v: Value = serde_json::from_str(&text).unwrap_or_else(|_| panic!("not json: {text}"));
    v["errorMessage"].as_str().unwrap().to_owned()
}

#[test]
fn an_orchestrator_role_child_takes_a_brief_and_a_refused_one_starts_nothing() {
    let r = rig();
    let s = &r.session;
    // The orchestrator's role child: a free prompt is refused and names the schema.
    let why = refusal(agents::check_brief(s, &r.tree, ORCH, None, "coder", None));
    for w in ["brief", "work_item", "files", "[guard: brief]"] {
        assert!(why.contains(w), "{w:?} not in {why}");
    }
    // Other callers keep the free prompt; the orchestrator's browser child too.
    assert_eq!(
        agents::check_brief(s, &r.tree, "base3", None, "coder", None),
        Ok(None)
    );
    assert_eq!(
        agents::check_brief(s, &r.tree, "base3", None, "base3", None),
        Ok(None)
    );
    assert_eq!(
        agents::check_brief(s, &r.tree, ORCH, None, "browser", None),
        Ok(None)
    );
    // M7a: the orchestrator delegates to a role or browser only. A base3 child (or another
    // orchestrator) would run with no role guard, the default `agent` of an orchestrator call.
    for other in ["base3", ORCH] {
        let why = refusal(agents::check_brief(s, &r.tree, ORCH, None, other, None));
        for w in [
            "scout, coder, reviewer, writer",
            "browser",
            "[guard: brief]",
        ] {
            assert!(why.contains(w), "{other}: {w:?} not in {why}");
        }
        let why = refusal(agents::check_brief(
            s,
            &r.tree,
            ORCH,
            None,
            other,
            Some(&coder_brief()),
        ));
        assert!(why.contains("[guard: brief]"), "{other}: {why}");
    }
    // A brief needs a role child.
    let why = refusal(agents::check_brief(
        s,
        &r.tree,
        ORCH,
        None,
        "browser",
        Some(&coder_brief()),
    ));
    assert!(why.contains("role child"), "{why}");
    // A bad shape names its field; the tag says which guard refused.
    let mut bad = coder_brief();
    bad["kind"] = json!("review");
    let why = refusal(agents::check_brief(
        s,
        &r.tree,
        ORCH,
        None,
        "coder",
        Some(&bad),
    ));
    assert!(
        why.contains("brief.kind") && why.ends_with("[guard: brief]"),
        "{why}"
    );
    let ok = agents::check_brief(s, &r.tree, ORCH, None, "coder", Some(&coder_brief()))
        .unwrap()
        .expect("a brief");
    assert_eq!(ok.work_item, "W1");
    // Once coder-1 owns W1 (src/**), an overlapping W2 is refused by the lease.
    notebook::on_spawn(s, ORCH, &spawn("coder-1", "coder"));
    agents::record_brief(s, ORCH, "coder-1", "coder", &ok, &r.tree);
    let mut w2 = coder_brief();
    w2["work_item"] = json!("W2");
    let why = refusal(agents::check_brief(
        s,
        &r.tree,
        ORCH,
        None,
        "coder",
        Some(&w2),
    ));
    assert!(
        why.contains("overlaps W1")
            && why.contains("narrow the active item's scope (notebook plan)")
            && why.ends_with("[guard: brief]"),
        "{why}"
    );
    // send_message: a revision goes to the owner only.
    let mut revision = coder_brief();
    revision["kind"] = json!("revision");
    revision["revision"] = json!({"of_report": "R1", "defects": [
        {"id": "D1", "where": "src/x.rs:1", "what": "panics", "evidence": "E1"}]});
    let why = refusal(agents::check_brief(
        s,
        &r.tree,
        ORCH,
        None,
        "coder",
        Some(&revision),
    ));
    assert!(why.contains("coder-1"), "{why}");
    agents::check_brief(s, &r.tree, ORCH, Some("coder-1"), "coder", Some(&revision))
        .unwrap()
        .expect("the owner takes its revision");
}

/// Design role-guidebook D5: a brief whose write scope holds a path the role cannot write is
/// refused before spawn, naming the authorized role; a docs scope and an unjudged glob pass.
#[test]
fn a_brief_scope_the_role_cannot_write_is_refused_with_the_authorized_role() {
    let r = rig();
    let writer = |write: Value| {
        json!({"work_item": "D1", "kind": "new", "goal": "Document x.",
               "files": {"read": [], "write": write},
               "acceptance": [{"id": "A1", "criterion": "x", "verify": "git status"}],
               "report": {"required": []}})
    };
    let check = |write: Value| {
        agents::check_brief(
            &r.session,
            &r.tree,
            ORCH,
            None,
            "writer",
            Some(&writer(write)),
        )
    };
    for write in [json!(["docs/x.md", "src/x.rs"]), json!(["src/**/*.rs"])] {
        let why = refusal(check(write.clone()));
        for w in [
            "(class: source)",
            "writer role cannot write",
            "Nothing was started",
            "authorized: [coder]",
            "next: delegate.",
            "[guard: brief]",
        ] {
            assert!(why.contains(w), "{write}: {w:?} not in {why}");
        }
    }
    // RG.7: a dir glob is judged by an extensionless probe in its literal base dir.
    for write in [json!(["src/**"]), json!(["crates/**"]), json!(["src/**/*"])] {
        let why = refusal(check(write.clone()));
        for w in [
            "(class: unknown)",
            "writer role cannot write",
            "[guard: brief]",
        ] {
            assert!(why.contains(w), "{write}: {w:?} not in {why}");
        }
    }
    let ok = [
        json!(["docs/x.md", "docs/**/*.md"]),
        json!(["docs/**"]),
        json!(["docs/*"]),
        json!(["**"]),
        json!(["crates/*/src/**"]),
    ];
    for write in ok {
        check(write.clone())
            .unwrap_or_else(|e| panic!("{write}: {e}"))
            .expect("a brief");
    }
}

#[test]
fn agent_args_take_a_brief_in_place_of_the_prompt() {
    let args = parse_agent(&json!({"description": "d", "brief": coder_brief(), "agent": "coder"}))
        .unwrap();
    assert_eq!(args.brief, Some(coder_brief()));
    assert_eq!(args.prompt, "");
    let Err(ToolError::Invalid(msg)) = parse_agent(&json!({"description": "d"})) else {
        panic!("neither accepted");
    };
    assert!(msg.contains("prompt") && msg.contains("brief"), "{msg}");
    let Err(ToolError::Invalid(msg)) =
        parse_agent(&json!({"description": "d", "prompt": "p", "brief": coder_brief()}))
    else {
        panic!("both accepted");
    };
    assert!(msg.contains("not both"), "{msg}");
    let Err(ToolError::Invalid(msg)) =
        parse_agent(&json!({"description": "d", "brief": "W1: do it"}))
    else {
        panic!("a string brief accepted");
    };
    assert!(msg.contains("brief"), "{msg}");
}

#[test]
fn a_recorded_brief_renders_binds_the_item_and_sets_the_child_env() {
    use common::policy::SCOPE_ENV;
    use harness::prompt::{PERSONA_ENV, SPECIALTY_ENV};
    let r = rig();
    let s = &r.session;
    notebook::on_spawn(s, ORCH, &spawn("coder-1", "coder"));
    let b = brief::parse(&coder_brief(), "coder").unwrap();
    let run = agents::record_brief(s, ORCH, "coder-1", "coder", &b, &r.tree);
    assert!(
        run.prompt.starts_with("# Brief W1 — coder (new)"),
        "{}",
        run.prompt
    );
    assert!(
        run.env
            .contains(&(SCOPE_ENV.to_string(), r#"{"write":["src/**"]}"#.to_string())),
        "{:?}",
        run.env
    );
    assert!(
        run.env
            .contains(&(SPECIALTY_ENV.to_string(), "backend".to_string()))
    );
    assert!(!run.env.iter().any(|(k, _)| k == PERSONA_ENV));
    let head = git(&r.tree, &["rev-parse", "HEAD"]);
    assert_eq!(
        (
            run.record.base.as_str(),
            run.record.seq,
            run.record.role.as_str()
        ),
        (head.as_str(), 1, "coder")
    );
    assert_eq!(run.record.tree, r.tree.to_string_lossy());
    let saved: brief::BriefRecord = serde_json::from_str(
        &std::fs::read_to_string(r.child("coder-1").join(brief::BRIEF_FILE)).unwrap(),
    )
    .unwrap();
    assert_eq!(saved, run.record);
    let nb = notebook::load(s);
    let w1 = nb.items.iter().find(|i| i.id == "W1").unwrap();
    assert_eq!(
        (w1.owner_agent.as_str(), w1.scope.write.clone()),
        ("coder-1", vec!["src/**".to_string()])
    );
    // A revision of the same item with no attested report yet keeps the base, counts the
    // revision, numbers the report (after a report it diffs from that report's HEAD, below).
    std::fs::write(r.tree.join("src/x.rs"), "pub fn x() {}\n").unwrap();
    git(&r.tree, &["add", "-A"]);
    git(&r.tree, &["commit", "-qm", "x"]);
    let mut v = coder_brief();
    v["kind"] = json!("revision");
    v["revision"] = json!({"of_report": "R1", "defects": [
        {"id": "D1", "where": "src/x.rs:1", "what": "empty", "evidence": "E1"}]});
    let rev = brief::parse(&v, "coder").unwrap();
    let run2 = agents::record_brief(s, ORCH, "coder-1", "coder", &rev, &r.tree);
    assert!(
        run2.prompt.starts_with("# Brief W1 — coder (revision 1)"),
        "{}",
        run2.prompt
    );
    assert_eq!(
        (run2.record.base.as_str(), run2.record.seq),
        (head.as_str(), 2)
    );
    // A reviewer's persona reaches its env; no files.write = no scope env.
    let review = brief::parse(&review_brief(), "reviewer").unwrap();
    let env = agents::brief_env(&review);
    assert_eq!(
        env,
        vec![(PERSONA_ENV.to_string(), "design_critic".to_string())]
    );
}

/// A revision's attestation diffs from the previous report's HEAD: round 1's files and
/// symbols are absent, a report listing only round 2's changes is clean.
#[test]
fn a_revision_is_attested_against_the_previous_reports_head() {
    let r = rig();
    let s = &r.session;
    notebook::on_spawn(s, ORCH, &spawn("coder-1", "coder"));
    let coder = r.child("coder-1");
    let round = |brief_json: Value, file: &str, sym: &str| {
        let b = brief::parse(&brief_json, "coder").unwrap();
        let run = agents::record_brief(s, ORCH, "coder-1", "coder", &b, &r.tree);
        std::fs::write(r.tree.join(file), format!("pub fn {sym}() {{}}\n")).unwrap();
        git(&r.tree, &["add", "-A"]);
        git(&r.tree, &["commit", "-qm", sym]);
        let e = brief::issue_evidence(&coder, "git status --short", "wt", Some(0), 4, "");
        let text = report(
            json!({"work_item": "W1", "status": "done", "added": [file], "symbols": [sym],
            "evidence": [e.id], "acceptance": [{"id": "A1", "met": true, "evidence": [e.id]}]}),
        );
        let block = brief::child_end(
            &run.record,
            "coder-1",
            &coder,
            Some(s),
            &Output::Text { text },
        )
        .expect("an attestation");
        (run, block)
    };
    let (run1, block1) = round(coder_brief(), "src/x.rs", "parse");
    assert!(block1.contains("mismatches: 0"), "{block1}");
    let head1 = git(&r.tree, &["rev-parse", "HEAD"]);
    let saved = brief::read_record(&coder).unwrap();
    assert_eq!(
        (saved.report_head.as_str(), saved.base.as_str()),
        (head1.as_str(), run1.record.base.as_str())
    );
    let mut v = coder_brief();
    v["kind"] = json!("revision");
    v["revision"] = json!({"of_report": "R1", "defects": [
        {"id": "D1", "where": "src/x.rs:1", "what": "empty", "evidence": "E1"}]});
    let (run2, block2) = round(v, "src/y.rs", "more");
    for part in [
        "attestation W1/R2",
        "+1 files, 0 modified, 0 deleted",
        "mismatches: 0",
    ] {
        assert!(block2.contains(part), "{part:?} not in:\n{block2}");
    }
    assert!(
        !block2.contains("src/x.rs") && !block2.contains("parse"),
        "{block2}"
    );
    assert_eq!(
        (run2.record.base.as_str(), run2.record.seq),
        (head1.as_str(), 2)
    );
}

fn child_ctx(session_dir: &Path, cwd: &Path) -> ToolCtx {
    ToolCtx {
        cwd: cwd.to_path_buf(),
        session_dir: session_dir.to_path_buf(),
        read_allow: Vec::new(),
        read_allow_all: true,
    }
}

#[tokio::test]
async fn a_childs_command_result_shows_its_evidence_id() {
    let r = rig();
    let child = r.child("coder-1");
    std::fs::create_dir_all(&child).unwrap();
    let ctx = child_ctx(&child, &r.tree);
    for (n, word) in [(1, "first"), (2, "second")] {
        let out = RunTerminalCommand
            .call(json!({"command": format!("echo {word}")}), &ctx)
            .await
            .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["evidenceId"], format!("E{n}"), "{out}");
        assert_eq!(v["exitCode"], 0, "{out}");
        // The id comes last: the command's own keys keep their order.
        assert!(
            out.ends_with(&format!("\"evidenceId\":\"E{n}\"}}")),
            "{out}"
        );
    }
    let records = brief::read_evidence(&child);
    assert_eq!(records.len(), 2);
    assert_eq!(records[1].command, "echo second");
    assert!(records[1].stdout_tail.contains("second"), "{records:?}");
    assert_eq!(records[1].exit, Some(0));
    // A failing command still gets its id with its exit code.
    let out = RunTerminalCommand
        .call(json!({"command": "exit 3"}), &ctx)
        .await
        .unwrap();
    assert!(out.contains("\"evidenceId\":\"E3\""), "{out}");
    assert_eq!(brief::read_evidence(&child)[2].exit, Some(3));
    // A top-level session (not under agents/) gets no id.
    let out = RunTerminalCommand
        .call(
            json!({"command": "echo top"}),
            &child_ctx(&r.session, &r.tree),
        )
        .await
        .unwrap();
    assert!(!out.contains("evidenceId"), "{out}");
    assert!(!r.session.join(brief::EVIDENCE_FILE).exists());
}

fn report(v: Value) -> String {
    format!("## Report — W1\nStatus: done\n{REPORT_MARKER} {v}")
}

#[test]
fn the_childs_end_attests_its_report_into_the_notebook() {
    let r = rig();
    let s = &r.session;
    for (name, role) in [("coder-1", "coder"), ("reviewer-1", "reviewer")] {
        notebook::on_spawn(s, ORCH, &spawn(name, role));
    }
    let b = brief::parse(&coder_brief(), "coder").unwrap();
    let run = agents::record_brief(s, ORCH, "coder-1", "coder", &b, &r.tree);
    // The coder adds src/x.rs, runs one command (E1) and cites E1 plus a planted E9.
    std::fs::write(
        r.tree.join("src/x.rs"),
        "pub fn parse() -> bool {\n    true\n}\n",
    )
    .unwrap();
    let coder = r.child("coder-1");
    brief::issue_evidence(
        &coder,
        "git status --short",
        "wt",
        Some(0),
        4,
        "?? src/x.rs",
    );
    let text = report(
        json!({"work_item": "W1", "status": "done", "added": ["src/x.rs"],
        "symbols": ["x::parse"], "evidence": ["E1", "E9"],
        "acceptance": [{"id": "A1", "met": true, "evidence": ["E1"]}]}),
    );
    let block = brief::child_end(
        &run.record,
        "coder-1",
        &coder,
        Some(s),
        &Output::Text { text },
    )
    .expect("an attestation");
    for part in [
        "attestation W1/R1: status done",
        "+1 files, 0 modified, 0 deleted",
        "E1 exit 0 `git status --short`",
        "E9 cited but not issued (FABRICATED)",
        "mismatches: 1",
        "[guard: report]",
    ] {
        assert!(block.contains(part), "{part:?} not in:\n{block}");
    }
    let nb = notebook::load(s);
    let w1 = nb.items.iter().find(|i| i.id == "W1").unwrap();
    let last = w1.last_report.clone().expect("last_report");
    assert_eq!(
        (
            w1.status.as_str(),
            last.id.as_str(),
            last.mismatches,
            last.verified_evidence
        ),
        ("reported", "R1", 1, 1)
    );
    // The reviewer's clean pass marks the item reviewed (accept no longer needs an override).
    let review = brief::parse(&review_brief(), "reviewer").unwrap();
    let rrun = agents::record_brief(s, ORCH, "reviewer-1", "reviewer", &review, &r.tree);
    let reviewer = r.child("reviewer-1");
    brief::issue_evidence(
        &reviewer,
        "git diff --stat",
        "wt",
        Some(0),
        4,
        "src/x.rs | 3 +++",
    );
    let text = report(
        json!({"work_item": "W1", "status": "done", "verdict": "pass",
        "evidence": ["E1"]}),
    );
    let block = brief::child_end(
        &rrun.record,
        "reviewer-1",
        &reviewer,
        Some(s),
        &Output::Text { text },
    )
    .unwrap();
    assert!(
        block.contains("verdict pass") && block.contains("mismatches: 0"),
        "{block}"
    );
    let nb = notebook::load(s);
    assert_eq!(
        nb.items.iter().find(|i| i.id == "W1").unwrap().status,
        "reviewed"
    );
    // No notebook (a base3 parent): the block is still built, nothing is recorded.
    let other = tempfile::tempdir().unwrap();
    let block = brief::child_end(
        &run.record,
        "coder-1",
        &coder,
        None,
        &Output::Text {
            text: "no report line".into(),
        },
    )
    .unwrap();
    assert!(block.contains("no report"), "{block}");
    assert!(!notebook::file(other.path()).exists());
    // An error output is not attested.
    assert_eq!(
        brief::child_end(
            &run.record,
            "coder-1",
            &coder,
            Some(s),
            &Output::Error {
                message: "boom".into()
            }
        ),
        None
    );
}

fn violation_line(child: &Path, strike: u32) {
    let file = harness::policy_guard::violations_file(child);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let line = json!({"ts": "t", "role": "coder", "agent": "coder", "layer": 2,
        "tool": "write_file", "input": "{}", "paths": ["docs/evil.md"], "classes": ["docs"],
        "restored": false, "quarantined": false, "strike": strike});
    let mut text = std::fs::read_to_string(&file).unwrap_or_default();
    text.push_str(&format!("{line}\n"));
    std::fs::write(file, text).unwrap();
}

#[test]
fn a_child_violation_marks_it_violated_and_is_not_attested() {
    let r = rig();
    let s = &r.session;
    notebook::on_spawn(s, ORCH, &spawn("coder-1", "coder"));
    let b = brief::parse(&coder_brief(), "coder").unwrap();
    let run = agents::record_brief(s, ORCH, "coder-1", "coder", &b, &r.tree);
    let coder = r.child("coder-1");
    violation_line(&coder, 1);
    let out = Output::PolicyViolation {
        message: "write_file on docs/evil.md (class: docs): outside the write scope (strike 1)"
            .into(),
    };
    assert_eq!(
        brief::child_end(&run.record, "coder-1", &coder, Some(s), &out),
        None
    );
    let nb = notebook::load(s);
    let row = nb.agents.iter().find(|a| a.name == "coder-1").unwrap();
    assert_eq!((row.status.as_str(), row.strikes), ("violated", 1));
    let last = harness::policy_guard::last_violation(&coder).unwrap();
    assert_eq!(last["strike"], 1);
}

/// The registry attests once at the child's exit and every report from the task carries it; a
/// child that ended in a violation reads `policy_violation` with the violation's fields.
#[tokio::test]
async fn an_agent_task_report_carries_the_attestation_or_the_violation() {
    let r = rig();
    let s = &r.session;
    notebook::on_spawn(s, ORCH, &spawn("coder-1", "coder"));
    let b = brief::parse(&coder_brief(), "coder").unwrap();
    let run = agents::record_brief(s, ORCH, "coder-1", "coder", &b, &r.tree);
    let coder = r.child("coder-1");
    let later = chrono::Utc::now().timestamp_millis() + 60_000;
    let save = |output: Output| {
        session::save(
            &session::file_path(&coder, "main"),
            &RunState {
                messages: Vec::new(),
                output,
                system: String::new(),
                ended_at: Some(later),
            },
        )
        .unwrap();
    };
    let exit0 = || {
        let mut c = if cfg!(windows) {
            let mut c = tokio::process::Command::new("cmd");
            c.args(["/c", "exit 0"]);
            c
        } else {
            let mut c = tokio::process::Command::new("sh");
            c.args(["-c", "exit 0"]);
            c
        };
        c.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let task = |record: Option<brief::BriefRecord>| AgentTask {
        name: "coder-1".into(),
        session_file: session::file_path(&coder, "main"),
        events_file: coder.join(agents::EVENTS_FILE),
        notebook: Some(s.clone()),
        brief: record,
    };
    save(Output::Text {
        text: report(json!({"work_item": "W1", "status": "done", "evidence": ["E7"]})),
    });
    let registry = Registry::default();
    let id = registry.adopt(
        "agent coder-1",
        exit0(),
        Some(task(Some(run.record.clone()))),
    );
    // Ids carry a per-process token: bg-<t>-<n>, so ids of different turns never collide.
    let parts: Vec<&str> = id.split('-').collect();
    assert!(
        parts.len() == 3 && parts[0] == "bg" && parts[2] == "1",
        "{id}"
    );
    let first = registry
        .output(&id, std::time::Duration::from_secs(30))
        .await
        .unwrap();
    let v: Value = serde_json::from_str(&first).unwrap();
    assert_eq!(v["status"], "completed", "{first}");
    let att = v["attestation"]
        .as_str()
        .unwrap_or_else(|| panic!("{first}"));
    assert!(
        att.contains("E7 cited but not issued (FABRICATED)"),
        "{att}"
    );
    // Read again: the same block, attested once (one report event in the notebook).
    let again = registry
        .output(&id, std::time::Duration::ZERO)
        .await
        .unwrap();
    assert_eq!(again, first);
    let reports = notebook::load(s)
        .events
        .iter()
        .filter(|e| e.kind == "report" && e.item == "W1")
        .count();
    assert_eq!(reports, 1);
    // No brief on the task: no attestation key.
    let id = registry.adopt("agent coder-1", exit0(), Some(task(None)));
    let plain = registry
        .output(&id, std::time::Duration::from_secs(30))
        .await
        .unwrap();
    assert!(!plain.contains("attestation"), "{plain}");
    // A violation: status policy_violation with the child's violation fields.
    violation_line(&coder, 1);
    save(Output::PolicyViolation {
        message: "write_file on docs/evil.md (class: docs): outside the write scope (strike 1)"
            .into(),
    });
    let id = registry.adopt("agent coder-1", exit0(), Some(task(Some(run.record))));
    let out = registry
        .output(&id, std::time::Duration::from_secs(30))
        .await
        .unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["status"], "policy_violation", "{out}");
    assert_eq!(
        (
            v["paths"].clone(),
            v["classes"].clone(),
            v["restored"].clone(),
            v["strike"].clone()
        ),
        (
            json!(["docs/evil.md"]),
            json!(["docs"]),
            json!(false),
            json!(1)
        ),
        "{out}"
    );
    assert!(
        v["error"]
            .as_str()
            .unwrap()
            .contains("outside the write scope")
    );
    let nb = notebook::load(s);
    let row = nb.agents.iter().find(|a| a.name == "coder-1").unwrap();
    assert_eq!((row.status.as_str(), row.strikes), ("violated", 1));
}

#[test]
fn a_role_childs_prompt_carries_its_briefs_specialty_and_persona() {
    use harness::prompt::{Child, build_for_child};
    let tmp = tempfile::tempdir().unwrap();
    let with = |specialty: Option<&str>, persona: Option<&str>| Child {
        rules_file: None,
        specialty: specialty.map(str::to_owned),
        persona: persona.map(str::to_owned),
    };
    let coder = build_for_child(
        tmp.path(),
        None,
        "m",
        "coder",
        Some(&with(Some("backend"), None)),
    );
    assert!(
        coder.contains("Skill `specialty-backend` is active. This brief's specialty"),
        "coder prompt lacks the specialty overlay"
    );
    let reviewer = build_for_child(
        tmp.path(),
        None,
        "m",
        "reviewer",
        Some(&with(None, Some("design_critic"))),
    );
    assert!(reviewer.contains("# Reviewer persona"));
    // base3 is not a role: no overlay.
    let base3 = build_for_child(
        tmp.path(),
        None,
        "m",
        "base3",
        Some(&with(Some("backend"), None)),
    );
    assert!(!base3.contains("specialty-backend"));
}

/// A cargo tree: workspace `crates/*`; `x` has one aggregated target `all` (autotests off), `y`
/// autotests on with `tests/smoke.rs`.
fn cargo_tree(root: &Path) {
    let w = |rel: &str, text: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    w(
        "Cargo.toml",
        "[workspace]
members = [\"crates/*\"]
",
    );
    w(
        "crates/x/Cargo.toml",
        "[package]
name = \"x\"
autotests = false

[[test]]
name = \"all\"
path = \"tests/all.rs\"
",
    );
    w(
        "crates/y/Cargo.toml",
        "[package]
name = \"y\"
",
    );
    w("crates/y/tests/smoke.rs", "");
}

fn verify_brief(verify: &str) -> Value {
    let mut b = coder_brief();
    b["acceptance"] = json!([{"id": "A1", "criterion": "c", "verify": verify}]);
    b
}

#[test]
fn a_verify_naming_a_cargo_test_target_the_tree_lacks_is_refused() {
    let r = rig();
    let s = &r.session;
    let cargo = r._tmp.path().join("cargo-tree");
    cargo_tree(&cargo);
    let check = |tree: &Path, parent: &str, to: Option<&str>, verify: &str| {
        agents::check_brief(s, tree, parent, to, "coder", Some(&verify_brief(verify)))
    };
    let ok = |verify: &str| {
        check(&cargo, ORCH, None, verify).unwrap_or_else(|e| panic!("{verify}: {e}"));
    };
    let why = refusal(check(&cargo, ORCH, None, "cargo test -p x --test commands"));
    for w in ["commands", "its test targets: all", "[guard: brief]", "A1"] {
        assert!(why.contains(w), "{w:?} not in {why}");
    }
    assert!(why.len() < 600, "{why}");
    refusal(check(&cargo, ORCH, None, "cargo test -p x --test smoke"));
    refusal(check(&cargo, ORCH, None, "cargo test -p=x --test=nope"));
    refusal(check(&cargo, ORCH, None, "cargo test --test nope"));
    refusal(check(
        &cargo,
        ORCH,
        None,
        "FOO=1 env cargo +nightly t --package x --test nope && true",
    ));
    refusal(check(
        &cargo,
        ORCH,
        None,
        "\"$HOME/.cargo/bin/cargo.exe\" test -p x --test nope",
    ));
    ok("cargo test -p x --test all foo::");
    ok("cargo test -p x -- --test nope");
    ok("cargo test --test smoke");
    ok("cargo test -p y --test smoke");
    ok("echo cargo test --test nope");
    ok("cd crates/x && cargo test --test all");
    ok("cargo test -p x");
    // No root Cargo.toml: not a cargo repo, nothing judged.
    assert!(check(&r.tree, ORCH, None, "cargo test --test nope").is_ok());
    // A non-orchestrator parent is not checked.
    assert!(check(&cargo, "base3", None, "cargo test --test nope").is_ok());
    // send_message is checked too.
    let why = refusal(check(
        &cargo,
        ORCH,
        Some("coder-1"),
        "cargo test -p x --test nope",
    ));
    assert!(
        why.contains("nope") && why.ends_with("[guard: brief]"),
        "{why}"
    );
}

#[test]
fn a_verify_naming_a_cargo_package_the_tree_lacks_is_refused() {
    let r = rig();
    let cargo = r._tmp.path().join("cargo-tree");
    cargo_tree(&cargo);
    let check = |tree: &Path, verify: &str| {
        agents::check_brief(
            &r.session,
            tree,
            ORCH,
            None,
            "coder",
            Some(&verify_brief(verify)),
        )
    };
    for v in [
        "cargo test -p nosuch",
        "cargo test --package=nosuch --test all",
        "cargo test -p x -p nosuch",
        "cargo test -pnosuch",
    ] {
        let why = refusal(check(&cargo, v));
        for w in ["no package nosuch", "packages: x, y", "A1"] {
            assert!(why.contains(w), "{w:?} not in {why}");
        }
    }
    for v in [
        "cargo test -p x",
        "cargo test -px",
        "cargo test -p y --test smoke",
        "cargo test",
    ] {
        check(&cargo, v).unwrap_or_else(|e| panic!("{v}: {e}"));
    }
    // No root Cargo.toml: not judged.
    assert!(check(&r.tree, "cargo test -p nosuch").is_ok());
}

/// Design main-only-repos D5: in a main-only repo the brief's attestation base is the row's
/// `base_tree` (the snapshot the child was seeded from), not HEAD; the coder's prompt carries the
/// no-commit rule, a reviewer reading that worktree gets the diff command, and the attestation
/// lists the child's own change only, not the seeded ones.
#[test]
fn a_main_only_brief_diffs_from_the_seeded_base_tree() {
    let r = rig();
    let s = &r.session;
    notebook::on_spawn(
        s,
        ORCH,
        &Spawn {
            name: "coder-1".into(),
            role: "coder".into(),
            cwd: r.tree.to_string_lossy().into_owned(),
            ..Spawn::default()
        },
    );
    // The seed: what the integration tree already held when the worktree was made.
    std::fs::write(r.tree.join("seed.txt"), "s\n").unwrap();
    let base = common::process::snapshot_tree(&r.tree).unwrap();
    notebook::set_base_tree(s, "coder-1", &base);
    // The child's own change, uncommitted in its worktree.
    std::fs::write(r.tree.join("src/x.rs"), "pub fn x() {}\n").unwrap();
    harness::shell_guard::main_only_for_test(Some(true));
    let b = brief::parse(&coder_brief(), "coder").unwrap();
    let run = agents::record_brief(s, ORCH, "coder-1", "coder", &b, &r.tree);
    notebook::on_spawn(
        s,
        ORCH,
        &Spawn {
            name: "rev-1".into(),
            role: "reviewer".into(),
            ..Spawn::default()
        },
    );
    let rev = brief::parse(&review_brief(), "reviewer").unwrap();
    let reviewed = agents::record_brief(s, ORCH, "rev-1", "reviewer", &rev, &r.tree);
    let facts = brief::diff_facts(&r.tree, &run.record.base).unwrap();
    harness::shell_guard::main_only_for_test(None);
    assert_eq!(run.record.base, base, "the base is the seeded snapshot");
    assert!(
        run.prompt.contains(
            "This repo is main-only: never commit or stash; leave every change uncommitted in your worktree; your report lists the changed paths."
        ),
        "{}",
        run.prompt
    );
    assert!(
        reviewed.prompt.contains(&format!(
            "base tree: {base}; the coder leaves changes uncommitted; diff with git diff {base}"
        )),
        "{}",
        reviewed.prompt
    );
    assert_eq!(
        (facts.added.clone(), facts.modified.clone()),
        (vec!["src/x.rs".to_string()], Vec::new()),
        "{facts:?}"
    );
}
