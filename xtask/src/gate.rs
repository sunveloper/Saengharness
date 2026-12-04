//! `cargo xtask gate`: the whole pre-commit chain in one process, each check timed
//! ([gate](../../docs/dev-scripts.md#gate)).
//!
//! `.githooks/pre-commit` runs this instead of eleven `cargo xtask check-*` invocations, so the
//! hook pays one cargo lock, the checks see one environment, and a commit's cost is visible: every
//! check prints a `start` line and an `ok`/`failed` line with its milliseconds, then one total.
//! Costs are measured, not guessed (owner, 2026-11-04: which check actually takes the minutes).
//!
//! Owner 2026-11-21: the measured split showed `check-tests-pass` taking 328-333 s of a commit
//! against 12 s for the other eleven checks (96.5% of the cost: an instrumented `cargo llvm-cov`
//! build plus the whole `bot` suite), so it left the
//! hook chain. It still runs by hand, `cargo xtask check-tests-pass` (add `--update-baseline` to
//! refresh `xtask/coverage-baseline.json`), and `cargo xtask gate --only check-tests-pass` finds
//! it through [`MANUAL`].

use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

type Task = fn(&Path, &[String]) -> Result<i32, String>;

/// The chain in hook order; a check added to the gate lands here and in the docs.
const CHECKS: &[(&str, Task)] = &[
    ("check-runtime", crate::check_runtime::run),
    ("check-branch", crate::check_branch::run),
    ("check-author", crate::check_author::run),
    ("check-fmt", crate::check_fmt::run),
    ("check-config", crate::check_config::run),
    ("check-lang", crate::check_lang::run),
    ("check-silent", crate::check_silent::run),
    ("check-tests", crate::check_tests::run),
];

/// Checks the hook no longer runs, reachable by hand through `--only` (owner 2026-11-21; check-smoke 2026-11-27).
const MANUAL: &[(&str, Task)] = &[
    ("check-tests-pass", crate::check_tests_pass::run),
    ("check-smoke", crate::check_smoke::run),
];

/// A check's line: `start`, or the line that closes it with its own milliseconds.
enum Phase {
    Start,
    Ok(u64),
    Failed(u64),
}
pub fn run(root: &Path, args: &[String]) -> Result<i32, String> {
    let only = match args {
        [] => None,
        [flag, name] if flag == "--only" => Some(name.as_str()),
        _ => return Err("usage: cargo xtask gate [--only <check>]".to_owned()),
    };
    drive(root, &pick(only)?)
}

/// Runs `checks` in order, printing the two lines per check and one total; the first failure stops
/// the chain. Takes the list as an argument so a test can drive the loop with its own checks.
fn drive(root: &Path, checks: &[(&str, Task)]) -> Result<i32, String> {
    let began = Instant::now();
    for (name, task) in checks {
        println!("{}", line(name, Phase::Start, SystemTime::now()));
        let check_began = Instant::now();
        let closed = |phase: fn(u64) -> Phase| {
            let ms = check_began.elapsed().as_millis() as u64;
            println!("{}", line(name, phase(ms), SystemTime::now()));
            ms
        };
        match task(root, &[]) {
            Ok(0) => {
                closed(Phase::Ok);
            }
            Ok(code) => {
                closed(Phase::Failed);
                return Ok(code);
            }
            Err(error) => {
                closed(Phase::Failed);
                return Err(format!("{name}: {error}"));
            }
        }
    }
    println!("{}", total_line(checks.len(), began.elapsed()));
    Ok(0)
}

/// The checks `only` selects, in chain order: a named check is looked up in the hook chain and in
/// [`MANUAL`]; no name = the hook chain alone. An unknown name lists every check.
fn pick(only: Option<&str>) -> Result<Vec<(&'static str, Task)>, String> {
    let all = || CHECKS.iter().chain(MANUAL.iter()).copied();
    let picked: Vec<(&'static str, Task)> = match only {
        Some(wanted) => all().filter(|(name, _)| *name == wanted).collect(),
        None => CHECKS.to_vec(),
    };
    if picked.is_empty() {
        let names: Vec<&str> = all().map(|(name, _)| name).collect();
        // silent-ok: the `--only` name for the error message; `None` is the whole chain, no error
        let wanted = only.unwrap_or_default();
        return Err(format!(
            "no check named {wanted:?}; checks: {}",
            names.join(", ")
        ));
    }
    Ok(picked)
}

/// One check line: the wall clock (UTC, ms precision) plus that check's own milliseconds.
fn line(name: &str, phase: Phase, at: SystemTime) -> String {
    let stamp = chrono::DateTime::<chrono::Utc>::from(at).format("%Y-%m-%dT%H:%M:%S%.3fZ");
    match phase {
        Phase::Start => format!("gate: {name} start at={stamp}"),
        Phase::Ok(ms) => format!("gate: {name} ok end={stamp} ms={ms}"),
        Phase::Failed(ms) => format!("gate: {name} failed end={stamp} ms={ms}"),
    }
}

