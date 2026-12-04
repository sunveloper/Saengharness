//! Sloppy guard markers,
//! debug leftovers, bare except + pass, "code changed, no test touched", the file-type scoping,
//! untracked-file attribution and `repo_changed_since`.
//!
//! The marker samples below are what the guard hunts for; this file's basename is in
//! `SELF_EXEMPT_BASENAMES`, so it never flags itself.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use bot::sloppy_guard::{
    self as sg, Baseline, ByFile, Limits, MISSING_TESTS_MIN_ADDED_LINES, SELF_EXEMPT_BASENAMES,
    findings_for_added_lines, is_ignored_path, is_source_path, is_test_path, iter_added_lines,
    missing_tests_finding,
};
use tempfile::TempDir;

fn diff_at(path: &str, added: &[&str], start: usize) -> String {
    let body: Vec<String> = added.iter().map(|l| format!("+{l}")).collect();
    format!(
        "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -0,0 +{start},{} @@\n{}\n",
        added.len(),
        body.join("\n")
    )
}

fn diff(path: &str, added: &[&str]) -> String {
    diff_at(path, added, 1)
}

fn by_file(diffs: &[String]) -> ByFile {
    let mut out = ByFile::new();
    for text in diffs {
        for (file, line, content) in iter_added_lines(text) {
            out.entry(file).or_default().push((line, content));
        }
    }
    out
}

fn scan_one(path: &str, lines: &[&str]) -> Vec<String> {
    findings_for_added_lines(&by_file(&[diff(path, lines)]))
}

fn code_lines(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("    x = {i}")).collect()
}

fn refs(lines: &[String]) -> Vec<&str> {
    lines.iter().map(String::as_str).collect()
}

// ── test-path classification ──

#[test]
fn recognises_test_paths() {
    for path in [
        "tests/test_thing.py",
        "test/test_thing.py",
        "src/thing_test.go",
        "src/thing.test.ts",
        "src/thing.spec.ts",
        "app/__tests__/thing.tsx",
    ] {
        assert!(is_test_path(path), "{path}");
    }
}

#[test]
fn does_not_mistake_ordinary_paths_for_tests() {
    for path in [
        "bot/lead.py",
        "src/latest.ts",
        "src/latest_thing.py",
        "src/fastest_path.go",
        "docs/testing.md",
        "contest/main.go",
    ] {
        assert!(!is_test_path(path), "{path}");
    }
}

// ── which check applies to which file ──

#[test]
fn source_files_are_scanned() {
    for path in [
        "bot/lead.py",
        "src/app.tsx",
        "main.go",
        "lib.rs",
        "run.sh",
        "index.html",
        "styles.css",
        "schema.sql",
        "Makefile",
        "Dockerfile.prod",
    ] {
        assert!(is_source_path(path), "{path}");
    }
}

#[test]
fn prose_and_data_files_are_not_scanned() {
    for path in [
        "README.md",
        "TODO.md",
        "prompt-eval-suite/kanban.md",
        "data/fixture.json",
        "notes.txt",
        "config.example.toml",
        "docs/changelog.rst",
        "board.csv",
    ] {
        assert!(!is_source_path(path), "{path}");
    }
}

#[test]
fn marker_opening_a_comment_or_followed_by_colon_is_a_leftover() {
    for line in [
        "# TODO: come back to this",
        "    # FIXME handle the empty case",
        "x = 1  # XXX broken",
        "TODO: a bare line marker",
        "raise NotImplementedError(\"TODO: implement\")",
    ] {
        assert!(!scan_one("a.py", &[line]).is_empty(), "should flag: {line}");
    }
}

#[test]
fn marker_mentioned_mid_sentence_is_not_a_leftover() {
    for line in [
        "# a JSON fixture may legitimately contain TODO, and that is fine",
        "    the word TODO in prose is content, not a leftover",
        "# a Dockerfile with a leftover FIXME is a real finding.",
        "names = [\"TODO.md\", \"README.md\"]",
    ] {
        assert_eq!(scan_one("a.py", &[line]), Vec::<String>::new(), "{line}");
    }
}

