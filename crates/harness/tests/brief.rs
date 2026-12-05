//! Brief, Report and attestation (ROADMAP M6, TODO.md O.M6): the strict `brief` schema and
//! its rendered text, the `SAENGHARNESS_REPORT` line, system-issued evidence ids, diff facts on a
//! real temp repo, the attestation's mismatch classes (fabricated evidence flagged), the reuse
//! rules, caps, stuck detection and the scope lease as refusal tables, the Notebook's system
//! updates from a brief and a report, and the specialty/persona overlays.
//! docs/orchestrator.md#brief-and-report.

use std::path::{Path, PathBuf};

use harness::brief::{
    self, Attestation, Brief, ChildReport, Defect, EVIDENCE_FILE, Evidence, Facts, REPORT_MARKER,
};
use harness::tools::notebook::{self, Notebook, Spawn};
use serde_json::{Value, json};

fn new_brief() -> Value {
    json!({
        "work_item": "W1",
        "kind": "new",
        "specialty": "backend",
        "goal": "Add a parser for the x format.",
        "context": ["The format is documented in docs/x.md."],
        "files": {"read": ["src/lib.rs"], "write": ["src/x/**", "tests/x.rs"]},
        "acceptance": [{"id": "A1", "criterion": "x parses", "verify": "cargo test x::"}],
        "constraints": ["no new dependency"],
        "report": {"required": ["modified", "evidence"]}
    })
}

fn parsed(v: &Value, role: &str) -> Brief {
    brief::parse(v, role).unwrap_or_else(|e| panic!("{e}: {v}"))
}

#[test]
fn a_brief_parses_strictly_and_every_bad_shape_is_named() {
    let b = parsed(&new_brief(), "coder");
    assert_eq!((b.work_item.as_str(), b.kind.as_str()), ("W1", "new"));
    assert_eq!(b.files.write, ["src/x/**", "tests/x.rs"]);
    assert_eq!(b.acceptance[0].verify, "cargo test x::");
    let with = |key: &str, value: Value| {
        let mut v = new_brief();
        v[key] = value;
        v
    };
    let without = |key: &str| {
        let mut v = new_brief();
        v.as_object_mut().unwrap().remove(key);
        v
    };
    let mut revision_without_defects = new_brief();
    revision_without_defects["kind"] = json!("revision");
    // (brief, role, a word the refusal must name)
    let bad: Vec<(Value, &str, &str)> = vec![
        (with("extra", json!(1)), "coder", "extra"),
        (without("work_item"), "coder", "work_item"),
        (with("work_item", json!(" ")), "coder", "work_item"),
        (without("goal"), "coder", "goal"),
        (with("kind", json!("rewrite")), "coder", "kind"),
        (with("kind", json!("review")), "coder", "kind"),
        (with("kind", json!("new")), "reviewer", "kind"),
        (with("specialty", json!("mobile")), "coder", "specialty"),
        (with("persona", json!("design_critic")), "coder", "persona"),
        (
            {
                let mut v = kind(&new_brief(), "review");
                v["persona"] = json!("nobody");
                v
            },
            "reviewer",
            "persona",
        ),
        (
            with("report", json!({"required": ["mood"]})),
            "coder",
            "mood",
        ),
        (
            with("files", json!({"write": ["../outside/**"]})),
            "coder",
            "files.write",
        ),
        (
            with("files", json!({"write": ["/abs/**"]})),
            "coder",
            "files.write",
        ),
        (
            with("files", json!({"write": ["src/[x"]})),
            "coder",
            "files.write",
        ),
        (
            json!({"work_item": "W1", "kind": "review", "goal": "g", "files": {"write": ["src/**"]}}),
            "reviewer",
            "files.write",
        ),
        (
            json!({"work_item": "W1", "kind": "investigate", "goal": "g", "files": {"write": ["src/**"]}}),
            "scout",
            "files.write",
        ),
        (
            with("acceptance", json!([{"id": "A1"}])),
            "coder",
            "acceptance",
        ),
        (revision_without_defects, "coder", "revision"),
    ];
    for (v, role, word) in bad {
        let err = brief::parse(&v, role).expect_err(&format!("accepted for {role}: {v}"));
        assert!(err.contains(word), "{word} not in {err:?} ({v})");
    }
    let review = json!({"work_item": "W1", "kind": "review", "persona": "design_critic",
        "goal": "Review W1.", "files": {"read": ["src/x/"]}});
    assert_eq!(
        parsed(&review, "reviewer").persona.as_deref(),
        Some("design_critic")
    );
}

