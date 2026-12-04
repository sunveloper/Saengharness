//! Path-scoped rules for fix rounds (M6.5). A tempdir filesystem; no real repo is touched.

use std::cell::Cell;
use std::fs;
use std::path::Path;

use bot::path_rules::{
    find_rule_files, matching_rules, parse_front_matter, path_matches, rules_block, rules_for_job,
    touched_rules,
};
use tempfile::TempDir;

fn globs(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

// ── parse_front_matter ───────────────────────────────────────────────

#[test]
fn parse_block_list() {
    let text = "---\npaths:\n  - src/daily_work.rs\n  - 'src/azdo*.rs'\n  - \"src/x?.rs\"\n---\n\nRead this doc before touching the feature.\n";
    let (found, body) = parse_front_matter(text);
    assert_eq!(
        found,
        globs(&["src/daily_work.rs", "src/azdo*.rs", "src/x?.rs"])
    );
    assert_eq!(body, "Read this doc before touching the feature.");
}

#[test]
fn parse_inline_list() {
    assert_eq!(
        parse_front_matter("---\npaths: [docs/a.md, docs/b.md]\n---\nbody here\n"),
        (globs(&["docs/a.md", "docs/b.md"]), "body here".to_owned())
    );
    assert_eq!(
        parse_front_matter("---\npaths: one/glob.rs\n---\nbody\n"),
        (globs(&["one/glob.rs"]), "body".to_owned())
    );
    // Quotes inside the inline list are stripped too.
    assert_eq!(
        parse_front_matter("---\npaths: ['a.md', \"b.md\"]\n---\nx\n"),
        (globs(&["a.md", "b.md"]), "x".to_owned())
    );
}

#[test]
fn parse_no_front_matter() {
    let text = "# Just a doc\n\nwith content\n";
    assert_eq!(parse_front_matter(text), (vec![], text.to_owned()));
    // An unclosed front matter is not front matter either.
    let unclosed = "---\npaths:\n  - a.rs\nno closing fence\n";
    assert_eq!(parse_front_matter(unclosed), (vec![], unclosed.to_owned()));
}

#[test]
fn parse_front_matter_without_paths() {
    let text = "---\ntitle: notes\nowner: someone\n---\nbody\n";
    assert_eq!(parse_front_matter(text), (vec![], text.to_owned()));
    // An empty paths list is not a path-scoped rule either.
    let empty = "---\npaths: []\n---\nbody\n";
    assert_eq!(parse_front_matter(empty), (vec![], empty.to_owned()));
}

#[test]
fn parse_reads_a_bom_file_and_crlf() {
    let text = "\u{FEFF}---\r\npaths:\r\n  - src/*.rs\r\n---\r\nBody.\r\n";
    assert_eq!(
        parse_front_matter(text),
        (globs(&["src/*.rs"]), "Body.".to_owned())
    );
}

// ── path_matches ─────────────────────────────────────────────────────

#[test]
fn path_matches_double_star() {
    assert!(path_matches("src/a.rs", "src/**/*.rs"));
    assert!(path_matches("src/x/y/a.rs", "src/**/*.rs")); // spans dirs
    assert!(path_matches("src/a.rs", "src/**")); // trailing **
    assert!(path_matches("docs/x/deep/b.md", "**/*.md"));
    assert!(!path_matches("other/a.rs", "src/**/*.rs"));
}

#[test]
fn path_matches_single_star_stays_in_segment() {
    assert!(path_matches("src/a.rs", "src/*.rs"));
    // `*` must not swallow the `/` of a directory boundary.
    assert!(!path_matches("src/x/a.rs", "src/*.rs"));
    assert!(path_matches("src/azdo.rs", "src/azdo*.rs"));
    assert!(!path_matches("src/deep/azdo.rs", "src/azdo*.rs"));
    assert!(path_matches("docs/a1.md", "docs/a?.md"));
    assert!(!path_matches("docs/a/b.md", "docs/a?.md"));
    // `**` alone matches everything; regex metacharacters stay literal.
    assert!(path_matches("any/where/at/all.rs", "**"));
    assert!(!path_matches("srcXa.rs", "src.a.rs"));
    assert!(!path_matches("", "**"));
    assert!(!path_matches("a.rs", ""));
}

#[test]
fn path_matches_backslashes() {
    assert!(path_matches("src\\a.rs", "src/*.rs")); // Windows path
    assert!(path_matches("src/a.rs", "src\\*.rs")); // Windows glob
    assert!(path_matches("src\\x\\a.rs", "src/**/*.rs"));
    assert!(path_matches("./src/a.rs", "src/*.rs")); // leading ./
}

// ── find_rule_files ──────────────────────────────────────────────────

#[test]
fn find_rule_files_locations() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    write(&root.join("docs/a.md"), "a");
    write(&root.join("docs/sub/x.md"), "x");
    write(&root.join("docs/not-a-rule.txt"), "no");
    write(&root.join(".claude/rules/r.md"), "r");
    write(&root.join(".claude/rules/deep/ignored.md"), "deep");
    write(&root.join("other/ignored.md"), "other");
    assert_eq!(
        find_rule_files(root),
        globs(&[".claude/rules/r.md", "docs/a.md", "docs/sub/x.md"])
    );
    // Missing directories are fine.
    assert!(find_rule_files(&root.join("nowhere")).is_empty());
}

// ── matching_rules ───────────────────────────────────────────────────

