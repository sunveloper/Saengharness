//! Live smoke S11.276 (docs/smoke-checks.md, docs/orchestrator.md#brief-and-report, ROADMAP
//! M6, TODO.md O.M6): a coder's work on a real temp git repo (one commit plus an uncommitted
//! edit and an untracked file) read back by `harness::brief::diff_facts` through real git, one
//! real command recorded as system evidence `E1`, and a `SAENGHARNESS_REPORT` that cites `E1` and a
//! planted `E9`: the attestation verifies `E1`, flags `E9` as FABRICATED, and finds the changed
//! codegraph symbols.
//! Run: `cargo test --test all smoke_orchestrator_brief:: -- --ignored --nocapture`.

use std::path::Path;
use std::process::Command;
use std::time::Instant;

use harness::brief;
use serde_json::json;

fn git(dir: &Path, args: &[&str]) -> std::process::Output {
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
    out
}

const LIB: &str = "pub fn one() -> u8 {\n    1\n}\n\npub fn two() -> u8 {\n    2\n}\n";

#[test]
#[ignore = "live: real git in a temp repo; run with --ignored"]
fn a_planted_fabricated_evidence_id_is_flagged_against_real_git_facts() {
    let started = Instant::now();
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let child = tmp.path().join("session").join("agents").join("coder-1");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(&child).unwrap();
    std::fs::write(repo.join("src/lib.rs"), LIB).unwrap();
    git(&repo, &["init", "-q", "-b", "coder-1"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "base"]);
    let base = String::from_utf8_lossy(&git(&repo, &["rev-parse", "HEAD"]).stdout)
        .trim()
        .to_owned();
    // The coder: one commit (two() changed), then an untracked new file.
    std::fs::write(repo.join("src/lib.rs"), LIB.replace("    2\n", "    22\n")).unwrap();
    git(&repo, &["commit", "-qam", "two"]);
    std::fs::write(
        repo.join("src/x.rs"),
        "pub fn parse() -> bool {\n    true\n}\n",
    )
    .unwrap();
    // One real command, recorded the way the child's harness records it.
    let run = git(&repo, &["status", "--short"]);
    let e1 = brief::issue_evidence(
        &child,
        "git status --short",
        &repo.to_string_lossy(),
        run.status.code(),
        3,
        &String::from_utf8_lossy(&run.stdout),
    );
    assert_eq!(e1.id, "E1");
    assert!(e1.stdout_tail.contains("src/x.rs"), "{e1:?}");

    let b = brief::parse(
        &json!({"work_item": "W1", "kind": "new", "goal": "Add x and bump two.",
            "files": {"write": ["src/**"]},
            "acceptance": [{"id": "A1", "criterion": "x parses", "verify": "git status --short"}],
            "report": {"required": ["modified", "evidence"]}}),
        "coder",
    )
    .unwrap();
    let report = format!(
        "## Report — W1 (coder, revision 0)\nStatus: done\n{} {}",
        brief::REPORT_MARKER,
        json!({"work_item": "W1", "status": "done", "added": ["src/x.rs"],
            "modified": [{"path": "src/lib.rs", "lines": "5-7"}],
            "symbols": ["two", "x::parse"],
            "acceptance": [{"id": "A1", "met": true, "evidence": ["E1"]}],
            "evidence": ["E1", "E9"]})
    );
    let report = brief::parse_report(&report).unwrap().expect("a report");
    let facts = brief::diff_facts(&repo, &base).unwrap();
    assert_eq!(facts.added, ["src/x.rs"]);
    assert_eq!(facts.modified, ["src/lib.rs"]);
    assert_eq!(facts.branch, "coder-1");
    assert!(facts.symbols.contains(&"two".to_string()), "{facts:?}");
    assert!(facts.symbols.contains(&"parse".to_string()), "{facts:?}");
    let evidence = brief::read_evidence(&child);
    let a = brief::attest(&b, Some(&report), Some(&facts), &evidence, "R1");
    assert_eq!(a.verified, ["E1"]);
    assert_eq!(a.fabricated, ["E9"]);
    assert_eq!(a.mismatches.len(), 1, "{:?}", a.mismatches);
    let text = a.render(Some(&facts));
    for part in [
        "attestation W1/R1: status done",
        "+1 files, 1 modified, 0 deleted",
        "on coder-1",
        "E1 `git status --short` exit 0 (verified)",
        "E9 cited but not issued (FABRICATED)",
        "mismatches: 1",
    ] {
        assert!(text.contains(part), "{part:?} not in:\n{text}");
    }
    eprintln!(
        "smoke_orchestrator_brief: {} ms\n{text}",
        started.elapsed().as_millis()
    );
}