#[test]
fn the_rendered_brief_has_every_section_and_its_scope_is_the_write_globs() {
    let b = parsed(&new_brief(), "coder");
    let text = brief::render(&b, "coder", 0);
    let order = [
        "# Brief W1 — coder (new)",
        "## Goal",
        "Add a parser for the x format.",
        "## Context",
        "## Files",
        "src/lib.rs",
        "src/x/**",
        "## Acceptance",
        "A1",
        "`cargo test x::`",
        "## Constraints",
        "no new dependency",
        "## Report",
        REPORT_MARKER,
    ];
    let mut at = 0;
    for part in order {
        let found = text[at..]
            .find(part)
            .unwrap_or_else(|| panic!("{part:?} missing or out of order:\n{text}"));
        at += found + part.len();
    }
    assert!(!text.contains("## Defects to fix"), "{text}");
    // Required fields are marked in the template.
    assert!(text.contains("required: modified, evidence"), "{text}");
    common::policy::check_english(&text).expect("the rendered brief is English");
    assert_eq!(
        brief::scope_json(&b).as_deref(),
        Some(r#"{"write":["src/x/**","tests/x.rs"]}"#)
    );
    let mut rev = new_brief();
    rev["kind"] = json!("revision");
    rev["revision"] = json!({"of_report": "R1", "defects": [
        {"id": "D1", "where": "src/x/mod.rs:12", "what": "panics on empty input", "evidence": "E4"}]});
    let text = brief::render(&parsed(&rev, "coder"), "coder", 2);
    assert!(
        text.starts_with("# Brief W1 — coder (revision 2)"),
        "{text}"
    );
    let defects = text.find("## Defects to fix").expect(&text);
    assert!(text[defects..].contains("D1 src/x/mod.rs:12 panics on empty input (evidence E4)"));
    let read_only = json!({"work_item": "W2", "kind": "investigate", "goal": "Map x."});
    assert_eq!(brief::scope_json(&parsed(&read_only, "scout")), None);
}

fn report_line(v: Value) -> String {
    format!("## Report — W1\nStatus: done\n{REPORT_MARKER} {v}\n")
}

#[test]
fn the_report_line_parses_the_last_marker_and_names_a_broken_one() {
    assert_eq!(brief::parse_report("no report here").unwrap(), None);
    let text = format!(
        "{}\nmore words\n{}",
        report_line(json!({"work_item": "W0"})),
        report_line(json!({"work_item": "W1", "status": "done",
            "modified": [{"path": "src/x/mod.rs", "lines": "1-9"}], "evidence": ["E1"]}))
    );
    let r = brief::parse_report(&text).unwrap().expect("a report");
    assert_eq!(r.work_item, "W1", "the last marker wins");
    assert_eq!(r.modified[0].lines, "1-9");
    assert_eq!(r.present, ["evidence", "modified", "status", "work_item"]);
    // Fenced, the way a model often writes it.
    let fenced =
        format!("```\n{REPORT_MARKER} {{\"work_item\":\"W1\",\"status\":\"partial\"}}\n```");
    assert_eq!(
        brief::parse_report(&fenced).unwrap().unwrap().status,
        "partial"
    );
    let err = brief::parse_report(&format!("{REPORT_MARKER} {{\"work_item\": ")).unwrap_err();
    assert!(err.contains(REPORT_MARKER), "{err}");
}

/// S11.281 (GLM-5.3-Flash): real reports write a one-id list as a string, `notes` as a list and
/// an evidence entry as `E2: <what it showed>`; each still parses and cites its id.
#[test]
fn a_report_in_the_shapes_a_real_model_writes_parses_and_cites_its_ids() {
    let line = report_line(json!({"work_item": "W1", "status": "done",
        "added": "src/x/mod.rs",
        "modified": [{"path": "tests/x.rs", "lines": "40-72"}],
        "symbols": ["x::parse", "run"],
        "acceptance": [{"id": "A1", "met": true, "evidence": "E1"},
                       {"id": "A2", "met": true, "evidence": ["E1 prior revision"]}],
        "evidence": ["E1: cargo test exit 0 — 2 passed; 0 failed"],
        "notes": ["scope widened", "no Cargo.toml edits"]}));
    let r = brief::parse_report(&line).unwrap().expect("a report");
    assert_eq!(r.added, ["src/x/mod.rs"]);
    assert_eq!(r.evidence, ["E1"]);
    assert_eq!(r.acceptance[0].evidence, ["E1"]);
    assert_eq!(r.acceptance[1].evidence, ["E1"]);
    assert_eq!(r.notes, "scope widened\nno Cargo.toml edits");
    let b = parsed(&new_brief(), "coder");
    let a = brief::attest(&b, Some(&r), Some(&facts()), &[evidence("E1", 0)], "R1");
    assert_eq!(
        (a.status.as_str(), a.verified.as_slice()),
        ("done", &["E1".to_string()][..])
    );
    assert!(a.mismatches.is_empty(), "{a:?}");
    // Run 2: `lines` as a number, two ids in one string, a defect's evidence as a list.
    let line = report_line(json!({"modified": [{"path": "src/math.rs", "lines": 23}],
        "acceptance": [{"id": "A1", "met": true, "evidence": "E2,E3"}],
        "defects": [{"id": "D1", "where": "src/math.rs:2", "what": "x", "evidence": ["E4", "E5"]}]}));
    let r = brief::parse_report(&line).unwrap().expect("a report");
    assert_eq!(r.modified[0].lines, "23");
    assert_eq!(r.acceptance[0].evidence, ["E2", "E3"]);
    assert_eq!(r.defects[0].evidence, "E4, E5");
    // Prose with no leading id is still judged as an id: never issued.
    let prose = report_line(json!({"evidence": ["read src/x/mod.rs", "E12x"]}));
    let r = brief::parse_report(&prose).unwrap().unwrap();
    assert_eq!(r.evidence, ["read src/x/mod.rs", "E12x"]);
}

/// B5: evidence written as an object, or a list mixing strings and objects, still cites ids; a
/// malformed field names its position.
#[test]
fn evidence_objects_parse_to_ids_and_a_bad_field_names_its_position() {
    let line = report_line(json!({
        "acceptance": [{"id": "A1", "met": true,
                        "evidence": {"id": "E2", "cmd": "cargo test", "exit": 0}},
                       {"id": "A2", "met": true,
                        "evidence": ["E3: ok", {"id": "E4", "exit": 0}, {"cmd": "x"}]}],
        "evidence": [{"id": "E5"}, "E6"]}));
    let r = brief::parse_report(&line).unwrap().expect("a report");
    assert_eq!(r.acceptance[0].evidence, ["E2"]);
    assert_eq!(r.acceptance[1].evidence[..2], ["E3", "E4"]);
    assert!(r.acceptance[1].evidence[2].contains("cmd"));
    assert_eq!(r.evidence, ["E5", "E6"]);
    let bad = report_line(json!({"status": "done", "evidence": ["E1", 7]}));
    let err = brief::parse_report(&bad).unwrap_err();
    assert!(err.contains("line 1 column"), "{err}");
}

/// MM.6 (2026-11-28): real coder/reviewer reports wrote `defects` as plain strings; the line
/// failed serde and was attested as missing. A string defect keeps its text, a leading `D<n>`
/// becomes its id.
#[test]
fn defects_written_as_strings_parse_and_keep_their_text() {
    let line = report_line(json!({"work_item": "W1", "status": "done",
        "acceptance": [{"id": "A1", "met": true, "evidence": "E1 red, E2 E7 green"}],
        "evidence": ["E1"],
        "defects": ["pre-existing clippy errors: crates/common/src/clock.rs:9 manual unwrap_or",
                    "D1 minor: detached process left running", "D2 known: flaky"],
        "notes": "none"}));
    let r = brief::parse_report(&line).unwrap().expect("a report");
    let got: Vec<(&str, &str)> = r
        .defects
        .iter()
        .map(|d| (d.id.as_str(), d.what.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (
                "",
                "pre-existing clippy errors: crates/common/src/clock.rs:9 manual unwrap_or"
            ),
            ("D1", "D1 minor: detached process left running"),
            ("D2", "D2 known: flaky"),
        ]
    );
    assert_eq!(r.acceptance[0].evidence, ["E1"]);
}

/// A present but unreadable report line is attested as unreadable with its error, never as
/// a missing line.
#[test]
fn an_unreadable_report_line_is_attested_as_unreadable() {
    let b = parsed(&new_brief(), "coder");
    let parsed = brief::parse_report(&report_line(json!({"modified": 5})));
    let err = parsed.clone().unwrap_err();
    let a = brief::attest_parsed(&b, &parsed, Some(&facts()), &[], "R1");
    assert_eq!(a.status, "missing");
    assert_eq!(a.mismatches, [format!("report unreadable: {err}")]);
    let a = brief::attest_parsed(&b, &Ok(None), Some(&facts()), &[], "R1");
    assert!(has(&a, "no report"), "{a:?}");
}

#[test]
fn evidence_ids_are_issued_in_order_redacted_and_capped() {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    let secret = format!("ghp_{}", "b".repeat(36));
    let long = format!("{} token {secret}\nok", "x".repeat(5000));
    let e1 = brief::issue_evidence(s, "cargo test x::", "/wt", Some(0), 120, &long);
    let e2 = brief::issue_evidence(s, "cargo clippy", "/wt", Some(101), 900, "warning");
    assert_eq!((e1.id.as_str(), e2.id.as_str()), ("E1", "E2"));
    assert!(e1.stdout_tail.chars().count() <= 2000, "capped tail");
    assert!(e1.stdout_tail.ends_with("ok"), "the tail, not the head");
    assert!(!e1.stdout_tail.contains(&secret), "redacted");
    let read = brief::read_evidence(s);
    assert_eq!(read, vec![e1.clone(), e2]);
    assert!(s.join(EVIDENCE_FILE).exists());
    assert_eq!(
        brief::read_evidence(&s.join("none")),
        Vec::<Evidence>::new()
    );
}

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

const LIB: &str = "pub fn one() -> u8 {\n    1\n}\n\npub fn two() -> u8 {\n    2\n}\n";

/// A repo on `feat` with `src/lib.rs` + `docs/a.md` committed; returns (dir, base sha).
fn repo() -> (tempfile::TempDir, PathBuf, String) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("wt");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("docs")).unwrap();
    git(&root, &["init", "-q", "-b", "feat"]);
    std::fs::write(root.join("src/lib.rs"), LIB).unwrap();
    std::fs::write(root.join("docs/a.md"), "# A\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "base"]);
    let base = git(&root, &["rev-parse", "HEAD"]);
    (tmp, root, base)
}

#[test]
fn diff_facts_hold_committed_and_uncommitted_changes_with_hunks_and_symbols() {
    let (_tmp, root, base) = repo();
    // Committed: two() changed; uncommitted: docs/a.md deleted, src/new.rs untracked.
    std::fs::write(root.join("src/lib.rs"), LIB.replace("    2\n", "    22\n")).unwrap();
    git(&root, &["commit", "-qam", "two"]);
    std::fs::remove_file(root.join("docs/a.md")).unwrap();
    std::fs::write(root.join("src/new.rs"), "pub fn three() {}\n").unwrap();
    let f = brief::diff_facts(&root, &base).unwrap();
    assert_eq!(f.base, base);
    assert_eq!(f.branch, "feat");
    assert_eq!(f.added, ["src/new.rs"]);
    assert_eq!(f.modified, ["src/lib.rs"]);
    assert_eq!(f.deleted, ["docs/a.md"]);
    assert_eq!(f.hunks["src/lib.rs"], [(6, 6)]);
    assert_eq!(f.hunks["src/new.rs"], [(1, 1)]);
    assert!(f.symbols.contains(&"two".to_string()), "{:?}", f.symbols);
    assert!(f.symbols.contains(&"three".to_string()), "{:?}", f.symbols);
    assert!(!f.symbols.contains(&"one".to_string()), "{:?}", f.symbols);
    let err = brief::diff_facts(&root, "0000000000000000000000000000000000000000").unwrap_err();
    assert!(err.contains("0000000"), "{err}");
}

fn facts() -> Facts {
    Facts {
        base: "96aba64".into(),
        branch: "feat".into(),
        added: vec!["src/x/mod.rs".into()],
        modified: vec!["tests/x.rs".into()],
        deleted: vec![],
        hunks: [
            ("src/x/mod.rs".to_string(), vec![(1, 30)]),
            ("tests/x.rs".to_string(), vec![(38, 75)]),
        ]
        .into(),
        symbols: vec!["x::parse".into(), "run".into()],
        file_symbols: Default::default(),
        tree: PathBuf::new(),
    }
}

/// A changed symbol only in a test path or in a `tests` module is never `symbol not listed`;
/// a source symbol still is, and the test file itself still counts for `not listed`.
#[test]
fn a_changed_test_symbol_is_not_a_symbol_not_listed_mismatch() {
    let b = parsed(&new_brief(), "coder");
    let mut f = facts();
    f.symbols = vec![
        "x::parse".into(),
        "helper".into(),
        "tests.it_parses".into(),
        "shared".into(),
    ];
    f.file_symbols = [
        (
            "src/x/mod.rs".to_string(),
            vec![
                "x::parse".to_string(),
                "tests.it_parses".to_string(),
                "shared".to_string(),
            ],
        ),
        (
            "tests/x.rs".to_string(),
            vec!["helper".to_string(), "shared".to_string()],
        ),
    ]
    .into();
    let mut r = good_report();
    r.symbols = vec![];
    r.modified.clear();
    let a = brief::attest(&b, Some(&r), Some(&f), &[evidence("E1", 0)], "R2");
    let mut flagged = a.unlisted_symbols.clone();
    flagged.sort();
    assert_eq!(flagged, ["shared", "x::parse"], "{:?}", a.mismatches);
    assert!(!has(&a, "symbol not listed"), "{:?}", a.mismatches);
    assert!(has(&a, "not listed: tests/x.rs"), "{:?}", a.mismatches);
}

