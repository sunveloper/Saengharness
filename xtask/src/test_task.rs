//! `cargo xtask test`: one `cargo test` run for the packages the uncommitted changes touch.
//! Usage: cargo xtask test [--all] [-- <cargo test args>]
//! Paths come from `git status --porcelain=v1 -z --untracked-files=all` (renames: both sides):
//! `crates/<n>/**` selects `-p <n>`, `src/**` and `tests/**` `-p saengharness`, `xtask/**`
//! `-p xtask`; `Cargo.toml`, `Cargo.lock`, `.cargo/**`, `rust-toolchain.toml` select
//! `--workspace`; anything else is ignored. `--all` is `--workspace`; args after `--` go to cargo
//! verbatim. Prints `running: cargo …`, one `FAILED <test>: <first panic line> (<file:line:col>)`
//! per failing test, then `<n> passed, <n> failed, <n> ignored; tests <s>s, wall <s>s`.
//! Exit 0 when cargo passes or nothing changed (`no changed Rust paths`), 1 when it fails.

use crate::util;
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;

const WORKSPACE_FILES: [&str; 3] = ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"];

#[derive(Debug, PartialEq)]
pub enum Selection {
    Nothing,
    Workspace,
    Packages(BTreeSet<String>),
}

pub fn run(root: &Path, args: &[String]) -> Result<i32, String> {
    let (mut all, mut pass) = (false, Vec::new());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--all" => all = true,
            "--" => pass = it.by_ref().cloned().collect(),
            other => return Err(format!("unknown option {other:?} (cargo args go after --)")),
        }
    }
    let selection = if all {
        Selection::Workspace
    } else {
        select(&util::changed_paths(root)?, |name| {
            root.join("crates").join(name).join("Cargo.toml").is_file()
        })
    };
    let Some(cargo_args) = cargo_args(&selection, &pass) else {
        println!("no changed Rust paths");
        return Ok(0);
    };
    crate::disk::ensure(root, crate::disk::FLOOR_GB, false)?;
    println!("running: cargo {}", cargo_args.join(" "));
    let start = Instant::now();
    let (ok, out) = util::cargo_merged(&cargo_args, root)?;
    for line in summarize(&out, ok, start.elapsed().as_secs_f64()) {
        println!("{line}");
    }
    Ok(if ok { 0 } else { 1 })
}

/// Packages to test for the changed paths; `has_crate(n)` says whether `crates/<n>` is still a
/// package (a deleted crate is skipped, `-p` would reject it).
pub fn select(paths: &[String], has_crate: impl Fn(&str) -> bool) -> Selection {
    let mut packages = BTreeSet::new();
    for path in paths {
        let path = path.replace('\\', "/");
        if WORKSPACE_FILES.contains(&path.as_str()) || path.starts_with(".cargo/") {
            return Selection::Workspace;
        }
        let package = if let Some(rest) = path.strip_prefix("crates/") {
            match rest.split_once('/') {
                Some((name, inner)) if !inner.is_empty() && has_crate(name) => name,
                _ => continue,
            }
        } else if path.starts_with("src/") || path.starts_with("tests/") {
            "saengharness"
        } else if path.starts_with("xtask/") {
            "xtask"
        } else {
            continue;
        };
        packages.insert(package.to_string());
    }
    if packages.is_empty() {
        Selection::Nothing
    } else {
        Selection::Packages(packages)
    }
}

/// The one `cargo test …` argument list, or None when nothing is selected.
pub fn cargo_args(selection: &Selection, pass: &[String]) -> Option<Vec<String>> {
    let mut args = vec!["test".to_string()];
    match selection {
        Selection::Nothing => return None,
        Selection::Workspace => args.push("--workspace".into()),
        Selection::Packages(names) => {
            for name in names {
                args.extend(["-p".into(), name.clone()]);
            }
        }
    }
    args.push("--no-fail-fast".into());
    args.extend(pass.iter().cloned());
    Some(args)
}