#[test]
fn the_guard_does_not_scan_itself() {
    for path in [
        "crates/bot/src/sloppy_guard.rs",
        "crates/bot/tests/sloppy_guard.rs",
        "tests/smoke_sloppy_guard.rs",
    ] {
        assert!(!is_source_path(path), "{path}");
        assert!(scan_one(path, &["// TODO: sample"]).is_empty(), "{path}");
    }
}

#[test]
fn self_exemption_is_two_exact_names_not_a_convention() {
    assert_eq!(
        SELF_EXEMPT_BASENAMES,
        ["sloppy_guard.rs", "smoke_sloppy_guard.rs"]
    );
    assert!(is_source_path("bot/peak_gate.rs"));
    assert!(is_source_path("bot/verify_gate.rs"));
}

#[test]
fn marker_in_a_prompt_document_is_not_a_finding() {
    assert!(
        scan_one(
            "prompt-eval-suite/kanban.md",
            &["- Never write `// TODO` or similar."]
        )
        .is_empty()
    );
}

#[test]
fn marker_in_source_is_still_a_finding() {
    let findings = scan_one("bot/thing.py", &["# TODO: come back to this"]);
    assert_eq!(findings, ["bot/thing.py:1: # TODO: come back to this"]);
}

#[test]
fn debug_leftovers_are_flagged_in_their_own_language() {
    for (path, line) in [
        ("a.py", "print(\"x\")"),
        ("a.js", "console.log(\"x\")"),
        ("a.ts", "debugger"),
        ("a.rs", "dbg!(x)"),
        ("a.go", "fmt.Println(\"x\")"),
        ("A.java", "System.out.println(\"x\")"),
        ("A.cs", "Console.WriteLine(\"x\")"),
        ("a.php", "var_dump($x)"),
    ] {
        let findings = scan_one(path, &[line]);
        assert_eq!(
            findings,
            [format!("{path}:1: debug leftover — {line}")],
            "{path}"
        );
    }
}

#[test]
fn debug_patterns_do_not_cross_languages() {
    for (path, line) in [
        ("a.go", "print(\"x\")"),
        ("a.py", "console.log(\"x\")"),
        ("a.rs", "println!(\"x\")"),
        ("a.py", "logger.debug(\"x\")"),
    ] {
        assert!(scan_one(path, &[line]).is_empty(), "{path}: {line}");
    }
}

#[test]
fn bare_except_with_pass_is_flagged_in_python() {
    assert_eq!(
        scan_one("a.py", &["except:", "    pass"]),
        ["a.py:1-2: bare except swallowed with pass"]
    );
    assert_eq!(
        scan_one("a.py", &["except Exception:", "    pass"]),
        ["a.py:1-2: bare except swallowed with pass"]
    );
}

#[test]
fn bare_except_pattern_is_not_applied_outside_python() {
    assert!(scan_one("notes.sql", &["except:", "    pass"]).is_empty());
}

#[test]
fn generated_and_vendored_paths_are_skipped() {
    for path in [
        "dist/app.min.js",
        "node_modules/pkg/index.js",
        "package-lock.json",
        "Cargo.lock",
        "static/app.js.map",
        "db/migrations/0004_add_col.py",
        "build/out.js",
        "vendor/lib.go",
    ] {
        assert!(is_ignored_path(path), "{path}");
        assert!(scan_one(path, &["// TODO"]).is_empty(), "{path}");
    }
}

#[test]
fn ignored_names_match_as_suffixes_not_substrings() {
    for path in ["src/foo.mapper.py", "src/unlock.js", "src/sitemap.py"] {
        assert!(!is_ignored_path(path), "{path}");
    }
}

#[test]
fn windows_separators_classify_the_same() {
    assert!(is_test_path("tests\\test_thing.py"));
    assert!(is_ignored_path("node_modules\\pkg\\index.js"));
}

#[test]
fn conftest_counts_as_a_test_file() {
    let code = code_lines(MISSING_TESTS_MIN_ADDED_LINES);
    let map = by_file(&[
        diff("bot/thing.py", &refs(&code)),
        diff("tests/conftest.py", &["import pytest"]),
    ]);
    assert_eq!(missing_tests_finding(&map), None);
}

// ── code changed, no test touched ──