fn evidence(id: &str, exit: i32) -> Evidence {
    Evidence {
        id: id.into(),
        command: "cargo test x::".into(),
        cwd: "/wt".into(),
        exit: Some(exit),
        ms: 10,
        stdout_tail: "test result: ok".into(),
        last_line: "test result: ok".into(),
    }
}

fn good_report() -> ChildReport {
    let r = json!({"work_item": "W1", "status": "done",
        "added": ["src/x/mod.rs"],
        "modified": [{"path": "tests/x.rs", "lines": "40-72"}],
        "symbols": ["x::parse", "run"],
        "acceptance": [{"id": "A1", "met": true, "evidence": ["E1"]}],
        "evidence": ["E1"]});
    brief::parse_report(&report_line(r)).unwrap().unwrap()
}

fn has(a: &Attestation, class: &str) -> bool {
    a.mismatches.iter().any(|m| m.starts_with(class))
}

#[test]
fn a_matching_report_attests_clean_and_renders_the_roadmap_block() {
    let b = parsed(&new_brief(), "coder");
    let f = facts();
    let a = brief::attest(
        &b,
        Some(&good_report()),
        Some(&f),
        &[evidence("E1", 0)],
        "R2",
    );
    assert!(a.mismatches.is_empty(), "{a:?}");
    assert_eq!(a.verified, ["E1"]);
    assert!(a.fabricated.is_empty() && a.incomplete.is_empty(), "{a:?}");
    let text = a.render(Some(&f));
    for part in [
        "attestation W1/R2: status done",
        "+1 files, 1 modified, 0 deleted vs 96aba64 on feat",
        "claims: 2/2 paths match",
        "E1 exit 0 `cargo test x::`: test result: ok (verified)",
        "scope: all changed paths inside files.write",
        "mismatches: 0",
    ] {
        assert!(text.contains(part), "{part:?} not in:\n{text}");
    }
    assert!(!text.contains("violations:"), "{text}");
}

/// P1: the child's soft guard blocks show in its attestation; they are not mismatches.
#[test]
fn soft_blocks_are_listed_in_the_attestation() {
    let tmp = tempfile::tempdir().unwrap();
    let r = harness::policy_guard::Refusal {
        role: common::policy::Role::Coder,
        tool: "write_file".into(),
        paths: vec!["src/out.rs".into()],
        classes: vec![common::policy::Class::Source],
        reason: "outside the write scope".into(),
        kind: None,
        layer: 2,
        restored: false,
        quarantined: false,
    };
    harness::policy_guard::record_soft(tmp.path(), &r, 1, 2, 1);
    let lines = harness::policy_guard::soft_blocks(tmp.path());
    assert_eq!(
        lines,
        ["strike 1/2 [guard: file_write] write_file on src/out.rs (class: source)"]
    );
    let a = Attestation {
        work_item: "W1".into(),
        report_id: "R1".into(),
        status: "done".into(),
        violations: lines,
        ..Attestation::default()
    };
    assert!(a.clean());
    let text = a.render(None);
    assert!(
        text.contains("violations: 1 soft-blocked (strike 1/2 [guard: file_write] write_file on src/out.rs (class: source))"),
        "{text}"
    );
    harness::policy_guard::clear_soft(tmp.path());
    assert!(harness::policy_guard::soft_blocks(tmp.path()).is_empty());
}

/// Design role-guidebook D4/D5: the report's `blocked` field parses; the system's blocks (soft
/// file + hard violation line) come first, the child's add only new action+targets pairs, and each
/// block renders one `Blocked:` line routed for the orchestrator.
#[test]
fn blocked_parses_merges_with_the_system_blocks_and_routes_for_the_orchestrator() {
    let r = brief::parse_report(&report_line(json!({"status": "blocked", "blocked": [
        {"action": "write:source", "targets": "src\\out.rs", "authorized": ["coder"], "guard": "file_write"},
        {"action": "shell:push_main", "targets": [], "authorized": [], "guard": "shell"}]})))
    .unwrap()
    .unwrap();
    assert_eq!(r.blocked.len(), 2);
    assert_eq!(r.blocked[0].targets, ["src\\out.rs"]);
    let tmp = tempfile::tempdir().unwrap();
    let refusal = harness::policy_guard::Refusal {
        role: common::policy::Role::Writer,
        tool: "write_file".into(),
        paths: vec!["src/out.rs".into()],
        classes: vec![common::policy::Class::Source],
        reason: "not writable".into(),
        kind: None,
        layer: 2,
        restored: false,
        quarantined: false,
    };
    harness::policy_guard::record_soft(tmp.path(), &refusal, 1, 5, 1);
    harness::policy_guard::record_soft(tmp.path(), &refusal, 2, 5, 2);
    harness::policy_guard::record(
        tmp.path(),
        common::policy::Role::Writer,
        "writer",
        &harness::policy_guard::Refusal {
            paths: vec!["Cargo.toml".into()],
            classes: vec![common::policy::Class::Build],
            ..refusal.clone()
        },
        &json!({}),
    );
    let writer = common::policy::Role::Writer;
    let soft = brief::system_blocked(tmp.path(), writer, false);
    assert_eq!(soft.len(), 1, "deduped: {soft:?}");
    assert_eq!(
        (
            soft[0].action.as_str(),
            soft[0].authorized.clone(),
            soft[0].guard.as_str()
        ),
        ("write:source", vec!["coder".to_owned()], "file_write")
    );
    let hard = brief::system_blocked(tmp.path(), writer, true);
    assert_eq!(
        hard.iter().map(|b| b.action.as_str()).collect::<Vec<_>>(),
        ["write:source", "write:build"]
    );
    // The child's `src\out.rs` is the system's `src/out.rs`: one entry; push_main is new.
    let merged = brief::merge_blocked(hard, &r.blocked);
    assert_eq!(
        merged.iter().map(|b| b.action.as_str()).collect::<Vec<_>>(),
        ["write:source", "write:build", "shell:push_main"]
    );
    let lines = brief::blocked_lines(&merged, None);
    assert!(
        lines[0].starts_with(
            "Blocked: write:source on src/out.rs; authorized: [coder]; next: delegate."
        ),
        "{lines:?}"
    );
    assert!(
        lines[2].starts_with("Blocked: shell:push_main on -; authorized: ["),
        "{lines:?}"
    );
    // An action the guidebook does not know keeps the child's `authorized`.
    let odd = brief::blocked_lines(
        &[brief::Blocked {
            action: "teleport".into(),
            authorized: vec!["owner".into()],
            ..Default::default()
        }],
        None,
    );
    assert!(
        odd[0].starts_with("Blocked: teleport on -; authorized: [owner]; next: unknown action"),
        "{odd:?}"
    );
}

/// Every mismatch class of ROADMAP §Attestation, one row each.
#[test]
fn each_mismatch_class_is_flagged() {
    let b = parsed(&new_brief(), "coder");
    type Bend = fn(&mut ChildReport, &mut Facts, &mut Vec<Evidence>);
    let rows: [(&str, Bend); 6] = [
        ("not changed", |r, _, _| {
            r.added.push("src/x/ghost.rs".into())
        }),
        ("not listed", |_, f, _| {
            f.added.push("src/x/extra.rs".into())
        }),
        ("line range off", |r, _, _| {
            r.modified[0].lines = "200-210".into()
        }),
        ("evidence not issued", |r, _, _| {
            r.evidence.push("E9".into());
            r.acceptance[0].evidence = vec!["E9".into()];
        }),
        ("evidence exit", |_, _, e| e[0].exit = Some(101)),
        ("out of scope", |_, f, _| {
            f.modified.push("crates/other/src/y.rs".into());
        }),
    ];
    for (class, bend) in rows {
        let (mut r, mut f, mut e) = (good_report(), facts(), vec![evidence("E1", 0)]);
        bend(&mut r, &mut f, &mut e);
        let a = brief::attest(&b, Some(&r), Some(&f), &e, "R2");
        assert!(has(&a, class), "{class}: {:?}", a.mismatches);
    }
}