#[test]
fn matching_rules_selects_by_touched_path() {
    let tmp = TempDir::new().unwrap();
    let rules = tmp.path().join(".claude/rules");
    write(
        &rules.join("daily.md"),
        "---\npaths:\n  - src/daily_work.rs\n---\nDaily doc body.\n",
    );
    write(
        &rules.join("azdo.md"),
        "---\npaths: [src/azdo*.rs]\n---\nAzdo doc body.\n",
    );
    write(
        &rules.join("unrelated.md"),
        "---\npaths:\n  - other/stuff.rs\n---\nNever matches.\n",
    );
    write(
        &rules.join("noscope.md"),
        "No front matter, never matches.\n",
    );
    write(
        &rules.join("huge.md"),
        &format!("---\npaths: [**]\n---\n{}", "x".repeat(200_001)),
    );

    let matched = matching_rules(tmp.path(), &globs(&["src/daily_work.rs", "README.md"]));
    assert_eq!(
        matched,
        [(
            ".claude/rules/daily.md".to_owned(),
            "Daily doc body.".to_owned()
        )]
    );
    let matched = matching_rules(tmp.path(), &globs(&["src/azdo_pin.rs"]));
    assert_eq!(matched[0].0, ".claude/rules/azdo.md");
    assert_eq!(matched.len(), 1);
    // Empty touched list matches nothing.
    assert!(matching_rules(tmp.path(), &[]).is_empty());
}

// ── rules_block ──────────────────────────────────────────────────────

#[test]
fn rules_block_caps_length() {
    assert_eq!(rules_block(&[], 3000), "");
    let rules = [
        ("docs/a.md".to_owned(), "Rule one body.".to_owned()),
        ("docs/b.md".to_owned(), "Rule two body.".to_owned()),
    ];
    let block = rules_block(&rules, 3000);
    assert!(block.starts_with("## Rules for the files you touched"));
    assert!(block.contains("These repo rules apply to the files this job changed."));
    assert!(block.contains("### docs/a.md") && block.contains("Rule one body."));
    assert!(block.contains("### docs/b.md") && block.contains("Rule two body."));
    assert!(block.chars().count() <= 3000);

    // A tight cap truncates the current body with `…` and adds no further rules.
    let big = [
        ("docs/big.md".to_owned(), "x".repeat(500)),
        ("docs/never.md".to_owned(), "y".repeat(100)),
    ];
    let capped = rules_block(&big, 200);
    assert_eq!(capped.chars().count(), 200);
    assert!(capped.starts_with("## Rules for the files you touched"));
    assert!(capped.contains("### docs/big.md") && capped.ends_with('…'));
    assert!(!capped.contains("docs/never.md"));
}

// ── rules_for_job ────────────────────────────────────────────────────

const HAPPY: &str = "## Rules for the files you touched\n\nThese repo rules apply to the files this job changed. Follow them while fixing.\n\n### docs/guide.md\nKeep functions small.";

#[test]
fn rules_for_job_never_fails() {
    let tmp = TempDir::new().unwrap();
    // No repo or no touched files: "" without touching the filesystem.
    assert_eq!(rules_for_job(None, &globs(&["a.rs"])), "");
    assert_eq!(rules_for_job(Some(Path::new("")), &globs(&["a.rs"])), "");
    assert_eq!(rules_for_job(Some(tmp.path()), &[]), "");
    // A repo path that is not a directory: nothing found, no error.
    assert_eq!(
        rules_for_job(Some(&tmp.path().join("missing")), &globs(&["a.rs"])),
        ""
    );

    // The happy path end-to-end on a real tmp repo.
    write(
        &tmp.path().join("docs/guide.md"),
        "---\npaths:\n  - src/*.rs\n---\nKeep functions small.\n",
    );
    assert_eq!(
        rules_for_job(Some(tmp.path()), &globs(&["src/main.rs"])),
        HAPPY
    );
}

// ── touched_rules: the fix-round wiring ──────────────────────────────

#[test]
fn touched_rules_empty_without_repo_or_baseline() {
    let calls = Cell::new(0);
    let added = |_: &Path, _: &u32| -> Result<Vec<String>, String> {
        calls.set(calls.get() + 1);
        Ok(globs(&["x.rs"]))
    };
    assert_eq!(touched_rules(None, Some(&1u32), added), "");
    assert_eq!(touched_rules(Some(Path::new("/repo")), None, added), "");
    assert_eq!(calls.get(), 0); // never even scanned
}

#[test]
fn touched_rules_uses_added_lines_keys() {
    let tmp = TempDir::new().unwrap();
    write(
        &tmp.path().join("docs/guide.md"),
        "---\npaths:\n  - src/*.rs\n---\nKeep functions small.\n",
    );
    let seen = Cell::new(None);
    let got = touched_rules(Some(tmp.path()), Some(&7u32), |repo, baseline| {
        seen.set(Some((repo.to_path_buf(), *baseline)));
        Ok::<_, String>(globs(&["src/b.rs", "src/a.rs"]))
    });
    assert_eq!(got, HAPPY);
    assert_eq!(seen.take(), Some((tmp.path().to_path_buf(), 7)));
}

#[test]
fn touched_rules_swallows_errors() {
    let got = touched_rules(Some(Path::new("/repo")), Some(&1u32), |_, _| {
        Err::<Vec<String>, _>("git exploded")
    });
    assert_eq!(got, "");
}
