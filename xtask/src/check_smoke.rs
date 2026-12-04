//! `cargo xtask check-smoke`: a staged test change needs a staged live smoke test.
//! Usage: cargo xtask check-smoke (run by `.githooks/pre-commit`; docs/dev-scripts.md#check-smoke)
//! Checks the git repo of the cwd, not the built checkout, so the hook smoke can run it on a
//! temp repo. Test change = a staged path under a `tests/` dir, or a staged `.rs` hunk at or
//! after the file's first `#[cfg(test)]` line or touching a test attribute line. Smoke =
//! `tests/smoke_*.rs` staged as added or modified. Owner rule (2026-10-22): no exemption.

use crate::util;
use std::path::Path;

const TEST_MARKS: [&str; 3] = ["#[cfg(test)]", "#[test]", "#[tokio::test"];

pub fn run(_root: &Path, args: &[String]) -> Result<i32, String> {
    run_in(Path::new("."), args)
}

fn run_in(cwd: &Path, args: &[String]) -> Result<i32, String> {
    if let Some(a) = args.first() {
        return Err(format!("unknown option {a:?}"));
    }
    let out = util::git(
        cwd,
        &["diff", "--cached", "--name-status", "-z", "--no-renames"],
    )?;
    let staged = parse_status(&out);
    let smokes: Vec<&str> = staged
        .iter()
        .filter(|(s, p)| *s != 'D' && is_smoke(p))
        .map(|(_, p)| p.as_str())
        .collect();
    let mut tests = Vec::new();
    for (status, path) in &staged {
        if util::is_vendored(path) {
            continue;
        }
        let touched = in_tests_dir(path)
            || (path.ends_with(".rs") && {
                let diff = util::git(cwd, &["diff", "--cached", "--text", "-U0", "--", path])?;
                let new = if *status == 'D' {
                    String::new()
                } else {
                    show(cwd, &format!(":{path}"))
                };
                let old = if *status == 'A' {
                    String::new()
                } else {
                    show(cwd, &format!("HEAD:{path}"))
                };
                test_touched(&diff, &new, &old)
            });
        if touched {
            tests.push(path.as_str());
        }
    }
    let lines = verdict(&tests, &smokes);
    for line in &lines {
        println!("{line}");
    }
    if !lines.is_empty() {
        return Ok(1);
    }
    match smokes.is_empty() {
        true => println!("check-smoke ok: no test staged"),
        false => println!(
            "check-smoke ok: {} test path(s), smoke {}",
            tests.len(),
            smokes.join(", ")
        ),
    }
    Ok(0)
}

/// Blob text, empty when it does not exist (new file, no HEAD yet).
pub(crate) fn show(cwd: &Path, spec: &str) -> String {
    util::git(cwd, &["show", spec]).unwrap_or_default()
}

/// `git diff --name-status -z --no-renames` output: `S\0path\0` pairs.
pub(crate) fn parse_status(out: &str) -> Vec<(char, String)> {
    let fields: Vec<&str> = out.split('\0').collect();
    let (pairs, _) = fields.as_chunks::<2>();
    pairs
        .iter()
        .filter_map(|[s, p]| Some((s.chars().next()?, p.to_string())))
        .collect()
}

/// `tests/smoke_<name>.rs` at the repo root `tests/` dir only.
fn is_smoke(path: &str) -> bool {
    path.strip_prefix("tests/smoke_")
        .and_then(|rest| rest.strip_suffix(".rs"))
        .is_some_and(|name| !name.is_empty() && !name.contains('/'))
}

/// Any parent dir named `tests` (`tests/x.rs`, `crates/bot/tests/fixtures/a.json`).
pub(crate) fn in_tests_dir(path: &str) -> bool {
    let mut dirs = path.split('/').collect::<Vec<_>>();
    dirs.pop();
    dirs.contains(&"tests")
}

/// The 1-based line of the first real `#[cfg(test)]` attribute: only a line that IS the
/// attribute (trimmed) starts the test region — a comment or string mentioning the mark
/// cannot (the gate once measured a whole file as test-only because its own doc comment
/// carried the mark).
fn first_test_line(text: &str) -> Option<usize> {
    text.lines()
        .position(|l| l.trim_start().starts_with(TEST_MARKS[0]))
        .map(|i| i + 1)
}