/// A dir or glob entry covers every changed file under it: no `not listed`, no `symbol not
/// listed` for their symbols; the skips are one summary line.
#[test]
fn a_grouped_entry_covers_its_files_and_skips_are_one_line() {
    let b = parsed(&new_brief(), "coder");
    for entry in ["src/x/", "src/x/**"] {
        let mut f = facts();
        f.added = ["a", "b", "c"].map(|n| format!("src/x/{n}.rs")).into();
        f.symbols = ["fa", "fb", "fc"].map(String::from).into();
        f.file_symbols = ["a", "b", "c"]
            .map(|n| (format!("src/x/{n}.rs"), vec![format!("f{n}")]))
            .into();
        let mut r = good_report();
        r.added = vec![entry.into()];
        r.symbols = vec![];
        let a = brief::attest(&b, Some(&r), Some(&f), &[evidence("E1", 0)], "R2");
        assert!(a.mismatches.is_empty(), "{entry}: {:?}", a.mismatches);
        assert!(
            a.render(Some(&f))
                .contains("6 range/symbol checks skipped (grouped path or rewrite)"),
            "{entry}: {}",
            a.render(Some(&f))
        );
    }
}

/// A file with more than half its lines in hunks skips the range check; a normal file keeps it.
#[test]
fn a_rewritten_file_skips_the_range_check_a_normal_one_keeps_it() {
    let b = parsed(&new_brief(), "coder");
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("tests")).unwrap();
    for (hunk, body_lines) in [((1, 9), 10), ((5, 6), 100)] {
        std::fs::write(tmp.path().join("tests/x.rs"), "l\n".repeat(body_lines)).unwrap();
        let mut f = facts();
        f.tree = tmp.path().to_path_buf();
        f.hunks.insert("tests/x.rs".into(), vec![hunk]);
        let mut r = good_report();
        r.modified[0].lines = "200-210".into();
        let a = brief::attest(&b, Some(&r), Some(&f), &[evidence("E1", 0)], "R2");
        assert_eq!(
            has(&a, "line range off"),
            body_lines == 100,
            "{:?}",
            a.mismatches
        );
        assert_eq!(a.skipped, usize::from(body_lines == 10));
    }
}

/// A changed symbol nested in a listed one (`<listed>.<inner>` / `<listed>::<inner>`) counts
/// as listed; a listed child never covers its changed parent.
#[test]
fn a_nested_symbol_of_a_listed_symbol_is_listed_but_not_the_reverse() {
    let b = parsed(&new_brief(), "coder");
    let e = vec![evidence("E1", 0)];
    let mut f = facts();
    f.symbols = vec![
        "defects_lenient".into(),
        "defects_lenient.Entry".into(),
        "run::inner::deep".into(),
    ];
    for listed in [
        vec!["defects_lenient", "run"],
        vec!["brief::defects_lenient", "x::run"],
    ] {
        let mut r = good_report();
        r.symbols = listed.iter().map(|s| s.to_string()).collect();
        let a = brief::attest(&b, Some(&r), Some(&f), &e, "R2");
        assert!(
            a.unlisted_symbols.is_empty(),
            "{listed:?}: {:?}",
            a.unlisted_symbols
        );
    }
    let mut r = good_report();
    r.symbols = vec!["Entry".into(), "defects_lenient.Entry".into(), "run".into()];
    let a = brief::attest(&b, Some(&r), Some(&f), &e, "R2");
    assert_eq!(
        a.unlisted_symbols,
        ["defects_lenient"],
        "{:?}",
        a.mismatches
    );
}

/// `::`, `#`, backticks and a trailing `()` are notation, not a different symbol.
#[test]
fn symbol_notation_differences_are_not_symbol_not_listed() {
    let b = parsed(&new_brief(), "coder");
    let e = vec![evidence("E1", 0)];
    let mut f = facts();
    f.symbols = vec!["Type.method".into(), "listed".into(), "A.B.c".into()];
    for listed in [
        vec!["Type::method", "listed", "A::B::c"],
        vec!["crate::m::Type::method", "`listed()`", "A.B.c"],
        vec!["Type#method", "listed()", "A#B#c"],
        vec!["Type.method()", "m::listed", "A"],
    ] {
        let mut r = good_report();
        r.symbols = listed.iter().map(|s| s.to_string()).collect();
        let a = brief::attest(&b, Some(&r), Some(&f), &e, "R2");
        assert!(
            a.unlisted_symbols.is_empty(),
            "{listed:?}: {:?}",
            a.unlisted_symbols
        );
    }
    // an unlisted symbol, and a listed child for its parent, still miss
    let mut r = good_report();
    r.symbols = vec!["Type::other".into(), "method".into()];
    let a = brief::attest(&b, Some(&r), Some(&f), &e, "R2");
    assert_eq!(a.unlisted_symbols.len(), 3, "{:?}", a.unlisted_symbols);
}

/// A changed source symbol the report omits is an info line, never a mismatch.
#[test]
fn an_unlisted_symbol_is_info_not_a_mismatch() {
    let b = parsed(&new_brief(), "coder");
    let mut r = good_report();
    r.symbols.retain(|s| s != "run");
    let a = brief::attest(&b, Some(&r), Some(&facts()), &[evidence("E1", 0)], "R2");
    assert!(a.mismatches.is_empty(), "{:?}", a.mismatches);
    assert!(a.unlisted_symbols.iter().any(|s| s.contains("run")));
    let text = a.render(Some(&facts()));
    assert!(text.contains("symbols not in report (info):"), "{text}");
    assert!(text.contains("mismatches: 0"), "{text}");
}

/// Rendered attestation of a report (fabricated evidence id = one mismatch) for a brief `kind`
/// handed to `role`; `verdict` None leaves the field out.
fn trailer(kind_name: &str, role: &str, verdict: Option<&str>) -> String {
    let b = parsed(&kind(&new_brief(), kind_name), role);
    let mut r = json!({"work_item": "W1", "status": "done", "evidence": ["E7"]});
    if let Some(v) = verdict {
        r["verdict"] = json!(v);
    }
    let r = brief::parse_report(&report_line(r)).unwrap().unwrap();
    brief::attest(&b, Some(&r), None, &[], "R1").render(None)
}

/// The trailing line says what the notebook enforces; owner vs reviewer comes from the brief
/// kind (as `on_report` decides by role), never from the report's `verdict` field.
#[test]
fn the_mismatch_trailer_matches_what_the_notebook_enforces() {
    for v in [None, Some(""), Some("done")] {
        let owner = trailer("new", "coder", v);
        assert!(!owner.contains("accept refused until resolved"), "{owner}");
        assert!(owner.contains("mismatches: 1 → check these"), "{owner}");
        assert!(
            owner.contains("clean reviewer pass with at least 1 verified evidence id")
                && owner.contains("override_reason"),
            "{v:?}: {owner}"
        );
    }
    let pass = trailer("review", "reviewer", Some("pass"));
    assert!(pass.contains("pass-unverified"), "{pass}");
    assert!(pass.contains("override_reason"), "{pass}");
    assert!(!pass.contains("accept refused until resolved"), "{pass}");
    for v in [Some("fail"), Some(""), None] {
        let rev = trailer("re_review", "reviewer", v);
        assert!(
            rev.contains(
                "mismatches: 1 → check these
"
            ) && !rev.contains("override_reason"),
            "{v:?}: {rev}"
        );
    }
    let clean = Attestation {
        work_item: "W1".into(),
        report_id: "R1".into(),
        status: "done".into(),
        ..Attestation::default()
    }
    .render(None);
    assert!(clean.ends_with("mismatches: 0"), "{clean}");
}

/// ROADMAP M6 verify line: a planted fabricated evidence id is flagged.
#[test]
fn a_fabricated_evidence_id_is_flagged_and_not_verified() {
    let b = parsed(&new_brief(), "coder");
    let mut r = good_report();
    r.evidence.push("E7".into());
    let a = brief::attest(&b, Some(&r), Some(&facts()), &[evidence("E1", 0)], "R2");
    assert_eq!(a.fabricated, ["E7"]);
    assert_eq!(a.verified, ["E1"]);
    let text = a.render(Some(&facts()));
    assert!(
        text.contains("E7 cited but not issued (FABRICATED)"),
        "{text}"
    );
    assert!(text.contains("mismatches: 1"), "{text}");
}