/// Decisive lines of `cargo test` output: one `FAILED` line per failing test (in run order),
/// then the summed totals; without any `test result:` line, the first error instead.
pub fn summarize(out: &str, ok: bool, wall: f64) -> Vec<String> {
    let lines: Vec<&str> = out.lines().map(str::trim_end).collect();
    let mut blocks = failure_blocks(&lines);
    let mut report = Vec::new();
    let (mut passed, mut failed, mut ignored, mut secs, mut results) = (0, 0, 0, 0.0, 0);
    for line in &lines {
        if let Some(name) = line
            .strip_prefix("test ")
            .and_then(|l| l.strip_suffix(" ... FAILED"))
        {
            let message = blocks
                .iter()
                .position(|(n, _)| *n == name)
                .map(|i| blocks.remove(i).1);
            report.push(match message.filter(|m| !m.is_empty()) {
                Some(m) => format!("FAILED {name}: {m}"),
                None => format!("FAILED {name}"),
            });
        } else if let Some(result) = line.strip_prefix("test result: ") {
            results += 1;
            passed += count(result, "passed");
            failed += count(result, "failed");
            ignored += count(result, "ignored");
            secs += result
                .rsplit_once("finished in ")
                .and_then(|(_, s)| s.trim_end_matches('s').parse::<f64>().ok())
                .unwrap_or(0.0);
        }
    }
    if results == 0 {
        let error = util::first_error(out);
        report.push(format!("no cargo test summary line — first error: {error}"));
        return report;
    }
    if !ok && report.is_empty() {
        report.push(format!("cargo failed: {}", util::first_error(out)));
    }
    report.push(format!(
        "{passed} passed, {failed} failed, {ignored} ignored; tests {secs:.2}s, wall {wall:.1}s"
    ));
    report
}

/// The failure message of test `name` in cargo test output `out` (its `---- <name> stdout ----`
/// block: panic message + location, else the block's first line); `None` when it has no block.
pub(crate) fn failure_of(out: &str, name: &str) -> Option<String> {
    let lines: Vec<&str> = out.lines().map(str::trim_end).collect();
    failure_blocks(&lines)
        .into_iter()
        .find(|(n, m)| *n == name && !m.is_empty())
        .map(|(_, m)| m)
}

/// `(test name, failure message)` per `---- <name> stdout ----` block, in output order.
fn failure_blocks<'a>(lines: &[&'a str]) -> Vec<(&'a str, String)> {
    let mut blocks = Vec::new();
    for (i, line) in lines.iter().copied().enumerate() {
        let Some(name) = line
            .strip_prefix("---- ")
            .and_then(|l| l.strip_suffix(" stdout ----"))
        else {
            continue;
        };
        let body: Vec<&str> = lines[i + 1..]
            .iter()
            .copied()
            .take_while(|l| {
                !l.starts_with("---- ") && *l != "failures:" && !l.starts_with("test result: ")
            })
            .filter(|l| !l.trim().is_empty())
            .collect();
        blocks.push((name, panic_message(&body)));
    }
    blocks
}

/// `<message> (<file:line:col>)` from `thread '…' panicked at <file:line:col>:` and the line after
/// it; else the block's first line; empty for an empty block.
fn panic_message(body: &[&str]) -> String {
    for (i, line) in body.iter().enumerate() {
        // `thread '<name>' panicked at` or, since Rust 1.88, `thread '<name>' (<id>) panicked at`.
        if let Some((_, at)) = line
            .trim_start()
            .strip_prefix("thread '")
            .and_then(|l| l.split_once(" panicked at "))
        {
            return match (at.strip_suffix(':'), body.get(i + 1)) {
                (Some(location), Some(message)) => format!("{} ({location})", message.trim()),
                _ => at.trim().to_string(),
            };
        }
    }
    body.first()
        .map(|l| l.trim().to_string())
        // silent-ok: Option, an empty body has no first line
        .unwrap_or_default()
}