/// Whether a `-U0` diff touches the test region: a hunk ending at or after the first
/// `#[cfg(test)]` line of its side (new text for `+`, old text for `-`), or a changed line
/// holding a test attribute.
fn test_touched(diff: &str, new_text: &str, old_text: &str) -> bool {
    let (new_cfg, old_cfg) = (first_test_line(new_text), first_test_line(old_text));
    let reaches = |range: &str, cfg: Option<usize>| {
        let (start, count) = range.split_once(',').unwrap_or((range, "1"));
        let (start, count) = (start.parse().unwrap_or(0), count.parse().unwrap_or(0));
        count > 0 && cfg.is_some_and(|c: usize| start + count > c)
    };
    diff.lines().any(|line| {
        if let Some(head) = line.strip_prefix("@@ -") {
            let mut sides = head.split(' ');
            let old = sides.next().unwrap_or("");
            let new = sides.next().and_then(|n| n.strip_prefix('+')).unwrap_or("");
            return reaches(old, old_cfg) || reaches(new, new_cfg);
        }
        let changed = (line.starts_with('+') && !line.starts_with("+++"))
            || (line.starts_with('-') && !line.starts_with("---"));
        changed && TEST_MARKS.iter().any(|m| line.contains(m))
    })
}

/// For the coverage gate: `(total hunks, test hunks)` of a `-U0` diff — a hunk is a test
/// hunk when it ends at or after the first `#[cfg(test)]` line of its side (new text for
/// `+`, old text for `-`) or any of its changed lines holds a test attribute. Only
/// meaningful for modified files; a new file is one hunk that always reaches its own test
/// region.
pub(crate) fn test_region_stats(diff: &str, new_text: &str, old_text: &str) -> (usize, usize) {
    let (new_cfg, old_cfg) = (first_test_line(new_text), first_test_line(old_text));
    let reaches = |range: &str, cfg: Option<usize>| {
        let (start, count) = range.split_once(',').unwrap_or((range, "1"));
        let (start, count) = (start.parse().unwrap_or(0), count.parse().unwrap_or(0));
        count > 0 && cfg.is_some_and(|c: usize| start + count > c)
    };
    let mut total = 0usize;
    let mut test = 0usize;
    let mut hunk_is_test = false;
    for line in diff.lines() {
        if let Some(head) = line.strip_prefix("@@ -") {
            if hunk_is_test {
                test += 1;
            }
            hunk_is_test = false;
            total += 1;
            let mut sides = head.split(' ');
            let old = sides.next().unwrap_or("");
            let new = sides.next().and_then(|n| n.strip_prefix('+')).unwrap_or("");
            if reaches(old, old_cfg) || reaches(new, new_cfg) {
                hunk_is_test = true;
            }
            continue;
        }
        let changed = (line.starts_with('+') && !line.starts_with("+++"))
            || (line.starts_with('-') && !line.starts_with("---"));
        if changed && TEST_MARKS.iter().any(|m| line.contains(m)) {
            hunk_is_test = true;
        }
    }
    if hunk_is_test {
        test += 1;
    }
    (total, test)
}