#[test]
fn flags_substantial_code_change_with_no_test() {
    let code = code_lines(MISSING_TESTS_MIN_ADDED_LINES);
    let map = by_file(&[diff("bot/thing.py", &refs(&code))]);
    assert_eq!(
        missing_tests_finding(&map).as_deref(),
        Some("no test file was added or updated for 10 new code lines in: bot/thing.py")
    );
}

#[test]
fn quiet_when_a_test_file_was_touched() {
    let code = code_lines(MISSING_TESTS_MIN_ADDED_LINES);
    let map = by_file(&[
        diff("bot/thing.py", &refs(&code)),
        diff("tests/test_thing.py", &["def test_x(): pass"]),
    ]);
    assert_eq!(missing_tests_finding(&map), None);
}

#[test]
fn quiet_for_a_small_change() {
    let code = code_lines(2);
    assert_eq!(
        missing_tests_finding(&by_file(&[diff("bot/thing.py", &refs(&code))])),
        None
    );
}

#[test]
fn quiet_for_docs_and_config_only() {
    let prose: Vec<String> = (0..40).map(|i| format!("line {i}")).collect();
    let map = by_file(&[
        diff("README.md", &refs(&prose)),
        diff("config.example.toml", &["FOO=1"]),
    ]);
    assert_eq!(missing_tests_finding(&map), None);
}

#[test]
fn quiet_for_markup_and_styling_only() {
    let html: Vec<String> = (0..30).map(|i| format!("<p>{i}</p>")).collect();
    let css: Vec<String> = (0..30)
        .map(|i| format!(".c{i} {{ color: red; }}"))
        .collect();
    let map = by_file(&[
        diff("index.html", &refs(&html)),
        diff("styles.css", &refs(&css)),
        diff("deploy.sh", &["set -e"; 15]),
    ]);
    assert_eq!(missing_tests_finding(&map), None);
}

#[test]
fn quiet_for_generated_code_only() {
    let js: Vec<String> = (0..50).map(|i| format!("var x{i}=1;")).collect();
    assert_eq!(
        missing_tests_finding(&by_file(&[diff("dist/bundle.js", &refs(&js))])),
        None
    );
}

#[test]
fn quiet_when_only_tests_changed() {
    let code = code_lines(40);
    assert_eq!(
        missing_tests_finding(&by_file(&[diff("tests/test_thing.py", &refs(&code))])),
        None
    );
}

#[test]
fn finding_lists_at_most_five_files_then_counts_the_rest() {
    let code = code_lines(3);
    let diffs: Vec<String> = (0..8)
        .map(|i| diff(&format!("src/f{i}.ts"), &refs(&code)))
        .collect();
    assert_eq!(
        missing_tests_finding(&by_file(&diffs)).as_deref(),
        Some(
            "no test file was added or updated for 24 new code lines in: \
             src/f0.ts, src/f1.ts, src/f2.ts, src/f3.ts, src/f4.ts (+3 more)"
        )
    );
}

#[test]
fn missing_tests_finding_rides_last_in_the_findings() {
    let mut lines = code_lines(MISSING_TESTS_MIN_ADDED_LINES);
    lines.push("# TODO: later".into());
    let findings = findings_for_added_lines(&by_file(&[diff("bot/thing.py", &refs(&lines))]));
    assert_eq!(findings.len(), 2);
    assert_eq!(findings[0], "bot/thing.py:11: # TODO: later");
    assert!(findings[1].starts_with("no test file was added or updated for 11 new code lines"));
}

#[test]
fn long_lines_are_cut_to_120_chars() {
    let line = format!("# TODO: {}", "x".repeat(200));
    let findings = scan_one("a.py", &[&line]);
    assert_eq!(findings, [format!("a.py:1: {}", &line[..120])]);
}

// ── diff parsing ──

#[test]
fn added_lines_carry_real_line_numbers() {
    assert_eq!(
        iter_added_lines(&diff_at("a.py", &["one", "two"], 10)),
        [
            ("a.py".to_string(), 10, "one".to_string()),
            ("a.py".to_string(), 11, "two".to_string())
        ]
    );
}

#[test]
fn file_headers_are_not_treated_as_added_lines() {
    let parsed = iter_added_lines(&diff("a.py", &["only"]));
    let contents: Vec<&str> = parsed.iter().map(|(_, _, c)| c.as_str()).collect();
    assert_eq!(contents, ["only"]);
}

