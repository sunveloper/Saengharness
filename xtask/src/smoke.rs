//! `cargo xtask smoke`: runs the live `#[ignore]` smoke tests the S rows of docs/smoke-checks.md
//! cite and ticks each passing row with today's date (UTC).
//! Usage: cargo xtask smoke [--through M<n>] [--checks <file>]
//! One cargo run per `<package>/<target>`: `cargo test -p <pkg> --test <target> -- --ignored
//! --exact <paths>`; a file bundled into `all` runs as `--test all` + `<file>::<path>`, one cargo
//! run per file, so live smokes of different files never run concurrently.
//! Prints `S<m>.<k> ok|FAILED|todo|owner` per row (a FAILED row adds its own panic message).
//! `--through M<n>`: only rows <= M<n>, a `todo` row there fails; an `owner` row (ref `owner`:
//! a check only the owner can run, e.g. a soak) is listed, never a failure. Exit 1
//! when a row failed, the doc is invalid or a todo row is in range.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::checks_doc::{self, DocRow};
use crate::util;

/// `(package, target, file)` of one cargo run.
type Run = (String, String, String);

/// Dir next to the built xtask the running smoke image moves into.
const RUNNER_DIR: &str = "smoke-runner";

pub fn run(root: &Path, args: &[String]) -> Result<i32, String> {
    free_built_exe()?;
    let mut checks_path = root.join("docs").join("smoke-checks.md");
    let mut through = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--through" => through = Some(util::through(util::value(&mut it, a)?)?),
            "--checks" => checks_path = PathBuf::from(util::value(&mut it, a)?),
            _ => return Err(format!("unknown option {a:?}")),
        }
    }
    let label = util::rel(root, &checks_path);
    let mut text = util::read(&checks_path)?;
    let (rows, fails) = checks_doc::parse_checks_doc(&label, &text);
    if !fails.is_empty() {
        fails.iter().for_each(|f| println!("{f}"));
        return Ok(1);
    }
    let picked: Vec<&DocRow> = rows
        .iter()
        .filter(|r| r.id.starts_with('S') && through.is_none_or(|m| r.milestone <= m))
        .collect();
    let mut failed = false;
    let mut targets = BTreeMap::new();
    let mut groups: BTreeMap<Run, Vec<(&DocRow, String)>> = BTreeMap::new();
    for r in &picked {
        match &r.smoke {
            Some(t) => {
                if !targets.contains_key(&t.package) {
                    targets.insert(
                        t.package.clone(),
                        checks_doc::test_targets(root, &t.package)?,
                    );
                }
                let run = t.in_targets(&targets[&t.package]);
                // silent-ok: Option, a run without a target belongs to the unnamed group
                let target = run.target.unwrap_or_default();
                let file = file_of(&target, &run.path).to_string();
                groups
                    .entry((run.package, target, file))
                    .or_default()
                    .push((r, run.path));
            }
            None if r.owner => println!("{} owner", r.id),
            None => {
                println!("{} todo", r.id);
                failed |= through.is_some();
            }
        }
    }
    let date = civil_date(now_days()?);
    if !groups.is_empty() {
        crate::disk::ensure(root, crate::disk::FLOOR_GB, false)?;
    }
    for ((package, target, _), group) in groups {
        let mut paths: Vec<&str> = group.iter().map(|(_, p)| p.as_str()).collect();
        paths.sort_unstable();
        paths.dedup();
        let mut cargo = vec![
            "test",
            "-p",
            &package,
            "--test",
            &target,
            "--",
            "--ignored",
            "--exact",
        ];
        cargo.extend(&paths);
        let cargo: Vec<String> = cargo.into_iter().map(String::from).collect();
        eprintln!("smoke: cargo {}", cargo.join(" "));
        let (_, out) = util::cargo_merged(&cargo, root)?;
        let passed = passed_tests(&out);
        for (r, path) in group {
            let ok = passed.contains(&path.as_str());
            println!("{} {}", r.id, if ok { "ok" } else { "FAILED" });
            match ok {
                true => text = tick(&text, r.line, &date),
                false => {
                    failed = true;
                    // The row's own panic, not cargo's `error: test failed` (2026-11-01: S9.1
                    // failed in a sweep with only that line, so its cause was lost).
                    let why = crate::test_task::failure_of(&out, path.as_str());
                    println!("  {}", why.as_deref().unwrap_or(util::first_error(&out)));
                }
            }
        }
    }
    std::fs::write(&checks_path, &text).map_err(|e| format!("cannot write {label}: {e}"))?;
    Ok(i32::from(failed))
}