/// A scout cites `path:N` / `path:N-M` instead of evidence ids: checked against the tree.
fn cite_tree() -> (tempfile::TempDir, Facts) {
    let (tmp, root, _) = repo();
    std::fs::write(root.join("src/a.rs"), "a\nb\nc\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "a"]);
    let head = git(&root, &["rev-parse", "HEAD"]);
    let f = brief::diff_facts(&root, &head).unwrap();
    (tmp, f)
}

fn citing(cites: &[&str]) -> ChildReport {
    let r = json!({"work_item": "W1", "status": "done", "evidence": cites});
    brief::parse_report(&report_line(r)).unwrap().unwrap()
}

#[test]
fn an_investigate_file_line_citation_is_checked_not_fabricated() {
    let (_tmp, f) = cite_tree();
    let scout = parsed(
        &json!({"work_item": "W1", "kind": "investigate", "goal": "Map a."}),
        "scout",
    );
    let a = brief::attest(
        &scout,
        Some(&citing(&["src/a.rs:2", "src/a.rs:1-3"])),
        Some(&f),
        &[],
        "R1",
    );
    assert!(a.fabricated.is_empty() && a.mismatches.is_empty(), "{a:?}");
    assert!(
        a.render(Some(&f)).contains("src/a.rs:2 (citation checked)"),
        "{}",
        a.render(Some(&f))
    );
}

/// Reviewer W1/R1 D1+D2: the usual scout forms, prose after the citation and a citation list.
#[test]
fn an_investigate_citation_with_prose_or_in_a_list_is_checked_part_by_part() {
    let (_tmp, f) = cite_tree();
    let scout = parsed(
        &json!({"work_item": "W1", "kind": "investigate", "goal": "Map a."}),
        "scout",
    );
    let a = brief::attest(
        &scout,
        Some(&citing(&[
            "src/a.rs:2 handles X",
            "src/a.rs:1-3 (fn foo)",
            "src/a.rs:3, handles X: see Y",
            "src/a.rs:1, src/a.rs:2; src/a.rs:3",
            // Reviewer W1/R2 N1-N4: sentence end, markdown backticks, grep `path:N:`, line:col.
            "src/a.rs:2.",
            "`src/a.rs:2` handles X",
            "src/a.rs:2: handles X",
            "src/a.rs:3:5",
        ])),
        Some(&f),
        &[],
        "R1",
    );
    assert!(a.fabricated.is_empty() && a.mismatches.is_empty(), "{a:?}");
    assert_eq!(a.citations.len(), 10, "{a:?}");
    let bad = brief::attest(
        &scout,
        Some(&citing(&["src/a.rs:1, src/a.rs:9"])),
        Some(&f),
        &[],
        "R1",
    );
    assert!(bad.fabricated.is_empty(), "{bad:?}");
    assert_eq!(
        bad.mismatches,
        ["citation off: src/a.rs:9 file has 3 lines"],
        "{bad:?}"
    );
}

#[test]
fn a_bad_investigate_citation_is_off_and_a_coder_citation_is_unchecked_text() {
    let (tmp, f) = cite_tree();
    std::fs::write(tmp.path().join("outside.txt"), "x\n").unwrap();
    let scout = parsed(
        &json!({"work_item": "W1", "kind": "investigate", "goal": "Map a."}),
        "scout",
    );
    let a = brief::attest(
        &scout,
        Some(&citing(&[
            "src/missing.rs:1",
            "src/a.rs:4",
            "../outside.txt:1",
        ])),
        Some(&f),
        &[],
        "R1",
    );
    assert!(a.fabricated.is_empty(), "{a:?}");
    assert_eq!(a.mismatches.len(), 3, "{a:?}");
    assert!(
        a.mismatches.iter().all(|m| m.starts_with("citation off: ")),
        "{a:?}"
    );
    let coder = brief::attest(
        &parsed(&new_brief(), "coder"),
        Some(&citing(&["src/a.rs:2"])),
        Some(&f),
        &[],
        "R1",
    );
    assert!(coder.fabricated.is_empty(), "{coder:?}");
    assert!(
        coder.uncited.is_empty() && coder.file_lines == 1,
        "{coder:?}"
    ); // D4: read evidence
    assert!(coder.mismatches.is_empty(), "{coder:?}");
}

fn review_brief() -> Brief {
    parsed(
        &json!({"work_item": "W1", "kind": "review", "goal": "Review W1."}),
        "reviewer",
    )
}

fn reviewing(v: Value) -> ChildReport {
    let mut r = json!({"work_item": "W1", "status": "done"});
    r.as_object_mut()
        .unwrap()
        .extend(v.as_object().unwrap().clone());
    brief::parse_report(&report_line(r)).unwrap().unwrap()
}

/// Feedback #51: evidence text with no E-id is never fabricated (N1).
#[test]
fn defect_evidence_text_without_an_id_is_unchecked_not_fabricated() {
    let b = review_brief();
    let r = reviewing(json!({
        "verdict": "fail", "evidence": ["E1"],
        "defects": [{"id": "D1", "where": "a.rs:1", "what": "x",
            "evidence": "the guard refused the redirect, no id"}]}));
    let a = brief::attest(&b, Some(&r), None, &[evidence("E1", 0)], "R1");
    assert!(a.fabricated.is_empty() && a.mismatches.is_empty(), "{a:?}");
    assert_eq!(a.verified, ["E1"]);
    assert!(a.clean(), "{a:?}");
    let text = a.render(None);
    assert!(!text.contains("FABRICATED"), "{text}");
    assert!(
        text.contains("1 text entries without an evidence id (not checked)"),
        "{text}"
    );
}

/// N2: an entry with no id is text; an id inside text is still cited and verified.
#[test]
fn an_id_inside_evidence_text_is_verified_and_text_without_one_is_unchecked() {
    let b = parsed(&new_brief(), "coder");
    let r = reviewing(json!({
        "evidence": ["hook refusal R6 (no id)"],
        "acceptance": [{"id": "A1", "met": true, "evidence": ["see E2 and the diff"]}]}));
    let a = brief::attest(&b, Some(&r), None, &[evidence("E2", 0)], "R1");
    assert_eq!(a.verified, ["E2"]);
    assert!(a.fabricated.is_empty() && a.mismatches.is_empty(), "{a:?}");
    assert_eq!(a.uncited, ["hook refusal R6 (no id)"]);
}

/// Review D1: an id cited inside acceptance text is exit-checked like a leading one.
#[test]
fn a_failed_run_cited_inside_acceptance_text_cannot_back_a_met_criterion() {
    let b = parsed(&new_brief(), "coder");
    for (text, exit, off) in [
        ("see E2", 1, true),
        ("E2: cargo test", 1, true),
        ("see E2", 0, false),
    ] {
        let r = reviewing(json!({
            "acceptance": [{"id": "A1", "met": true, "evidence": [text]}]}));
        let a = brief::attest(&b, Some(&r), None, &[evidence("E2", exit)], "R1");
        assert_eq!(
            a.mismatches
                .iter()
                .any(|m| m == "evidence exit 1: E2 backs A1 as met"),
            off,
            "{text:?} exit {exit}: {a:?}"
        );
    }
}

/// N3: an unissued E-id stays fabricated alone, inside text and in defect evidence.
#[test]
fn an_unissued_id_is_fabricated_wherever_it_sits() {
    let b = review_brief();
    for r in [
        json!({"evidence": ["E7"]}),
        json!({"evidence": ["see E7"]}),
        json!({"defects": [{"id": "D1", "where": "a.rs:1", "what": "x", "evidence": "E7 shows it"}]}),
    ] {
        let a = brief::attest(&b, Some(&reviewing(r)), None, &[evidence("E1", 0)], "R1");
        assert_eq!(a.fabricated, ["E7"], "{a:?}");
        assert!(!a.clean(), "{a:?}");
        assert!(
            a.render(None)
                .contains("E7 cited but not issued (FABRICATED)")
        );
    }
}

#[test]
fn a_missing_report_or_required_field_is_incomplete() {
    let b = parsed(&new_brief(), "coder");
    let a = brief::attest(&b, None, Some(&facts()), &[], "R1");
    assert_eq!(a.status, "missing");
    assert!(has(&a, "no report"), "{a:?}");
    let mut r = good_report();
    r.evidence.clear();
    r.present.retain(|k| k != "evidence");
    r.acceptance[0].evidence.clear();
    let a = brief::attest(&b, Some(&r), Some(&facts()), &[evidence("E1", 0)], "R2");
    assert_eq!(a.incomplete, ["evidence"]);
    assert!(a.render(Some(&facts())).contains("incomplete: evidence"));
    // No diff facts (not a git tree): claims are not judged, evidence still is.
    let a = brief::attest(&b, Some(&good_report()), None, &[evidence("E1", 0)], "R2");
    assert!(a.mismatches.is_empty(), "{a:?}");
    assert!(
        a.render(None)
            .contains("diff (system): not a git work tree")
    );
}

#[test]
fn a_reviewer_verdict_is_read_with_its_defects() {
    let review = json!({"work_item": "W1", "kind": "review", "goal": "Review W1."});
    let b = parsed(&review, "reviewer");
    let r = brief::parse_report(&report_line(json!({"work_item": "W1", "status": "done",
        "verdict": "fail", "evidence": ["E1"],
        "defects": [{"id": "D1", "where": "src/x/mod.rs:12", "what": "panics", "evidence": "E1"}]})))
    .unwrap()
    .unwrap();
    let a = brief::attest(&b, Some(&r), None, &[evidence("E1", 1)], "R1");
    assert_eq!(a.verdict.as_deref(), Some("fail"));
    // A reviewer's failing test run proves the defect: exit != 0 is no mismatch for a fail.
    assert!(a.mismatches.is_empty(), "{a:?}");
    assert_eq!(a.verified, ["E1"]);
}

#[test]
fn defect_fingerprints_ignore_case_spacing_and_line_numbers() {
    let d = |at: &str, what: &str| Defect {
        id: "D1".into(),
        at: at.into(),
        what: what.into(),
        evidence: String::new(),
    };
    let a = brief::defect_fp(&d("src/x/mod.rs:12", "Panics on  empty input"));
    assert_eq!(
        a,
        brief::defect_fp(&d("src/x/mod.rs:14", "panics on empty input."))
    );
    assert_ne!(
        a,
        brief::defect_fp(&d("src/x/mod.rs:12", "leaks a file handle"))
    );
    assert_ne!(
        a,
        brief::defect_fp(&d("src/y.rs:12", "panics on empty input"))
    );
}

#[test]
fn globs_overlap_unless_their_literal_prefixes_diverge() {
    for (a, b, overlap) in [
        ("src/x/**", "src/x/mod.rs", true),
        ("src/**", "src/x/**", true),
        ("src/x/**", "src/y/**", false),
        ("src/x.rs", "src/x.rs", true),
        ("src/x.rs", "src/y.rs", false),
        // A literal path against a glob is matched exactly.
        ("**/*.rs", "docs/a.md", false),
        ("**/*.rs", "src/a.rs", true),
        ("tests/x.rs", "tests/x_*.rs", false),
        ("tests/x", "tests/x.rs", false),
        ("tests/x_*", "tests/x_a.rs", true),
        ("crates/bot/**", "crates/harness/**", false),
    ] {
        assert_eq!(brief::globs_overlap(a, b), overlap, "{a} vs {b}");
        assert_eq!(brief::globs_overlap(b, a), overlap, "{b} vs {a}");
    }
}

fn spawn(name: &str, role: &str) -> Spawn {
    Spawn {
        name: name.into(),
        role: role.into(),
        profile: String::new(),
        model: "m".into(),
        cwd: String::new(),
        branch: String::new(),
    }
}

fn kind(v: &Value, kind: &str) -> Value {
    let mut v = v.clone();
    v["kind"] = json!(kind);
    if kind == "revision" {
        v["revision"] = json!({"of_report": "R1", "defects": [
            {"id": "D1", "where": "src/x/mod.rs:12", "what": "panics", "evidence": "E1"}]});
    }
    if kind.contains("review") {
        v.as_object_mut().unwrap().remove("files");
        v.as_object_mut().unwrap().remove("specialty");
    }
    v
}

fn item<'a>(nb: &'a Notebook, id: &str) -> &'a notebook::Item {
    nb.items.iter().find(|i| i.id == id).expect(id)
}