// ── untracked files (real git repo) ──

fn git(repo: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn git_repo() -> (TempDir, std::path::PathBuf) {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path().join("gitrepo");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["config", "user.email", "t@example.com"]);
    git(&root, &["config", "user.name", "t"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    write(&root, "seed.py", "SEED = 1\n");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "seed"]);
    (tmp, root)
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, text).unwrap();
}

fn code(n: usize) -> String {
    (0..n).map(|i| format!("VALUE_{i} = {i}\n")).collect()
}

fn scan(root: &Path, baseline: &Baseline) -> Vec<String> {
    sg::scan(root, baseline)
}

#[test]
fn a_new_untracked_test_file_silences_the_missing_test_finding() {
    let (_tmp, root) = git_repo();
    let baseline = sg::capture_baseline(&root);
    write(&root, "seed.py", &code(30));
    write(&root, "test_seed.py", "def test_seed():\n    assert True\n");
    let findings = scan(&root, &baseline);
    assert!(
        !findings.iter().any(|f| f.contains("no test file")),
        "{findings:?}"
    );
}

#[test]
fn untracked_code_with_no_test_is_still_flagged() {
    let (_tmp, root) = git_repo();
    let baseline = sg::capture_baseline(&root);
    write(&root, "feature.py", &code(30));
    let findings = scan(&root, &baseline);
    assert_eq!(
        findings,
        ["no test file was added or updated for 30 new code lines in: feature.py"]
    );
}

#[test]
fn markers_inside_an_untracked_file_are_found() {
    let (_tmp, root) = git_repo();
    let baseline = sg::capture_baseline(&root);
    write(
        &root,
        "new_mod.py",
        "def f():\n    # TODO: finish this\n    return 1\n",
    );
    assert_eq!(
        scan(&root, &baseline),
        ["new_mod.py:2: # TODO: finish this"]
    );
}

#[test]
fn an_untracked_file_present_before_the_job_is_not_attributed_to_it() {
    let (_tmp, root) = git_repo();
    write(
        &root,
        "old_leftover.py",
        "def g():\n    # FIXME: someone else's problem\n    return 2\n",
    );
    let baseline = sg::capture_baseline(&root);
    assert_eq!(scan(&root, &baseline), Vec::<String>::new());
}

#[test]
fn new_lines_added_to_a_pre_existing_untracked_file_do_count() {
    let (_tmp, root) = git_repo();
    write(&root, "draft.py", "A = 1\n");
    let baseline = sg::capture_baseline(&root);
    write(&root, "draft.py", "A = 1\n# TODO: left behind\n");
    assert_eq!(scan(&root, &baseline), ["draft.py:2: # TODO: left behind"]);
}

#[test]
fn gitignored_files_are_never_read() {
    let (_tmp, root) = git_repo();
    write(&root, ".gitignore", "secret/\n");
    git(&root, &["add", ".gitignore"]);
    git(&root, &["commit", "-qm", "ignore"]);
    write(&root, "secret/leak.py", "# TODO: ignored\n");
    let added = sg::untracked_added_lines(&root, Limits::default());
    assert!(
        !added.iter().any(|(f, _, _)| f.contains("leak")),
        "{added:?}"
    );
}

#[test]
fn non_source_untracked_files_are_not_read() {
    let (_tmp, root) = git_repo();
    write(&root, "notes.md", "# TODO: prose, not code\n");
    std::fs::write(root.join("blob.bin"), b"\x00\x01\x02").unwrap();
    assert!(sg::untracked_added_lines(&root, Limits::default()).is_empty());
}

#[test]
fn an_oversized_untracked_file_is_skipped() {
    let (_tmp, root) = git_repo();
    write(&root, "huge.py", &code(50));
    let limits = Limits {
        max_bytes: 10,
        ..Limits::default()
    };
    assert!(sg::untracked_added_lines(&root, limits).is_empty());
}

#[test]
fn the_file_count_ceiling_holds() {
    let (_tmp, root) = git_repo();
    for i in 0..5 {
        write(&root, &format!("mod{i}.py"), "X = 1\n");
    }
    let limits = Limits {
        max_files: 2,
        ..Limits::default()
    };
    let files: std::collections::BTreeSet<String> = sg::untracked_added_lines(&root, limits)
        .into_iter()
        .map(|(f, _, _)| f)
        .collect();
    assert_eq!(files.len(), 2);
}