/// Failure lines, one per test path; empty when a smoke is staged or no test changed.
fn verdict(tests: &[&str], smokes: &[&str]) -> Vec<String> {
    if !smokes.is_empty() {
        return Vec::new();
    }
    tests
        .iter()
        .map(|t| format!("{t}: test changed but no tests/smoke_*.rs staged; add or update a live #[ignore] smoke test (docs/dev-scripts.md#check-smoke)"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIB: &str =
        "fn a() {}\nfn b() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {}\n}\n";

    #[test]
    fn test_region_stats_counts_reach_hunks() {
        let lib =
            "fn a() {}\nfn b() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {}\n}\n";
        // A body edit inside the test module: in region.
        let diff = "@@ -6 +6 @@\n-    fn t() {}\n+    fn t() { assert!(true) }\n";
        assert_eq!(test_region_stats(diff, lib, lib), (1, 1));
        // A production hunk plus a test hunk: 2 total, 1 test.
        let mixed = "@@ -1 +1 @@\n-fn a() {}\n+fn a() { 1; }\n@@ -6 +6 @@\n-    fn t() {}\n+    fn t() { assert!(true) }\n";
        assert_eq!(test_region_stats(mixed, lib, lib), (2, 1));
        // An attribute line outside any region still counts via its changed line.
        let attr = "@@ -1,0 +2,2 @@\n+#[test]\n+fn u() {}\n";
        assert_eq!(
            test_region_stats(attr, "fn a() {}\n", "fn a() {}\n"),
            (1, 1)
        );
        assert_eq!(test_region_stats("", lib, lib), (0, 0));
        // A comment mentioning `#[cfg(test)]` before the real test module does not start the
        // region: the production hunk after it stays a production hunk (the gate measured a
        // whole file as test-only once because its own doc comment carried the mark).
        let commented = "// hunk lies inside `#[cfg(test)]` per the docs.\nfn a() {}\nfn b() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {}\n}\n";
        let prod = "@@ -3 +3 @@\n-fn b() {}\n+fn b() { 1; }\n";
        assert_eq!(test_region_stats(prod, commented, commented), (1, 0));
    }

    #[test]
    fn status_pairs_parse() {
        let out = "M\0src/a.rs\0A\0tests/smoke_x.rs\0D\0b.rs\0";
        assert_eq!(
            parse_status(out),
            vec![
                ('M', "src/a.rs".to_string()),
                ('A', "tests/smoke_x.rs".to_string()),
                ('D', "b.rs".to_string())
            ]
        );
    }

    #[test]
    fn smoke_is_root_tests_smoke_rs_only() {
        assert!(is_smoke("tests/smoke_memory.rs"));
        assert!(!is_smoke("tests/ctx_cli.rs"));
        assert!(!is_smoke("crates/bot/tests/smoke_x.rs"));
        assert!(!is_smoke("tests/fixtures/smoke_x.rs"));
        assert!(!is_smoke("tests/smoke_x.json"));
    }

    #[test]
    fn tests_dir_is_any_parent_segment() {
        assert!(in_tests_dir("tests/ctx_cli.rs"));
        assert!(in_tests_dir("crates/bot/tests/fixtures/a.json"));
        assert!(!in_tests_dir("src/tests.rs"));
        assert!(!in_tests_dir("docs/tests"));
    }

    #[test]
    fn hunk_in_test_module_counts() {
        let diff = "@@ -6 +6 @@\n-    fn t() {}\n+    fn t() { assert!(true) }\n";
        assert!(test_touched(diff, LIB, LIB));
    }

    #[test]
    fn hunk_above_test_module_does_not_count() {
        let diff = "@@ -1 +1 @@\n-fn a() {}\n+fn a() { 1; }\n";
        assert!(!test_touched(diff, LIB, LIB));
    }

    #[test]
    fn deleting_the_test_module_counts_on_the_old_side() {
        let new = "fn a() {}\nfn b() {}\n";
        let diff =
            "@@ -3,5 +2,0 @@\n-#[cfg(test)]\n-mod tests {\n-    #[test]\n-    fn t() {}\n-}\n";
        assert!(test_touched(diff, new, LIB));
    }

    #[test]
    fn test_attribute_line_counts_without_a_cfg_test_module() {
        let new = "fn a() {}\n#[test]\nfn t() {}\n";
        let diff = "@@ -1,0 +2,2 @@\n+#[test]\n+fn t() {}\n";
        assert!(test_touched(diff, new, "fn a() {}\n"));
        let tokio = "@@ -1,0 +2 @@\n+#[tokio::test(flavor = \"multi_thread\")]\n";
        assert!(test_touched(tokio, new, "fn a() {}\n"));
    }

    #[test]
    fn file_without_tests_does_not_count() {
        let diff = "@@ -1 +1 @@\n-fn a() {}\n+fn a() { 2; }\n";
        assert!(!test_touched(diff, "fn a() { 2; }\n", "fn a() {}\n"));
    }

    #[test]
    fn verdict_fails_each_test_path_without_a_smoke() {
        let lines = verdict(&["src/a.rs", "tests/b.rs"], &[]);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("src/a.rs: test changed but no tests/smoke_*.rs staged"));
        assert!(verdict(&["src/a.rs"], &["tests/smoke_x.rs"]).is_empty());
        assert!(verdict(&[], &[]).is_empty());
    }

    /// A temp git repo with one committed `src/lib.rs` (a test module inside) and a
    /// committed `crates/bot/tests/old.json`; further staging happens per test step.
    fn smoke_repo() -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("xtask-smoke-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let err = util::git(&root, &["init", "-q"]).err();
        assert!(err.is_none(), "git init failed: {err:?}");
        assert!(util::git(&root, &["config", "user.name", "t"]).is_ok());
        assert!(util::git(&root, &["config", "user.email", "t@t.invalid"]).is_ok());
        std::fs::create_dir_all(root.join("crates").join("bot").join("tests")).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("crates/bot/tests/old.json"), "{}").unwrap();
        std::fs::write(root.join("src/lib.rs"), LIB).unwrap();
        assert!(util::git(&root, &["add", "."]).is_ok());
        assert!(util::git(&root, &["commit", "-q", "-m", "seed"]).is_ok());
        root
    }

    #[test]
    fn run_in_decides_from_the_staged_diff_alone() {
        let root = smoke_repo();
        // Unknown option errors before anything else.
        assert!(run_in(&root, &["--bogus".to_string()]).is_err());
        // Nothing staged: no test staged, pass.
        assert_eq!(run_in(&root, &[]).unwrap(), 0);
        // A staged source-only hunk above the test module touches no test region: still
        // no test staged.
        let lib = root.join("src").join("lib.rs");
        let rest = LIB.split_once('\n').unwrap().1;
        std::fs::write(&lib, format!("fn a() {{ 1; }}\n{rest}")).unwrap();
        assert!(util::git(&root, &["add", "src/lib.rs"]).is_ok());
        assert_eq!(run_in(&root, &[]).unwrap(), 0);
        // Vendored third-party tests (owner 2026-11-17) are not this repo's: no smoke owed.
        let vendored = root.join("vendors").join("x").join("tests");
        std::fs::create_dir_all(&vendored).unwrap();
        std::fs::write(vendored.join("t.rs"), "#[test]\nfn t() {}\n").unwrap();
        assert!(util::git(&root, &["add", "vendors/x/tests/t.rs"]).is_ok());
        assert_eq!(
            run_in(&root, &[]).unwrap(),
            0,
            "a vendored test needs no smoke"
        );
        assert!(util::git(&root, &["rm", "-q", "-f", "vendors/x/tests/t.rs"]).is_ok());
        // A staged test hunk without a smoke fails.
        std::fs::write(&lib, format!("{LIB}\n#[cfg(test)]\nmod more {{\n}}\n")).unwrap();
        assert!(util::git(&root, &["add", "src/lib.rs"]).is_ok());
        assert_eq!(run_in(&root, &[]).unwrap(), 1);
        // A staged smoke test turns it green and names the test path(s).
        std::fs::write(root.join("tests_smoke_tmp.rs"), "#[test]\nfn live() {}\n").unwrap();
        std::fs::create_dir_all(root.join("tests")).unwrap();
        std::fs::rename(
            root.join("tests_smoke_tmp.rs"),
            root.join("tests/smoke_x.rs"),
        )
        .unwrap();
        assert!(util::git(&root, &["add", "tests/smoke_x.rs"]).is_ok());
        assert_eq!(run_in(&root, &[]).unwrap(), 0);
        // A staged deletion under a tests dir counts as a test change too.
        assert!(util::git(&root, &["rm", "-q", "crates/bot/tests/old.json"]).is_ok());
        assert_eq!(run_in(&root, &[]).unwrap(), 0);
        // A staged deletion of the source file also counts (old side holds the test region).
        assert!(util::git(&root, &["rm", "-q", "-f", "src/lib.rs"]).is_ok());
        assert_eq!(run_in(&root, &[]).unwrap(), 0);
        std::fs::remove_dir_all(&root).ok();
    }
}