/// The number before ` <word>` in a `test result:` tail such as `ok. 3 passed; 1 failed; …`.
fn count(result: &str, word: &str) -> u64 {
    result
        .split(';')
        .find_map(|part| {
            let number = part
                .trim()
                .strip_suffix(word)?
                .trim_end()
                .rsplit(' ')
                .next()?;
            number.parse().ok()
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn summarize_reports_failed_tests_and_totals() {
        let out = "test a ... ok\ntest b ... FAILED\nfailures:\n\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n";
        let lines = summarize(out, false, 1.5);
        assert!(lines.iter().any(|l| l.contains("FAILED b")), "{lines:?}");
        assert!(lines.iter().any(|l| l.contains("1 failed")), "{lines:?}");
        let ok = summarize(
            "test result: ok. 2 passed; 0 failed; 0 ignored\n",
            true,
            0.5,
        );
        assert!(ok.iter().any(|l| l.contains("2 passed")), "{ok:?}");
    }
    use super::*;

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn packages(list: &[&str]) -> Selection {
        Selection::Packages(list.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn select_maps_changed_paths_to_packages() {
        let has = |name: &str| name != "gone";
        let changed = strings(&[
            "crates/bot/src/a.rs",
            "crates\\memory\\src\\b.rs",
            "src/main.rs",
            "tests/e2e.rs",
            "xtask/src/main.rs",
            "docs/config.md",
            "README.md",
            "crates/gone/src/c.rs",
            "crates/README.md",
        ]);
        assert_eq!(
            select(&changed, has),
            packages(&["bot", "memory", "saengharness", "xtask"])
        );
        assert_eq!(
            select(&strings(&["docs/a.md", "TODO.md"]), has),
            Selection::Nothing
        );
        assert_eq!(
            select(&strings(&["crates/bot/Cargo.toml"]), has),
            packages(&["bot"])
        );
        for file in [
            "Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
            ".cargo/config.toml",
        ] {
            let changed = strings(&["crates/bot/src/a.rs", file]);
            assert_eq!(select(&changed, has), Selection::Workspace, "{file}");
        }
    }

    #[test]
    fn cargo_args_make_one_invocation() {
        let pass = strings(&["--", "--nocapture"]);
        assert_eq!(
            cargo_args(&packages(&["bot", "xtask"]), &pass),
            Some(strings(&[
                "test",
                "-p",
                "bot",
                "-p",
                "xtask",
                "--no-fail-fast",
                "--",
                "--nocapture"
            ]))
        );
        assert_eq!(
            cargo_args(&Selection::Workspace, &[]),
            Some(strings(&["test", "--workspace", "--no-fail-fast"]))
        );
        assert_eq!(cargo_args(&Selection::Nothing, &pass), None);
    }

    const OUTPUT: &str = r#"   Compiling bot v0.1.0 (C:\x\crates\bot)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 1.23s
     Running unittests src/lib.rs (target\debug\deps\bot-1.exe)

running 5 tests
test tests::a ... ok
test tests::b ... FAILED
test tests::c ... ignored
test tests::d ... FAILED
test tests::f ... ok

failures:

---- tests::b stdout ----

thread 'tests::b' panicked at crates/bot/src/lib.rs:10:9:
assertion `left == right` failed
  left: 1
 right: 2
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace

---- tests::d stdout ----
note: test did not panic as expected

failures:
    tests::b
    tests::d

test result: FAILED. 2 passed; 2 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.02s

error: test failed, to rerun pass `-p bot --lib`
     Running unittests src/main.rs (target\debug\deps\xtask-2.exe)

running 5 tests
test tests::e ... FAILED
test tests::g ... ok

failures:

failures:
    tests::e

test result: FAILED. 4 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.10s

error: 2 targets failed:
"#;

    #[test]
    fn summarize_names_each_failure_with_its_panic_line_then_totals() {
        let want = [
            "FAILED tests::b: assertion `left == right` failed (crates/bot/src/lib.rs:10:9)",
            "FAILED tests::d: note: test did not panic as expected",
            "FAILED tests::e",
            "6 passed, 3 failed, 1 ignored; tests 0.12s, wall 1.5s",
        ];
        assert_eq!(summarize(OUTPUT, false, 1.5), want);
        assert_eq!(summarize(&OUTPUT.replace('\n', "\r\n"), false, 1.5), want);
        let pass = "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; \
                    finished in 0.01s\n";
        assert_eq!(
            summarize(pass, true, 2.0),
            ["3 passed, 0 failed, 0 ignored; tests 0.01s, wall 2.0s"]
        );
    }

    #[test]
    fn summarize_without_test_results_shows_the_first_error() {
        let compile = "   Compiling xtask v0.1.0\nerror[E0425]: cannot find value `x` in this scope\n\
                       error: could not compile `xtask`\n";
        assert_eq!(
            summarize(compile, false, 0.5),
            [
                "no cargo test summary line — first error: error[E0425]: cannot find value `x` in this scope"
            ]
        );
        let crash = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; \
                     finished in 0.01s\nerror: test failed, to rerun pass `-p bot --lib`\n";
        assert_eq!(
            summarize(crash, false, 2.0),
            [
                "cargo failed: error: test failed, to rerun pass `-p bot --lib`",
                "1 passed, 0 failed, 0 ignored; tests 0.01s, wall 2.0s",
            ]
        );
    }

    #[test]
    fn run_reports_cargo_failure_and_rejects_unknown_options() {
        let tmp = std::env::temp_dir().join(format!("xtask-test-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        // Unknown option errors before anything runs.
        assert!(run(&tmp, &["--bogus".to_string()]).is_err());
        // --all selects the workspace; cargo fails on the manifest-less dir: exit 1.
        assert_eq!(run(&tmp, &["--all".to_string()]).unwrap(), 1);
        std::fs::remove_dir_all(&tmp).ok();
    }

    /// 2026-11-01: `xtask smoke` prints a FAILED row's own panic, not cargo's last error line.
    #[test]
    fn failure_of_finds_one_tests_panic_among_several() {
        let out = "test a ... ok
test m::b ... FAILED

failures:

---- m::b stdout ----
                   thread 'm::b' (4242) panicked at tests/x.rs:9:5:
S5/S6 failed

failures:
    m::b

                   test result: FAILED. 1 passed; 1 failed
error: test failed, to rerun pass `--test all`
";
        assert_eq!(
            failure_of(out, "m::b").as_deref(),
            Some("S5/S6 failed (tests/x.rs:9:5)")
        );
        assert_eq!(failure_of(out, "a"), None);
    }
}