#[test]
fn a_non_repo_path_scans_clean() {
    let tmp = TempDir::new().unwrap();
    let plain = tmp.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    write(&plain, "x.py", "# TODO: nope\n");
    assert!(sg::untracked_added_lines(&plain, Limits::default()).is_empty());
    let missing = tmp.path().join("gone");
    assert!(scan(&missing, &sg::capture_baseline(&missing)).is_empty());
}

// ── baseline shape ──

#[test]
fn baseline_holds_head_diff_and_untracked() {
    let (_tmp, root) = git_repo();
    write(&root, "seed.py", "SEED = 2\n");
    write(&root, "draft.py", "A = 1\nA = 1\n");
    let baseline = sg::capture_baseline(&root);
    assert_eq!(baseline.head.as_deref().map(str::len), Some(40));
    assert!(baseline.working_diff.contains("+SEED = 2"));
    let counts: BTreeMap<String, usize> = [("A = 1".to_string(), 2)].into();
    assert_eq!(baseline.untracked.get("draft.py"), Some(&counts));
}

#[test]
fn a_baseline_without_untracked_is_still_accepted() {
    // A 2-tuple baseline: "nothing untracked was known beforehand".
    let (_tmp, root) = git_repo();
    let full = sg::capture_baseline(&root);
    let old = Baseline {
        untracked: Default::default(),
        ..full
    };
    write(&root, "fresh.py", "# TODO: new\n");
    assert_eq!(scan(&root, &old), ["fresh.py:1: # TODO: new"]);
}

#[test]
fn git_output_is_decoded_as_utf8() {
    let (_tmp, root) = git_repo();
    let thai = "# ห้ามลืมแก้\n";
    write(&root, "thai.py", &format!("{thai}A = 1\n"));
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "thai"]);
    write(&root, "thai.py", &format!("{thai}A = 2\n"));
    let diff = sg::run_git(&root, &["diff"]);
    assert!(diff.contains("A = 2"), "{diff:?}");
    assert!(diff.contains("ห้ามลืมแก้"), "{diff:?}");
}

#[test]
fn a_marker_survives_next_to_non_ascii_content() {
    let (_tmp, root) = git_repo();
    let baseline = sg::capture_baseline(&root);
    write(&root, "mixed.py", "# คำอธิบายภาษาไทย\n# TODO: ยังไม่เสร็จ\n");
    assert_eq!(scan(&root, &baseline), ["mixed.py:2: # TODO: ยังไม่เสร็จ"]);
}

// ── repo_changed_since: the verify gate's untouched-repo skip ──

#[test]
fn an_untouched_repo_reads_as_unchanged() {
    let (_tmp, root) = git_repo();
    let baseline = sg::capture_baseline(&root);
    assert!(!sg::repo_changed_since(&root, Some(&baseline)));
}

#[test]
fn a_pre_existing_dirty_tree_left_alone_reads_as_unchanged() {
    let (_tmp, root) = git_repo();
    write(&root, "seed.py", "SEED = 2\n");
    let baseline = sg::capture_baseline(&root);
    assert!(!sg::repo_changed_since(&root, Some(&baseline)));
}

#[test]
fn an_edited_tracked_file_reads_as_changed() {
    let (_tmp, root) = git_repo();
    let baseline = sg::capture_baseline(&root);
    write(&root, "seed.py", "SEED = 2\n");
    assert!(sg::repo_changed_since(&root, Some(&baseline)));
}

#[test]
fn a_staged_edit_reads_as_changed() {
    let (_tmp, root) = git_repo();
    let baseline = sg::capture_baseline(&root);
    write(&root, "seed.py", "SEED = 2\n");
    git(&root, &["add", "-A"]);
    assert!(sg::repo_changed_since(&root, Some(&baseline)));
}

#[test]
fn a_new_untracked_file_reads_as_changed() {
    let (_tmp, root) = git_repo();
    let baseline = sg::capture_baseline(&root);
    write(&root, "new.py", "X = 1\n");
    assert!(sg::repo_changed_since(&root, Some(&baseline)));
}