/// A session where coder-1 owns W1 (`src/x/**`) and reviewer-1 reviews it.
fn bound() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let s = tmp.path();
    for (name, role) in [("coder-1", "coder"), ("reviewer-1", "reviewer")] {
        notebook::on_spawn(s, "orchestrator", &spawn(name, role));
    }
    notebook::on_brief(
        s,
        "orchestrator",
        "coder-1",
        "coder",
        &parsed(&new_brief(), "coder"),
    );
    notebook::on_brief(
        s,
        "orchestrator",
        "reviewer-1",
        "reviewer",
        &parsed(&kind(&new_brief(), "review"), "reviewer"),
    );
    tmp
}

#[test]
fn a_brief_binds_the_item_owner_reviewer_and_scope() {
    let tmp = bound();
    let nb = notebook::load(tmp.path());
    let w1 = item(&nb, "W1");
    assert_eq!(w1.owner_agent, "coder-1");
    assert_eq!(w1.reviewer_agent, "reviewer-1");
    assert_eq!(w1.scope.write, ["src/x/**", "tests/x.rs"]);
    assert_eq!(w1.status, "in_review");
    let coder = nb.agents.iter().find(|a| a.name == "coder-1").unwrap();
    assert_eq!(coder.items, ["W1"]);
    assert!(
        nb.events
            .iter()
            .any(|e| e.kind == "brief" && e.item == "W1")
    );
    // base3 keeps no notebook.
    let other = tempfile::tempdir().unwrap();
    notebook::on_brief(
        other.path(),
        "base3",
        "coder-1",
        "coder",
        &parsed(&new_brief(), "coder"),
    );
    assert!(!notebook::file(other.path()).exists());
}

/// ROADMAP §Session reuse rules + §Multi-agent safeguards: one row per refusal.
#[test]
fn the_reuse_rules_caps_stuck_and_scope_lease_refuse_with_the_fix() {
    let tmp = bound();
    let s = tmp.path();
    let b = |v: Value, role: &str| parsed(&v, role);
    let w2 = |write: &[&str]| {
        let mut v = new_brief();
        v["work_item"] = json!("W2");
        v["files"] = json!({"write": write});
        v
    };
    // (to, role, brief, words the refusal must hold)
    let refused: Vec<(Option<&str>, &str, Brief, &[&str])> = vec![
        // A revision goes to the item's owner, never a fresh agent.
        (
            None,
            "coder",
            b(kind(&new_brief(), "revision"), "coder"),
            &["W1", "coder-1", "send_message"],
        ),
        // A revision to an agent that is not the owner.
        (
            Some("reviewer-1"),
            "coder",
            b(kind(&new_brief(), "revision"), "coder"),
            &["coder-1"],
        ),
        // A second new brief for an item that has an owner.
        (None, "coder", b(new_brief(), "coder"), &["W1", "coder-1"]),
        // A fresh reviewer for an item with one needs `reason`.
        (
            None,
            "reviewer",
            b(kind(&new_brief(), "review"), "reviewer"),
            &["reviewer-1", "reason"],
        ),
        // re_review goes to the item's reviewer.
        (
            Some("coder-1"),
            "reviewer",
            b(kind(&new_brief(), "re_review"), "reviewer"),
            &["reviewer-1"],
        ),
        // A different item to an existing agent: new work = new agent.
        (
            Some("coder-1"),
            "coder",
            b(w2(&["src/y/**"]), "coder"),
            &["W2", "new agent"],
        ),
        // Scope lease: W2's globs overlap active W1's.
        (
            None,
            "coder",
            b(w2(&["src/**"]), "coder"),
            &["W1", "src/x/**", "overlap"],
        ),
    ];
    for (to, role, brief, words) in refused {
        let err = notebook::brief_check(s, to, role, &brief)
            .expect_err(&format!("allowed: {to:?} {role} {brief:?}"));
        for w in words {
            assert!(err.contains(w), "{w:?} not in {err:?}");
        }
    }
    // Allowed: the owner's revision, the reviewer's re_review, a disjoint W2 to a new agent, a
    // fresh reviewer with a reason.
    let mut fresh = kind(&new_brief(), "review");
    fresh["reason"] = json!("fresh eyes after 2 fails");
    for (to, role, brief) in [
        (
            Some("coder-1"),
            "coder",
            b(kind(&new_brief(), "revision"), "coder"),
        ),
        (
            Some("reviewer-1"),
            "reviewer",
            b(kind(&new_brief(), "re_review"), "reviewer"),
        ),
        (None, "coder", b(w2(&["src/y/**"]), "coder")),
        (None, "reviewer", b(fresh, "reviewer")),
    ] {
        notebook::brief_check(s, to, role, &brief)
            .unwrap_or_else(|e| panic!("refused {to:?} {role}: {e}"));
    }
    // An accepted item frees its scope.
    let mut nb = notebook::load(s);
    nb.items[0].status = "accepted".into();
    notebook::save(s, &nb).unwrap();
    notebook::brief_check(s, None, "coder", &b(w2(&["src/**"]), "coder")).unwrap();
}

fn attested(work_item: &str, status: &str, verdict: Option<&str>, verified: u32) -> Attestation {
    Attestation {
        work_item: work_item.into(),
        report_id: "R1".into(),
        status: status.into(),
        verdict: verdict.map(str::to_owned),
        verified: (1..=verified).map(|n| format!("E{n}")).collect(),
        ..Attestation::default()
    }
}

fn defect(what: &str) -> Defect {
    Defect {
        id: "D1".into(),
        at: "src/x/mod.rs:12".into(),
        what: what.into(),
        evidence: "E1".into(),
    }
}

#[test]
fn reports_move_the_item_and_a_pass_unlocks_accept() {
    let tmp = bound();
    let s = tmp.path();
    notebook::on_report(
        s,
        "orchestrator",
        "coder-1",
        "coder",
        &attested("W1", "done", None, 2),
        &[],
    );
    let nb = notebook::load(s);
    let report = item(&nb, "W1").last_report.clone().expect("last_report");
    assert_eq!(
        (report.status.as_str(), report.verified_evidence),
        ("done", 2)
    );
    notebook::on_report(
        s,
        "orchestrator",
        "reviewer-1",
        "reviewer",
        &attested("W1", "done", Some("pass"), 1),
        &[],
    );
    let nb = notebook::load(s);
    let review = item(&nb, "W1").last_review.clone().expect("last_review");
    assert_eq!(review.status, "pass");
    assert_eq!(item(&nb, "W1").status, "reviewed");
    // `accept` now needs no override_reason (M5's ceiling is gone).
    let rt = tokio::runtime::Runtime::new().unwrap();
    let ctx = harness::tools::ToolCtx {
        cwd: s.to_path_buf(),
        session_dir: s.to_path_buf(),
        read_allow: vec![],
        read_allow_all: true,
    };
    use harness::tools::Tool;
    let out = rt
        .block_on(notebook::NotebookTool.call(
            json!({"action": "verdict", "item": "W1", "verdict": "accept"}),
            &ctx,
        ))
        .unwrap();
    assert!(out.contains("accepted"), "{out}");
}