/// The install smokes relink `xtask.exe`, which Windows refuses while its image runs (os error 5),
/// and `cargo run` keeps the built exe running for the whole smoke, so a re-exec from a copy does
/// not free it. Windows does allow renaming a running image: move it to `runner_copy`, then copy
/// it back (same mtime, cargo sees it fresh) as a file no process runs.
fn free_built_exe() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find the running exe: {e}"))?;
    let Some(moved) = runner_copy(&exe) else {
        return Ok(());
    };
    let fail = |what: &str, e: std::io::Error| format!("cannot {what} {}: {e}", moved.display());
    // silent-ok: Option, runner_copy always returns a path with a parent
    let dir = moved.parent().unwrap_or(&exe);
    std::fs::create_dir_all(dir).map_err(|e| fail("create the dir of", e))?;
    match std::fs::remove_file(&moved) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(fail("remove (another smoke running?)", e));
        }
        _ => {}
    }
    std::fs::rename(&exe, &moved).map_err(|e| fail("move the runner to", e))?;
    std::fs::copy(&moved, &exe).map_err(|e| fail("copy back", e))?;
    Ok(())
}

/// `<exe dir>/smoke-runner/<exe name>`; None when `exe` already runs from there.
fn runner_copy(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    match dir.file_name()? == RUNNER_DIR {
        true => None,
        false => Some(dir.join(RUNNER_DIR).join(exe.file_name()?)),
    }
}

/// Test file of `path` in the bundled `all` target, else "": smokes of one file share a cargo
/// run, files run one after another (live smokes of different files clash when concurrent).
fn file_of<'a>(target: &str, path: &'a str) -> &'a str {
    match target {
        "all" => path.split("::").next().unwrap_or(path),
        _ => "",
    }
}

/// Test paths libtest reported `ok` (`test <path> ... ok` lines).
fn passed_tests(out: &str) -> Vec<&str> {
    out.lines()
        .filter_map(|l| l.trim_end().strip_prefix("test ")?.strip_suffix(" ... ok"))
        .collect()
}

/// Line `line` (1-based) of `text` as a ticked row dated `date`; other lines and CRLF kept.
fn tick(text: &str, line: usize, date: &str) -> String {
    let mut out = String::with_capacity(text.len() + 13);
    for (i, l) in text.split_inclusive('\n').enumerate() {
        let body = l.trim_end_matches(['\r', '\n']);
        match (i + 1 == line, util::checkbox(body)) {
            (true, Some(Ok((_, rest)))) => {
                let mut f: Vec<&str> = rest.split('|').map(str::trim).collect();
                if f.len() >= 4 && f.last().is_some_and(|d| checks_doc::is_date(d)) {
                    f.pop();
                }
                out.push_str(&format!("- [x] {} | {date}", f.join(" | ")));
                out.push_str(&l[body.len()..]);
            }
            _ => out.push_str(l),
        }
    }
    out
}

fn now_days() -> Result<i64, String> {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("clock before 1970: {e}"))?
        .as_secs();
    Ok((secs / 86_400) as i64)
}