#[test]
fn a_new_commit_reads_as_changed() {
    let (_tmp, root) = git_repo();
    let baseline = sg::capture_baseline(&root);
    write(&root, "seed.py", "SEED = 2\n");
    git(&root, &["commit", "-qam", "edit"]);
    assert!(sg::repo_changed_since(&root, Some(&baseline)));
}

#[test]
fn no_baseline_or_no_head_reads_as_changed() {
    let tmp = TempDir::new().unwrap();
    assert!(sg::repo_changed_since(tmp.path(), None));
    assert!(sg::repo_changed_since(
        tmp.path(),
        Some(&Baseline::default())
    ));
}

// ── attribution on the commit path ──

#[test]
fn committing_lines_that_predate_the_job_attributes_nothing_to_it() {
    let (_tmp, root) = git_repo();
    write(&root, "seed.py", "SEED = 1\nprint(\"old tracked\")\n");
    write(&root, "cli.py", "print(\"old untracked\")\n");
    let baseline = sg::capture_baseline(&root);
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "commit earlier work"]);
    assert_eq!(sg::added_lines_since(&root, &baseline), ByFile::new());
    assert!(scan(&root, &baseline).is_empty());
}

#[test]
fn new_lines_the_job_writes_and_commits_are_still_its_own() {
    let (_tmp, root) = git_repo();
    write(&root, "cli.py", "print(\"old untracked\")\n");
    let baseline = sg::capture_baseline(&root);
    write(
        &root,
        "cli.py",
        "print(\"old untracked\")\nprint(\"debug new\")\n",
    );
    write(&root, "seed.py", "SEED = 1\n# TODO: new\n");
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "job work"]);
    let expected: ByFile = [
        (
            "cli.py".to_string(),
            vec![(2, "print(\"debug new\")".to_string())],
        ),
        ("seed.py".to_string(), vec![(2, "# TODO: new".to_string())]),
    ]
    .into();
    assert_eq!(sg::added_lines_since(&root, &baseline), expected);
}

// ── the owner notice is gone (owner 2026-11-21) ──

/// A turn with findings posts no notice: `post_turn` still runs the scan (the turn's own `TODO`
/// is a finding) and settles unverified, yet nothing notice-shaped reaches the channel — no
/// ⏸️/🧹 headline and no notice button. The one thing it posts is the `llm_feedback` card, since
/// the turn moved the tree (owner 2026-11-21).
#[tokio::test]
async fn a_turn_with_findings_posts_no_notice() {
    use std::sync::Arc;

    use bot::cards::Cards;
    use bot::post_turn::{self, PostTurn, Turn};

    let dir = TempDir::new().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);
    write(&repo, "src/app.py", "x = 1\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "init"]);

    let baseline = sg::capture_baseline(&repo);
    write(&repo, "src/app.py", "x = 1  # TODO finish\n");
    let findings = sg::scan(&repo, &baseline);
    assert!(
        findings.iter().any(|m| m.contains("TODO finish")),
        "the turn's own marker is a finding: {findings:?}"
    );

    let fake = crate::fake::Fake::new();
    let cards = Arc::new(Cards::new(
        common::store::open(&dir.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap(),
    ));
    let (tx, rx) = tokio::sync::oneshot::channel();
    post_turn::start(
        Arc::new(PostTurn::scan_only()),
        crate::fake::out(&fake),
        cards,
        Turn {
            job: "sloppy-notice".into(),
            channel: crate::fake::channel(),
            repo,
            baseline,
            held: Box::new(|| false),
            offer_feedback: true,
        },
        Box::new(move |verdict| {
            if tx.send(verdict).is_err() {
                eprintln!("the test body returned before the check settled");
            }
        }),
    );
    assert_eq!(rx.await.expect("the check settles"), None);
    let state = fake.lock();
    let sent = state.sent_contents();
    assert!(
        !sent.iter().any(|text| text.contains("sloppy guard")),
        "a sloppy-guard notice went out: {sent:?}"
    );
    // Owner 2026-11-21: the only thing this check posts is the feedback card — the turn moved
    // the tree, which is "real work" for `llm_feedback` (no model call, one button).
    assert_eq!(
        sent,
        [bot::llm_feedback::card().content],
        "the check sent {sent:?}"
    );
}