fn total_line(checks: usize, total: Duration) -> String {
    format!("gate ok: {checks} check(s) in {} ms", total.as_millis())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    /// The chain `.githooks/pre-commit` runs; a new check lands here and in the docs.
    #[test]
    fn checks_run_in_the_hook_order() {
        let names: Vec<&str> = CHECKS.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            vec![
                "check-runtime",
                "check-branch",
                "check-author",
                "check-fmt",
                "check-config",
                "check-lang",
                "check-silent",
                "check-tests",
            ]
        );
    }

    /// Owner 2026-11-21: the coverage gate is manual only, still reachable with `--only`.
    #[test]
    fn the_coverage_gate_is_manual_only_and_still_reachable() {
        assert!(
            !CHECKS.iter().any(|(name, _)| *name == "check-tests-pass"),
            "a commit must not pay the coverage run"
        );
        assert_eq!(
            MANUAL.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
            ["check-tests-pass", "check-smoke"]
        );
        let picked = pick(Some("check-tests-pass")).expect("manual check");
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].0, "check-tests-pass");
        assert_eq!(pick(None).expect("the chain").len(), CHECKS.len());
    }

    /// Owner 2026-11-27: smokes are optional; check-smoke is manual only, still reachable.
    #[test]
    fn check_smoke_is_manual_only_and_still_reachable() {
        assert!(
            !CHECKS.iter().any(|(name, _)| *name == "check-smoke"),
            "the hook must not require a smoke"
        );
        let picked = pick(Some("check-smoke")).expect("manual check");
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].0, "check-smoke");
    }

    /// 2026-01-01T00:00:00.123Z, a fixed instant so the line is comparable byte for byte.
    fn at() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_millis(1_767_225_600_123)
    }

    #[test]
    fn a_start_line_carries_the_timestamp_and_no_duration() {
        assert_eq!(
            line("check-fmt", Phase::Start, at()),
            "gate: check-fmt start at=2026-01-01T00:00:00.123Z"
        );
    }

    #[test]
    fn an_end_line_adds_ms_and_the_total_sums_the_checks() {
        assert_eq!(
            line("check-fmt", Phase::Ok(2333), at()),
            "gate: check-fmt ok end=2026-01-01T00:00:00.123Z ms=2333"
        );
        assert_eq!(
            line("check-tests", Phase::Failed(40), at()),
            "gate: check-tests failed end=2026-01-01T00:00:00.123Z ms=40"
        );
        assert_eq!(
            total_line(10, Duration::from_millis(187_400)),
            "gate ok: 10 check(s) in 187400 ms"
        );
    }

    fn pass(_: &Path, _: &[String]) -> Result<i32, String> {
        Ok(0)
    }

    fn rule_failure(_: &Path, _: &[String]) -> Result<i32, String> {
        Ok(1)
    }

    fn setup_error(_: &Path, _: &[String]) -> Result<i32, String> {
        Err("boom".to_owned())
    }

    #[test]
    fn a_clean_chain_returns_zero_and_a_rule_failure_stops_it_with_its_code() {
        let all_pass: &[(&str, Task)] = &[("first", pass), ("second", pass)];
        assert_eq!(drive(Path::new("."), all_pass), Ok(0));
        let failing: &[(&str, Task)] =
            &[("first", pass), ("second", rule_failure), ("never", pass)];
        assert_eq!(drive(Path::new("."), failing), Ok(1));
    }

    #[test]
    fn a_check_that_cannot_run_fails_with_its_own_name() {
        let broken: &[(&str, Task)] = &[("first", pass), ("second", setup_error)];
        assert_eq!(
            drive(Path::new("."), broken),
            Err("second: boom".to_owned())
        );
    }

    #[test]
    fn run_rejects_bad_arguments_and_runs_a_named_check_on_the_real_repo() {
        let root = crate::util::repo_root();
        let usage = run(&root, &["--bogus".to_owned()]).expect_err("bad flag");
        assert!(usage.starts_with("usage: cargo xtask gate"), "{usage}");
        assert_eq!(
            run(&root, &["--only".to_owned(), "check-runtime".to_owned()]),
            Ok(0)
        );
    }

    #[test]
    fn only_picks_one_check_and_an_unknown_name_lists_them() {
        let one = pick(Some("check-fmt")).expect("known check");
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].0, "check-fmt");
        assert_eq!(pick(None).expect("whole chain").len(), CHECKS.len());
        let err = pick(Some("check-nope")).expect_err("unknown");
        assert!(err.starts_with("no check named \"check-nope\""), "{err}");
    }
}