/// `YYYY-MM-DD` of `days` since 1970-01-01 (proleptic Gregorian).
fn civil_date(days: i64) -> String {
    // Days-to-civil from Howard Hinnant's date algorithms; eras are 400 years.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn file_of_passed_tests_tick_and_civil_date() {
        assert_eq!(
            file_of("all", "dashboard_card::shows_rows"),
            "dashboard_card"
        );
        assert_eq!(file_of("rule_hook", "anything"), "");
        let out = "test a::b ... ok\nother\ntest c ... FAILED\ntest d ... ok\n";
        assert_eq!(passed_tests(out), vec!["a::b", "d"]);
        let text = "- [ ] S1.1 | saengharness/smoke_x::a | does a thing | 2026-01-01\r\n- [x] S1.2 | p/t::b | other | \r\n";
        let ticked = tick(text, 1, "2026-10-28");
        assert!(
            ticked.starts_with(
                "- [x] S1.1 | saengharness/smoke_x::a | does a thing | 2026-10-28\r\n"
            )
        );
        assert!(ticked.contains("S1.2 | p/t::b"));
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(19723), "2024-01-01");
    }
    use super::*;

    #[test]
    fn civil_date_counts_leap_years() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(11_016), "2000-02-29");
        assert_eq!(civil_date(20_748), "2026-10-22");
        assert_eq!(civil_date(-1), "1969-12-31");
    }

    #[test]
    fn runner_copies_itself_once_into_its_own_dir() {
        let exe = Path::new("t").join("debug").join("xtask.exe");
        let copy = runner_copy(&exe).unwrap();
        assert_eq!(
            copy,
            Path::new("t")
                .join("debug")
                .join(RUNNER_DIR)
                .join("xtask.exe")
        );
        assert_eq!(runner_copy(&copy), None);
    }

    #[test]
    fn bundled_smokes_run_one_file_at_a_time() {
        assert_eq!(file_of("all", "smoke_a::t"), "smoke_a");
        assert_eq!(file_of("all", "smoke_a::m::t"), "smoke_a");
        assert_eq!(file_of("rule_hook", "t"), "");
    }

    #[test]
    fn passed_tests_keeps_only_ok_lines() {
        let out = "running 3 tests\r\ntest a ... ok\ntest b::c ... FAILED\n\
                   test d ... ignored\ntest e ... ok\r\n\ntest result: FAILED.\n";
        assert_eq!(passed_tests(out), ["a", "e"]);
    }

    #[test]
    fn tick_marks_and_dates_one_row() {
        let text =
            "# x\r\n- [ ] S4.1 | p/smoke_a::t | proves\r\n- [x] S4.2 | todo | y | 2026-01-01\n";
        assert_eq!(
            tick(text, 2, "2026-10-22"),
            "# x\r\n- [x] S4.1 | p/smoke_a::t | proves | 2026-10-22\r\n\
             - [x] S4.2 | todo | y | 2026-01-01\n"
        );
        assert_eq!(
            tick(text, 3, "2026-10-22"),
            "# x\r\n- [ ] S4.1 | p/smoke_a::t | proves\r\n- [x] S4.2 | todo | y | 2026-10-22\n"
        );
    }

    /// Set in the child test process that runs the `child_*` tests.
    const CHILD_ENV: &str = "XTASK_SMOKE_TEST_CHILD";

    /// `run` renames its running image once ([`free_built_exe`]) and a second call in the same
    /// process cannot (the image runs from the copy, os error 5), so the tests that call `run`
    /// are `child_*` tests: a no-op here, real inside the child the parent test starts from a
    /// `smoke-runner/` copy of this test exe (where `run` has nothing to move).
    fn in_child() -> bool {
        std::env::var_os(CHILD_ENV).is_some()
    }

    #[test]
    fn run_tests_pass_from_a_smoke_runner_copy() {
        if in_child() {
            return;
        }
        let dir = temp_root("runner").join(RUNNER_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        let copy = dir.join(std::env::current_exe().unwrap().file_name().unwrap());
        std::fs::copy(std::env::current_exe().unwrap(), &copy).unwrap();
        let out = std::process::Command::new(&copy)
            .args(["smoke::tests::child_", "--test-threads", "4"])
            .env(CHILD_ENV, "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{text}
{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains("6 passed; 0 failed"), "{text}");
        std::fs::remove_dir_all(dir.parent().unwrap()).ok();
    }

    fn run_smoke(root: &Path, args: &[&str]) -> Result<i32, String> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        run(root, &args)
    }

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("xtask-smoke-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    /// A tiny workspace with package `smoke_demo` whose `all` target bundles `smoke_demo_file`:
    /// one passing and one failing `#[ignore]` test.
    fn demo_workspace(name: &str) -> PathBuf {
        let root = temp_root(name);
        let krate = root.join("crates").join("smoke_demo");
        std::fs::create_dir_all(krate.join("tests")).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nresolver = \"2\"\nmembers = [\"crates/smoke_demo\"]\n",
        )
        .unwrap();
        std::fs::write(
            krate.join("Cargo.toml"),
            "[package]\nname = \"smoke_demo\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\
             autotests = false\n\n[[test]]\nname = \"all\"\npath = \"tests/all.rs\"\n",
        )
        .unwrap();
        std::fs::write(krate.join("tests").join("all.rs"), "mod smoke_demo_file;\n").unwrap();
        std::fs::write(
            krate.join("tests").join("smoke_demo_file.rs"),
            "#[test]\n#[ignore = \"live\"]\nfn passes() {}\n\n\
             #[test]\n#[ignore = \"live\"]\nfn fails() {\n    panic!(\"smoke demo broke\");\n}\n",
        )
        .unwrap();
        root
    }

    #[test]
    fn child_run_rejects_unknown_options_and_bad_values() {
        if !in_child() {
            return;
        }
        let root = temp_root("opts");
        let err = |args: &[&str]| run_smoke(&root, args).unwrap_err();
        assert!(err(&["--bogus"]).contains("unknown option"));
        assert!(err(&["--through"]).contains("needs a value"));
        assert!(err(&["--through", "x"]).contains("M<n>"));
        assert!(err(&["--checks"]).contains("needs a value"));
        let missing = root.join("none.md");
        let e = err(&["--checks", missing.to_str().unwrap()]);
        assert!(e.contains("cannot read"), "{e}");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn child_an_invalid_doc_exits_1_without_touching_it() {
        if !in_child() {
            return;
        }
        let root = temp_root("invalid");
        let doc = root.join("checks.md");
        let text = "## M4\n- [ ] S4.1 | only two\n- [ ] S4.1 | p/smoke_a::t | dup\n";
        std::fs::write(&doc, text).unwrap();
        let code = run_smoke(&root, &["--checks", doc.to_str().unwrap()]).unwrap();
        assert_eq!(code, 1);
        assert_eq!(std::fs::read_to_string(&doc).unwrap(), text);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn child_todo_rows_fail_only_inside_the_through_range_and_l_rows_are_ignored() {
        if !in_child() {
            return;
        }
        let root = temp_root("todo");
        let doc = root.join("checks.md");
        let text = "## M1\n- [ ] L1.1 | open the bot | sees it\n## M4\n- [ ] S4.1 | todo | later\n\
                    ## M6\n- [ ] S6.1 | todo | later\n";
        std::fs::write(&doc, text).unwrap();
        let d = doc.to_str().unwrap();
        // No --through: the todo rows are listed but are not a failure.
        assert_eq!(run_smoke(&root, &["--checks", d]).unwrap(), 0);
        // --through M5 reaches S4.1 only; a todo row in range fails the run.
        assert_eq!(
            run_smoke(&root, &["--checks", d, "--through", "M5"]).unwrap(),
            1
        );
        // --through M3 holds no S row at all.
        assert_eq!(
            run_smoke(&root, &["--checks", d, "--through", "M3"]).unwrap(),
            0
        );
        assert_eq!(std::fs::read_to_string(&doc).unwrap(), text);
        std::fs::remove_dir_all(&root).ok();
    }

    /// 2026-11-01: S9.2 (soak) is owner-run: ref `owner` lists them and never
    /// fails `--through`, unlike a `todo` row.
    #[test]
    fn child_owner_rows_never_fail_the_run() {
        if !in_child() {
            return;
        }
        let root = temp_root("owner");
        let doc = root.join("checks.md");
        let text = "## M9
- [ ] S9.2 | owner | soak 3 days
- [ ] S9.3 | owner | other
";
        std::fs::write(&doc, text).unwrap();
        let d = doc.to_str().unwrap();
        assert_eq!(
            run_smoke(&root, &["--checks", d, "--through", "M9"]).unwrap(),
            0
        );
        assert_eq!(run_smoke(&root, &["--checks", d]).unwrap(), 0);
        assert_eq!(std::fs::read_to_string(&doc).unwrap(), text);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn child_a_missing_package_manifest_is_reported() {
        if !in_child() {
            return;
        }
        let root = temp_root("nopkg");
        let doc = root.join("checks.md");
        std::fs::write(&doc, "## M4\n- [ ] S4.1 | ghost/smoke_x::t | never runs\n").unwrap();
        let err = run_smoke(&root, &["--checks", doc.to_str().unwrap()]).unwrap_err();
        assert!(
            err.contains("cannot read") && err.contains("ghost"),
            "{err}"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn child_a_real_cargo_run_ticks_passing_rows_and_leaves_failing_ones() {
        if !in_child() {
            return;
        }
        let root = demo_workspace("demo");
        let doc = root.join("checks.md");
        std::fs::write(
            &doc,
            "## M4\r\n- [ ] S4.1 | smoke_demo/smoke_demo_file::passes | runs\r\n\
             - [ ] S4.2 | smoke_demo/smoke_demo_file::fails | breaks\r\n\
             - [x] S4.3 | smoke_demo/smoke_demo_file::passes | again | 2026-01-01\r\n",
        )
        .unwrap();
        let code = run_smoke(&root, &["--checks", doc.to_str().unwrap()]).unwrap();
        assert_eq!(code, 1, "one row failed");
        let text = std::fs::read_to_string(&doc).unwrap();
        let today = civil_date(now_days().unwrap());
        let lines: Vec<&str> = text.split("\r\n").collect();
        assert_eq!(
            lines[1],
            format!("- [x] S4.1 | smoke_demo/smoke_demo_file::passes | runs | {today}")
        );
        assert_eq!(
            lines[2],
            "- [ ] S4.2 | smoke_demo/smoke_demo_file::fails | breaks"
        );
        // A re-run row swaps its old date for today's.
        assert_eq!(
            lines[3],
            format!("- [x] S4.3 | smoke_demo/smoke_demo_file::passes | again | {today}")
        );
        std::fs::remove_dir_all(&root).ok();
    }
}