#[test]
fn the_revision_cap_and_the_same_defect_twice_escalate() {
    let tmp = bound();
    let s = tmp.path();
    let revision = parsed(&kind(&new_brief(), "revision"), "coder");
    // Fail 1 and fail 2 with the same defect: stuck.
    for _ in 0..2 {
        notebook::on_report(
            s,
            "orchestrator",
            "reviewer-1",
            "reviewer",
            &attested("W1", "done", Some("fail"), 1),
            &[defect("panics on empty input")],
        );
    }
    let nb = notebook::load(s);
    assert_eq!(item(&nb, "W1").review_fails, 2);
    assert_eq!(item(&nb, "W1").status, "stuck");
    let err = notebook::brief_check(s, Some("coder-1"), "coder", &revision).unwrap_err();
    for w in ["stuck", "split", "fresh coder", "owner"] {
        assert!(err.contains(w), "{w:?} not in {err}");
    }
    // A different defect each time is no loop, but the revision cap still holds.
    let tmp = bound();
    let s = tmp.path();
    for n in 0..3 {
        notebook::on_brief(s, "orchestrator", "coder-1", "coder", &revision);
        notebook::on_report(
            s,
            "orchestrator",
            "reviewer-1",
            "reviewer",
            &attested("W1", "done", Some("fail"), 1),
            &[defect(&format!("defect {n}"))],
        );
    }
    let nb = notebook::load(s);
    assert_eq!(item(&nb, "W1").revisions, 3);
    assert_ne!(item(&nb, "W1").status, "stuck");
    let err = notebook::brief_check(s, Some("coder-1"), "coder", &revision).unwrap_err();
    assert!(err.contains("max_revisions 3"), "{err}");
}

/// ROADMAP §Revision loops: a stuck item gets one re-planned cycle (a fresh coder with a
/// consolidated brief and `reason`); stuck again, the owner is the only path.
#[test]
fn a_stuck_item_takes_one_fresh_coder_then_only_the_owner() {
    let tmp = bound();
    let s = tmp.path();
    let fail = |s: &Path| {
        notebook::on_report(
            s,
            "orchestrator",
            "reviewer-1",
            "reviewer",
            &attested("W1", "done", Some("fail"), 1),
            &[defect("panics on empty input")],
        )
    };
    fail(s);
    fail(s);
    let mut consolidated = new_brief();
    consolidated["goal"] = json!("Add a parser for the x format; empty input returns an error.");
    let fresh = parsed(&consolidated, "coder");
    // Without `reason` a stuck item still refuses a new owner.
    let err = notebook::brief_check(s, None, "coder", &fresh).unwrap_err();
    assert!(err.contains("reason"), "{err}");
    consolidated["reason"] = json!("consolidated brief after the same defect twice");
    let fresh = parsed(&consolidated, "coder");
    notebook::brief_check(s, None, "coder", &fresh).unwrap();
    notebook::on_spawn(s, "orchestrator", &spawn("coder-2", "coder"));
    notebook::on_brief(s, "orchestrator", "coder-2", "coder", &fresh);
    let nb = notebook::load(s);
    let w1 = item(&nb, "W1");
    assert_eq!(w1.owner_agent, "coder-2");
    assert_eq!((w1.revisions, w1.review_fails, w1.replanned), (0, 0, true));
    assert!(w1.defect_fps.is_empty());
    assert_eq!(w1.status, "working");
    fail(s);
    fail(s);
    let err = notebook::brief_check(s, None, "coder", &fresh).unwrap_err();
    assert!(
        err.contains("owner") && !err.contains("fresh coder"),
        "{err}"
    );
}

#[test]
fn a_child_violation_marks_it_violated_and_the_strike_limit_refuses_send_message() {
    let tmp = bound();
    let s = tmp.path();
    let revision = parsed(&kind(&new_brief(), "revision"), "coder");
    notebook::on_violation(s, "orchestrator", "coder-1", 1);
    let nb = notebook::load(s);
    let row = nb.agents.iter().find(|a| a.name == "coder-1").unwrap();
    assert_eq!((row.status.as_str(), row.strikes), ("violated", 1));
    // Strike 1: the same session may be re-briefed.
    notebook::brief_check(s, Some("coder-1"), "coder", &revision).unwrap();
    // One below the limit is still accepted; the limit itself refuses send_message.
    let limit = harness::policy_guard::child_strikes();
    notebook::on_violation(s, "orchestrator", "coder-1", limit - 1);
    notebook::brief_check(s, Some("coder-1"), "coder", &revision).unwrap();
    notebook::on_violation(s, "orchestrator", "coder-1", limit);
    let err = notebook::brief_check(s, Some("coder-1"), "coder", &revision).unwrap_err();
    let strike = format!("strike {limit}");
    for w in ["coder-1", strike.as_str(), "close"] {
        assert!(err.contains(w), "{w:?} not in {err}");
    }
}

#[test]
fn the_specialty_and_persona_overlays_reach_a_role_child_only() {
    use harness::roles::Role;
    let text = harness::prompt::brief_overlays(Role::Coder, Some("backend"), None);
    assert!(
        text.contains("Skill `specialty-backend` is active."),
        "{text}"
    );
    assert!(
        text.contains("```skills/specialty-backend/SKILL.md"),
        "{text}"
    );
    let text = harness::prompt::brief_overlays(Role::Reviewer, None, Some("design_critic"));
    assert!(text.starts_with("# Reviewer persona"), "{text}");
    let persona = include_str!("../../../assets/egm/agents/design_critic.md").replace("\r\n", "\n");
    let body = persona.split("\n---\n").nth(1).unwrap_or(&persona).trim();
    assert!(
        text.replace("\r\n", "\n").contains(&body[..200]),
        "verbatim persona body:\n{text}"
    );
    assert_eq!(harness::prompt::brief_overlays(Role::Coder, None, None), "");
    assert_eq!(
        harness::prompt::brief_overlays(Role::Coder, Some("mobile"), Some("nobody")),
        ""
    );
}

#[test]
fn resume_renders_the_state_check_block() {
    let mut v = kind(&new_brief(), "resume");
    let b = parsed(&v, "coder");
    let text = brief::render(&b, "coder", 1);
    assert!(text.starts_with("# Brief W1 — coder (resume)"), "{text}");
    let check = text
        .find("ended without a report (infra error)")
        .expect(&text);
    assert!(text[check..].contains("git status --short"), "{text}");
    assert!(
        text[check..].contains("Do not redo committed steps."),
        "{text}"
    );
    assert!(check < text.find("## Goal").unwrap(), "{text}");
    // A bare resume parses (no goal) and the stored brief fills the rest.
    v = json!({"work_item": "W1", "kind": "resume"});
    let mut bare = parsed(&v, "coder");
    bare.fill_from(&parsed(&new_brief(), "coder"));
    let text = brief::render(&bare, "coder", 1);
    assert!(text.contains("Add a parser for the x format."), "{text}");
    assert!(
        text.contains("src/x/**") && text.contains("A1 x parses"),
        "{text}"
    );
    assert!(brief::parse(&json!({"work_item": "W1", "kind": "new"}), "coder").is_err());
}

#[test]
fn merge_scope_keeps_the_stored_write_globs_first_and_dedups() {
    let stored = parsed(&new_brief(), "coder");
    let mut v = kind(&new_brief(), "revision");
    v["files"] = json!({"write": ["tests/x.rs", "docs/x.md"]});
    let mut revision = parsed(&v, "coder");
    assert_eq!(revision.merge_scope(&stored), 1);
    assert_eq!(
        revision.files.write,
        ["src/x/**", "tests/x.rs", "docs/x.md"]
    );
    assert_eq!(revision.merge_scope(&stored), 0);
}

#[test]
fn a_resume_counts_a_death_not_a_revision() {
    let tmp = bound();
    let s = tmp.path();
    let resume = parsed(&json!({"work_item": "W1", "kind": "resume"}), "coder");
    notebook::brief_check(s, Some("coder-1"), "coder", &resume).unwrap();
    notebook::on_brief(s, "orchestrator", "coder-1", "coder", &resume);
    let nb = notebook::load(s);
    let w1 = item(&nb, "W1");
    assert_eq!((w1.deaths, w1.revisions, w1.review_fails), (1, 0, 0));
    assert_eq!(w1.status, "working");
    let digest = notebook::digest(&nb, 0, 2000);
    assert!(digest.contains("deaths"), "{digest}");
}

#[test]
fn resume_is_refused_after_a_report_or_at_three_deaths() {
    let tmp = bound();
    let s = tmp.path();
    let dir = harness::tools::agents::agents_dir(s).join("coder-1");
    let record = |seq: u32| {
        brief::write_record(
            &dir,
            &brief::BriefRecord {
                brief: parsed(&new_brief(), "coder"),
                role: "coder".into(),
                seq,
                ..brief::BriefRecord::default()
            },
        )
    };
    let resume = parsed(&json!({"work_item": "W1", "kind": "resume"}), "coder");
    // R1 reported: a resume is a free revision, refused.
    record(1);
    notebook::on_report(
        s,
        "orchestrator",
        "coder-1",
        "coder",
        &attested("W1", "done", None, 1),
        &[],
    );
    let err = notebook::brief_check(s, Some("coder-1"), "coder", &resume).unwrap_err();
    assert!(
        err.contains(
            "resume only follows a run that died without a report; use revision for defects"
        ),
        "{err}"
    );
    // A new new-run (R2) died without a report: three resumes, the fourth is refused.
    for seq in 2..5 {
        record(seq);
        notebook::brief_check(s, Some("coder-1"), "coder", &resume).unwrap();
        notebook::on_brief(s, "orchestrator", "coder-1", "coder", &resume);
    }
    let err = notebook::brief_check(s, Some("coder-1"), "coder", &resume).unwrap_err();
    assert!(
        err.contains("3 infra deaths on W1: close the agent and brief a new one, or ask the owner"),
        "{err}"
    );
    // Another agent, or no agent, cannot take it.
    assert!(notebook::brief_check(s, None, "coder", &resume).is_err());
}

#[test]
fn file_line_citations_are_counted_as_read_evidence() {
    let b = parsed(&new_brief(), "coder");
    let r = citing(&[
        "src/a.rs:2",
        "src/a.rs:1-3 handles X",
        "hook refusal R6 (no id)",
    ]);
    let a = brief::attest(&b, Some(&r), None, &[], "R1");
    assert_eq!(a.file_lines, 2, "{a:?}");
    assert_eq!(a.uncited, ["hook refusal R6 (no id)"]);
    assert!(a.fabricated.is_empty() && a.mismatches.is_empty(), "{a:?}");
    assert!(
        a.render(None)
            .contains("2 file:line citations (not checked)")
    );
}

fn digest_record() -> brief::BriefRecord {
    brief::BriefRecord {
        brief: parsed(&new_brief(), "coder"),
        role: "coder".into(),
        seq: 2,
        ..Default::default()
    }
}

#[test]
fn an_evidence_entry_is_one_line_with_the_line_count() {
    let mut e = evidence("E4", 0);
    e.command = format!("python - <<'EOF'\n{}\nprint(1)\nEOF", "x".repeat(300));
    let b = parsed(&new_brief(), "coder");
    let long = Evidence {
        command: format!("{}\nsecond", "c".repeat(300)),
        ..evidence("E5", 0)
    };
    let r = json!({"work_item": "W1", "status": "done", "evidence": ["E4", "E5"]});
    let rep = brief::parse_report(&report_line(r)).unwrap().unwrap();
    let a = brief::attest(&b, Some(&rep), None, &[e, long], "R1");
    assert_eq!(
        a.verified_lines[0],
        "E4 exit 0 `python - <<'EOF'` +3 lines: test result: ok"
    );
    let one = &a.verified_lines[1];
    assert!(!one.contains('\n') && one.contains(" +1 lines"), "{one}");
    assert!(
        one.contains(&"c".repeat(90)) && !one.contains(&"c".repeat(101)),
        "{one}"
    );
}

#[test]
fn a_report_result_becomes_a_digest_and_the_full_text_is_kept() {
    let r = json!({"work_item": "W1", "status": "done", "notes": "n",
        "acceptance": [{"id": "A1", "met": true, "evidence": ["E4", "E9"]},
                       {"id": "A2", "met": false, "evidence": []}],
        "evidence": ["E4"]});
    let text = format!(
        "Did the work.\nSecond line.\n\n{}\n{}",
        "filler ".repeat(2000),
        report_line(r)
    );
    let d = brief::result_digest(&text, &digest_record(), "coder-1", None).unwrap();
    assert!(d.chars().count() < 1500 && d.len() < text.len() / 5, "{d}");
    for part in [
        "Report W1/R2 (coder): status done; verdict -",
        "acceptance: A1 met E4,E9; A2 NOT met (no evidence)",
        "defects: -",
        "summary: Did the work. Second line.",
        "full text: agents/coder-1/result-R2.md",
    ] {
        assert!(d.contains(part), "{part:?} not in:\n{d}");
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = brief::store_result(tmp.path(), 2, &text).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert!(path.ends_with("result-R2.md"));
    // Written once: other text never replaces it.
    assert!(brief::store_result(tmp.path(), 2, "other").is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    // Mismatch lines cap at 10 plus a count.
    let block = format!(
        "attestation W1/R2: status done; mismatches: 12\n{}\nChecked",
        (0..12)
            .map(|i| format!("- m{i}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let s = brief::short_attestation(&block);
    assert!(
        s.contains("- m9") && !s.contains("- m10") && s.contains("(+2 more)\nChecked"),
        "{s}"
    );
}

#[test]
fn a_result_without_a_report_line_is_kept_whole() {
    let rec = digest_record();
    assert_eq!(
        brief::result_digest("just prose", &rec, "coder-1", None),
        None
    );
    let bad = format!("x\n{REPORT_MARKER} {{not json");
    assert_eq!(brief::result_digest(&bad, &rec, "coder-1", None), None);
}

#[test]
fn the_orchestrator_copy_drops_symbols_and_command_text() {
    let b = parsed(&new_brief(), "coder");
    let cmd = "cargo test -p harness --test all brief:: ; echo `x`; echo y";
    let mk = |id: &str, last: &str| Evidence {
        command: cmd.into(),
        last_line: last.into(),
        ..evidence(id, 0)
    };
    let ev = [
        mk("E1", &"t".repeat(200)),
        mk("E2", ""),
        mk("E3", "test result: ok"),
    ];
    let r = json!({"work_item": "W1", "status": "done", "evidence": ["E1", "E2", "E3", "E99"]});
    let rep = brief::parse_report(&report_line(r)).unwrap().unwrap();
    let mut f = facts();
    f.symbols = (0..30).map(|i| format!("module::Symbol{i}")).collect();
    let a = brief::attest(&b, Some(&rep), Some(&f), &ev, "R1");
    let full = a.render(Some(&f));
    assert!(
        full.contains("symbols (codegraph):") && full.contains(cmd),
        "{full}"
    );
    let s = a.render_short(Some(&f));
    // Mismatch lines (`- symbol not listed ...`) stay; only the header line is judged here.
    let head = s.lines().next().unwrap();
    assert!(
        !head.contains("symbols (codegraph)") && !head.contains("Symbol1"),
        "{s}"
    );
    assert!(!head.contains("cargo test") && !head.contains('`'), "{s}");
    for part in [
        format!("E1 exit 0: {}", "t".repeat(79)),
        "E2 exit 0 (verified)".to_owned(),
        "E3 exit 0: test result: ok (verified)".to_owned(),
        "E99 cited but not issued (FABRICATED)".to_owned(),
    ] {
        assert!(
            head.contains(&part),
            "{part:?} not in:
{s}"
        );
    }
    assert!(!head.contains(&"t".repeat(80)), "{s}");
    assert!(
        head.len() * 2 <= full.lines().next().unwrap().len(),
        "{head}
{full}"
    );
}

/// RG.6: the violation line keeps the shell kind, so the rebuilt Blocked action is `shell:<kind>`;
/// a line without the field (older sessions) still parses and routes by class.
#[test]
fn a_violation_line_keeps_the_shell_kind_and_an_old_line_still_parses() {
    let tmp = tempfile::tempdir().unwrap();
    let writer = common::policy::Role::Coder;
    let push = harness::policy_guard::Refusal {
        role: writer,
        tool: "run_terminal_command".into(),
        paths: vec!["feat".into()],
        classes: vec![common::policy::Class::Vcs],
        reason: "reworded".into(),
        kind: Some("shell:child_push"),
        layer: 3,
        restored: false,
        quarantined: false,
    };
    harness::policy_guard::record(tmp.path(), writer, "coder", &push, &json!({}));
    let hard = brief::system_blocked(tmp.path(), writer, true);
    assert_eq!(hard.len(), 1, "{hard:?}");
    assert_eq!(hard[0].action, "shell:child_push");
    // Old line: no kind, no reason.
    let old = tempfile::tempdir().unwrap();
    let file = harness::policy_guard::violations_file(old.path());
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        file,
        "{\"layer\":2,\"tool\":\"write_file\",\"paths\":[\"src/a.rs\"],\"classes\":[\"source\"]}
",
    )
    .unwrap();
    let hard = brief::system_blocked(old.path(), common::policy::Role::Writer, true);
    assert_eq!(hard[0].action, "write:source", "{hard:?}");
}
