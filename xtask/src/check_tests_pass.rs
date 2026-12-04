//! `cargo xtask check-tests-pass`: staged source changes must pass their package's tests
//! (pass rate 100% — CI green) and keep every staged file's own line coverage >= 80%
//! (`cargo llvm-cov` per changed file, owner 2026-10-29: the package average can hide one
//! badly-covered file; Codecov-style patch coverage). A deleted source file never counts.
//! Since owner 2026-11-21 the floor is a ratchet for files that were already below it:
//! `xtask/coverage-baseline.json` keeps their measured heads, and a staged file may not drop
//! below its own entry (`--update-baseline` rewrites the JSON from a real run). The check is no
//! longer in `cargo xtask gate` (owner 2026-11-21: it dominated every commit); run it by hand or
//! with `cargo xtask gate --only check-tests-pass`. docs/dev-scripts.md#check-tests-pass.
//! Merge commits on main pass; a commit staging no source passes without running cargo.
//! `--since <ref>` (feedback theme 10): judge the committed branch instead of the index, i.e.
//! the changes `merge-base(<ref>, HEAD)..HEAD`; no soft-reset trick before a merge.

use crate::check_smoke::{in_tests_dir, parse_status, show, test_region_stats};
use crate::cov_limits;
use crate::util;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The pass-rate gate: every test must pass.
const GATE_RATE: f64 = 100.0;
/// The line-coverage gate (percent).
const GATE_COVERAGE: f64 = 80.0;
/// The ratchet (owner 2026-11-21): a file that was already below the floor at HEAD keeps its own
/// measured heads here, and may not drop more than [`BASELINE_SLACK`] below them.
const BASELINE: &str = "xtask/coverage-baseline.json";
/// How far under its baseline a file may sit and still commit (percent).
const BASELINE_SLACK: f64 = 0.1;
/// Floating-point guard for the slack comparison: `75.9 - 0.1` is `75.80000000000001` in f64, so a
/// file exactly at the slack would otherwise fail.
const EPS: f64 = 1e-9;
const LLVM_COV_VERSION: &str = "0.9.2";

pub fn run(_root: &Path, args: &[String]) -> Result<i32, String> {
    run_in(Path::new("."), args)
}

/// What the gate judges: the index against `HEAD` (the commit being made), or a committed
/// branch `HEAD` against its merge base with `--since <ref>`.
#[derive(Debug, PartialEq)]
enum Changes {
    Staged,
    Since { base: String },
}

impl Changes {
    /// `git diff` arguments before the shared `--name-status` / `-U0` options.
    fn diff_args(&self) -> Vec<&str> {
        match self {
            Changes::Staged => vec!["diff", "--cached"],
            Changes::Since { base } => vec!["diff", base.as_str(), "HEAD"],
        }
    }
    /// The `git show` spec of `path` after the change.
    fn new_spec(&self, path: &str) -> String {
        match self {
            Changes::Staged => format!(":{path}"),
            Changes::Since { .. } => format!("HEAD:{path}"),
        }
    }
    /// The revision the change starts from (`HEAD` for a commit being made).
    fn old_rev(&self) -> &str {
        match self {
            Changes::Staged => "HEAD",
            Changes::Since { base } => base.as_str(),
        }
    }
}

/// `(--update-baseline given, --since ref)`; any other argument is a usage error.
fn parse_args(args: &[String]) -> Result<(bool, Option<String>), String> {
    let (mut update, mut since) = (false, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--update-baseline" => update = true,
            "--since" => match it.next() {
                Some(r) if !r.starts_with('-') => since = Some(r.clone()),
                _ => return Err("--since needs a ref (e.g. origin/main)".to_owned()),
            },
            other => return Err(format!("unknown option {other:?}")),
        }
    }
    Ok((update, since))
}

fn run_in(cwd: &Path, args: &[String]) -> Result<i32, String> {
    let (update, since) = parse_args(args)?;
    if since.is_none() && util::git(cwd, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok() {
        println!("check-tests-pass ok: merge commit on main");
        return Ok(0);
    }
    let manifest = match std::fs::read_to_string(cwd.join("Cargo.toml")) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("check-tests-pass ok: no Cargo.toml; nothing to run");
            return Ok(0);
        }
        Err(e) => return Err(format!("cannot read Cargo.toml: {e}")),
    };
    let Some(root_pkg) = package_name_from(&manifest) else {
        return Err(
            "Cargo.toml has no [package] name; cannot map source paths to packages".to_string(),
        );
    };
    let changes = match &since {
        None => Changes::Staged,
        Some(r) => {
            let base = util::git(cwd, &["merge-base", r, "HEAD"])
                .map_err(|e| format!("--since {r}: no merge base with HEAD: {e}"))?;
            println!(
                "check-tests-pass: judging {}..HEAD (--since {r})",
                &base.trim()[..base.trim().len().min(10)]
            );
            Changes::Since {
                base: base.trim().to_owned(),
            }
        }
    };
    let mut status_args = changes.diff_args();
    status_args.extend(["--name-status", "-z", "--no-renames"]);
    let out = util::git(cwd, &status_args)?;
    // Staged source paths grouped by their package: the gate judges these files' own
    // coverage, not the package average.
    let mut staged: Vec<(String, Vec<String>)> = Vec::new();
    for (status, path) in parse_status(&out) {
        if !counts_as_source(status, &path) {
            continue;
        }
        // A modified file whose every hunk lies inside `#[cfg(test)]` is a test-only change:
        // it lands without the package being at 80% yet (incremental test commits). A new
        // file is always source: its tests must arrive in the same commit.
        if status == 'M' {
            let mut diff_args = changes.diff_args();
            diff_args.extend(["--text", "-U0", "--", &path]);
            let diff = util::git(cwd, &diff_args)?;
            let (total, test) = test_region_stats(
                &diff,
                &show(cwd, &changes.new_spec(&path)),
                &show(cwd, &format!("{}:{path}", changes.old_rev())),
            );
            if total > 0 && total == test {
                continue;
            }
        }
        let pkg = package_of(&path, &root_pkg);
        match staged.iter_mut().find(|(name, _)| *name == pkg) {
            Some((_, files)) => files.push(path),
            None => staged.push((pkg, vec![path])),
        }
    }
    staged.sort_by(|a, b| a.0.cmp(&b.0));
    if staged.is_empty() {
        match &since {
            None => println!("check-tests-pass ok: no source staged"),
            Some(r) => println!("check-tests-pass ok: no source changed since {r}"),
        }
        return Ok(0);
    }
    require_llvm_cov(cwd)?;
    if update {
        return update_baseline(cwd, &staged, &root_pkg, changes.old_rev());
    }
    let mut failures = 0usize;
    for (pkg, files) in &staged {
        // The package's own source dir: the report also carries every instrumented-but-
        // untested dependency crate (0% everywhere), which would drown the measurement.
        let src = pkg_src_dir(cwd, pkg, &root_pkg);
        match run_package(cwd, pkg, &src) {
            Ok((passed, failed, covs)) => {
                let fails = gate_lines(pkg, passed, failed, &covs, files, cwd);
                if fails.is_empty() {
                    println!("{}", ok_line(pkg, passed, failed, files.len()));
                } else {
                    for line in fails {
                        println!("{line}");
                    }
                    failures += 1;
                }
            }
            Err(e) => {
                println!("check-tests-pass: {pkg}: {e} (docs/dev-scripts.md#check-tests-pass)");
                failures += 1;
            }
        }
    }
    if failures > 0 { Ok(1) } else { Ok(0) }
}

/// One file's three floor heads, as [`BASELINE`] stores them (percent, one decimal).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Floor {
    lines: f64,
    regions: f64,
    functions: f64,
}

/// Repo-relative path -> that file's measured heads: files that were below the floor already.
type Baseline = std::collections::BTreeMap<String, Floor>;

/// [`BASELINE`] as it stands; a missing file is an empty baseline (new files still have to clear
/// the floor), an unreadable one is a setup error (the gate then fails closed).
fn load_baseline(cwd: &Path) -> Result<Baseline, String> {
    let text = match std::fs::read_to_string(cwd.join(BASELINE)) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Baseline::new()),
        Err(error) => return Err(format!("cannot read {BASELINE}: {error}")),
    };
    parse_baseline(&text)
}

fn parse_baseline(text: &str) -> Result<Baseline, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("{BASELINE}: {e}"))?;
    let Some(root) = value.as_object() else {
        return Err(format!("{BASELINE}: not a JSON object of path -> heads"));
    };
    let mut baseline = Baseline::new();
    for (path, entry) in root {
        let Some(heads) = entry.as_object() else {
            return Err(format!("{BASELINE}: {path} is not an object"));
        };
        let head = |name: &str| match heads.get(name).and_then(serde_json::Value::as_f64) {
            Some(pct) => Ok(pct),
            None => Err(format!("{BASELINE}: {path}.{name} is not a number")),
        };
        baseline.insert(
            path.clone(),
            Floor {
                lines: head("lines")?,
                regions: head("regions")?,
                functions: head("functions")?,
            },
        );
    }
    Ok(baseline)
}

/// [`BASELINE`]'s text for `baseline`, paths sorted (`BTreeMap` order).
fn baseline_json(baseline: &Baseline) -> String {
    let mut root = serde_json::Map::new();
    for (path, floor) in baseline {
        let mut heads = serde_json::Map::new();
        heads.insert("lines".to_owned(), serde_json::json!(round1(floor.lines)));
        heads.insert(
            "regions".to_owned(),
            serde_json::json!(round1(floor.regions)),
        );
        heads.insert(
            "functions".to_owned(),
            serde_json::json!(round1(floor.functions)),
        );
        root.insert(path.clone(), serde_json::Value::Object(heads));
    }
    match serde_json::to_string_pretty(&serde_json::Value::Object(root)) {
        Ok(mut text) => {
            text.push('\n');
            text
        }
        Err(error) => {
            eprintln!("xtask: {BASELINE} not serialized: {error}");
            "{}\n".to_owned()
        }
    }
}

/// A percent at one decimal (the JSON's precision).
fn round1(pct: f64) -> f64 {
    (pct * 10.0).round() / 10.0
}

/// Whether `pct` clears one head: the 80% floor, or else the file's own baseline entry (capped at
/// the floor, so a stale entry can never demand more than 80%, nor excuse a drop past
/// [`BASELINE_SLACK`]). No entry under the floor = the plain floor (new files stay >= 80%).
fn clears_floor(pct: f64, baseline: Option<f64>) -> bool {
    if pct >= GATE_COVERAGE {
        return true;
    }
    match baseline {
        Some(floor) => pct + EPS >= floor.min(GATE_COVERAGE) - BASELINE_SLACK,
        None => false,
    }
}

/// `cov.name` as a repo-relative, forward-slash path (the baseline's key).
fn relative_path(report_name: &str, cwd: &Path) -> Option<String> {
    let norm = |s: &str| s.strip_prefix(r"\\?\").unwrap_or(s).replace('\\', "/");
    let name = norm(report_name);
    let base = norm(&cwd.to_string_lossy());
    let rest = name.strip_prefix(base.trim_end_matches('/'))?;
    Some(rest.trim_start_matches('/').to_owned())
}

/// The repo-relative prefix of a package's own sources, e.g. `crates/bot/src/`.
fn package_src_prefix(pkg: &str, root_pkg: &str) -> String {
    if pkg == root_pkg {
        "src/".to_owned()
    } else {
        format!("crates/{pkg}/src/")
    }
}

/// Every measured file under `cwd`, with the three heads the gate judges (regions recounted from
/// the segments, like the gate).
fn measured_floors(cwd: &Path, covs: &[FileCov]) -> Vec<(String, Floor)> {
    // The run's cwd is `.`: absolutize it before stripping, like `report_file_matches` does.
    let base = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut floors = Vec::new();
    for cov in covs {
        let Some(path) = relative_path(&cov.name, &base) else {
            continue;
        };
        let source = match std::fs::read_to_string(base.join(&path)) {
            Ok(text) => Some(text),
            Err(error) => {
                eprintln!(
                    "xtask: {path} unreadable, its region head falls back to the report: {error}"
                );
                None
            }
        };
        let (r_covered, r_count) = region_pair(cov, source.as_deref());
        let (l_covered, l_count) = line_pair(cov, source.as_deref());
        floors.push((
            path,
            Floor {
                lines: round1(coverage_pct(l_covered, l_count)),
                regions: round1(coverage_pct(r_covered, r_count)),
                functions: round1(coverage_pct(cov.functions.0, cov.functions.1)),
            },
        ));
    }
    floors
}

/// A file that was already there before the change (`rev` = `HEAD`, or the `--since` merge base):
/// only such a file may keep a below-floor level, so a new module still arrives at 80% or better.
fn exists_at(cwd: &Path, rev: &str, path: &str) -> bool {
    util::git(cwd, &["cat-file", "-e", &format!("{rev}:{path}")]).is_ok()
}

/// A file that was already below the floor on any head when the baseline was written.
fn under_floor(floor: &Floor) -> bool {
    floor.lines < GATE_COVERAGE || floor.regions < GATE_COVERAGE || floor.functions < GATE_COVERAGE
}

/// `--update-baseline` (owner 2026-11-21): one real `cargo llvm-cov` run per staged package, then
/// [`BASELINE`] rewritten with every measured file that sits under the floor on any head. Entries
/// of the packages this run measured are replaced as a set; the others stay. A failing suite
/// writes nothing (its coverage is not trustworthy).
fn update_baseline(
    cwd: &Path,
    staged: &[(String, Vec<String>)],
    root_pkg: &str,
    old_rev: &str,
) -> Result<i32, String> {
    let mut baseline = load_baseline(cwd)?;
    for (pkg, _files) in staged {
        let src = pkg_src_dir(cwd, pkg, root_pkg);
        let (passed, failed, covs) = run_package(cwd, pkg, &src)?;
        let rate = rate_pct(passed, failed);
        if rate < GATE_RATE {
            println!(
                "check-tests-pass: {pkg}: pass rate {rate:.1}% ({passed}/{}) below the {GATE_RATE}% gate; baseline not written (docs/dev-scripts.md#check-tests-pass)",
                passed + failed
            );
            return Ok(1);
        }
        let prefix = package_src_prefix(pkg, root_pkg);
        baseline.retain(|path, _| !path.starts_with(&prefix));
        for (path, floor) in measured_floors(cwd, &covs) {
            if !under_floor(&floor) {
                continue;
            }
            // The ratchet is for files that were already below the floor: a file born in this
            // commit has no `HEAD:` blob, so it must clear the plain 80% gate instead.
            if !exists_at(cwd, old_rev, &path) {
                println!(
                    "check-tests-pass: {path} is new and under the floor; no baseline entry (a new file must clear {GATE_COVERAGE}%)"
                );
                continue;
            }
            baseline.insert(path, floor);
        }
        println!(
            "check-tests-pass: {pkg}: pass {passed}/{} (100%), measured {} file(s)",
            passed + failed,
            covs.len()
        );
    }
    let text = baseline_json(&baseline);
    std::fs::write(cwd.join(BASELINE), text)
        .map_err(|e| format!("cannot write {BASELINE}: {e}"))?;
    println!(
        "check-tests-pass: baseline updated: {} file(s) under the {GATE_COVERAGE}% floor -> {BASELINE}",
        baseline.len()
    );
    Ok(0)
}

/// One head's failure line; `floor` = the file's baseline entry for that head, when it has one.
fn head_failure(
    pkg: &str,
    path: &str,
    label: &str,
    pct: f64,
    covered: u64,
    count: u64,
    floor: Option<f64>,
) -> String {
    match floor {
        Some(floor) => format!(
            "check-tests-pass: {pkg}: {path} {label} coverage {pct:.1}% ({covered}/{count}) below the {GATE_COVERAGE}% gate and under its baseline {floor:.1}% (must stay >= {:.1}%, never above {GATE_COVERAGE}%); add tests (docs/dev-scripts.md#check-tests-pass)",
            floor.min(GATE_COVERAGE) - BASELINE_SLACK
        ),
        None => format!(
            "check-tests-pass: {pkg}: {path} {label} coverage {pct:.1}% ({covered}/{count}) below the {GATE_COVERAGE}% gate; add tests (docs/dev-scripts.md#check-tests-pass)"
        ),
    }
}

/// Strip session state only from the coverage process tree; keep Cargo and OS settings.
fn coverage_command(cwd: &Path) -> Command {
    let mut cmd = Command::new(util::cargo());
    cmd.current_dir(cwd).arg("llvm-cov");
    for (key, _) in std::env::vars_os() {
        let upper = key.to_string_lossy().to_ascii_uppercase();
        if upper.starts_with("SAENGHARNESS_") || upper.starts_with("DEEPSEEK_") {
            cmd.env_remove(key);
        }
    }
    cmd
}

fn require_llvm_cov(cwd: &Path) -> Result<(), String> {
    let install = format!("cargo install cargo-llvm-cov --version {LLVM_COV_VERSION} --locked");
    let out = coverage_command(cwd)
        .arg("--version")
        .output()
        .map_err(|e| format!("op=llvm_cov_version: cannot run cargo: {e}; run `{install}`"))?;
    let version = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        return Err(format!(
            "op=llvm_cov_version status={}: {}; run `{install}`",
            out.status,
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .next()
                .unwrap_or("no stderr")
        ));
    }
    let mut fields = version.split_whitespace();
    if fields.next() != Some("cargo-llvm-cov") || fields.next() != Some(LLVM_COV_VERSION) {
        return Err(format!(
            "op=llvm_cov_version expected={LLVM_COV_VERSION} actual={:?}; run `{install}`",
            version.trim()
        ));
    }
    Ok(())
}

/// Runs the package's tests under coverage: pass/fail counts from the run's
/// `test result:` lines, per-file line totals from the report's `files` records
/// (`--summary-only` is dropped: the gate judges each staged file's own lines).
fn run_package(cwd: &Path, pkg: &str, src: &Path) -> Result<(u64, u64, Vec<FileCov>), String> {
    let report = std::env::temp_dir().join(format!("xtask-cov-{}-{pkg}.json", std::process::id()));
    // Owner caps (2026-10-28): the whole coverage tree runs on 4 cores with 6 GB of RAM.
    let out = cov_limits::run(
        coverage_command(cwd)
            .args(["-p", pkg, "--json", "--output-path"])
            .arg(&report),
    )?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        let results = parse_test_results(&text);
        let tests_failed = results.1 > 0 || text.contains("error: test failed");
        if !tests_failed {
            return Err(cargo_failure(&text, &out.status.to_string()));
        }
        // The tests ran and failed: gate on the parsed pass rate; per-file coverage from
        // the report when llvm-cov still wrote one, else nothing to measure (the rate
        // already rejects).
        let files = std::fs::read_to_string(&report)
            .ok()
            .and_then(|j| parse_coverage_files(&j, src).ok())
            .unwrap_or_default(); // silent-ok: the rate already rejects the commit
        let _ = std::fs::remove_file(&report); // silent-ok: temp report best-effort cleanup
        report_failing(pkg, &text, results.1);
        return Ok((results.0, results.1, files));
    }
    let results = parse_test_results(&text);
    let json = std::fs::read_to_string(&report)
        .map_err(|e| format!("cannot read coverage report: {e}"))?;
    let files = parse_coverage_files(&json, src)?;
    let _ = std::fs::remove_file(&report); // silent-ok: temp report best-effort cleanup
    report_failing(pkg, &text, results.1);
    Ok((results.0, results.1, files))
}

/// Why `cargo llvm-cov` failed before any test did (build error, rustc crash, a tool's own
/// error): one line for the gate's output. A diagnostic is a line that starts with `error`
/// (`error[E..]:`, `error:`), never a crate name like `thiserror` that merely holds the word.
fn cargo_failure(text: &str, status: &str) -> String {
    let mut lines = text.lines().map(str::trim);
    if let Some(diag) = lines.find(|l| l.starts_with("error[") || l.starts_with("error:")) {
        return format!("cargo llvm-cov failed ({status}): {diag}");
    }
    let last = text
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("");
    format!("cargo llvm-cov failed ({status}) with no error line; last output: {last}")
}

/// A staged file counts for the gate: added or modified `.rs` outside any `tests/` dir and
/// not a `tests.rs` (a deletion never counts, owner rule 2026-10-28).
fn counts_as_source(status: char, path: &str) -> bool {
    (status == 'A' || status == 'M')
        && path.ends_with(".rs")
        && !in_tests_dir(path)
        && !util::is_vendored(path)
        && !path.ends_with("tests.rs")
}

/// The cargo package a repo path belongs to: `crates/<name>/...` -> `<name>`, `xtask/...` ->
/// `xtask`, everything else (root `src/`, `build.rs`) -> the root package name.
fn package_of(path: &str, root_pkg: &str) -> String {
    if path == "xtask" || path.starts_with("xtask/") {
        return "xtask".to_string();
    }
    if let Some(name) = path
        .strip_prefix("crates/")
        .and_then(|rest| rest.split('/').next())
        .filter(|name| !name.is_empty())
    {
        return name.to_string();
    }
    root_pkg.to_string()
}

/// The package's own source dir under `cwd` (made absolute): `xtask/src`, `crates/<pkg>/src`,
/// or the root package's `src`. Dependency crates are built instrumented but never tested
/// (0% everywhere); the gate measures files under this dir only.
fn pkg_src_dir(cwd: &Path, pkg: &str, root_pkg: &str) -> PathBuf {
    let cwd = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    if pkg == "xtask" {
        return cwd.join("xtask").join("src");
    }
    if pkg == root_pkg {
        return cwd.join("src");
    }
    cwd.join("crates").join(pkg).join("src")
}

/// The `[package] name` of a `Cargo.toml` text; `None` without a package section or name.
fn package_name_from(manifest: &str) -> Option<String> {
    // silent-ok: the caller turns the None into a setup error, not a silent skip
    let v: toml::Table = toml::from_str(manifest).ok()?;
    v.get("package")?
        .get("name")?
        .as_str()
        .map(|s| s.to_string())
}

/// Passed and failed test counts summed over every `test result:` line (ok and FAILED runs).
fn parse_test_results(out: &str) -> (u64, u64) {
    let mut passed = 0;
    let mut failed = 0;
    for line in out.lines() {
        let Some(rest) = line.trim().strip_prefix("test result: ") else {
            continue;
        };
        passed += seg_count(rest, "passed");
        failed += seg_count(rest, "failed");
    }
    (passed, failed)
}

/// `88 passed` segments of a `test result:` line for one key; a `FAILED.` run prefixes its
/// first segment, so the count is the last token before the key.
fn seg_count(rest: &str, key: &str) -> u64 {
    rest.split(';')
        .filter_map(|seg| {
            let head = seg.trim().strip_suffix(key)?.trim();
            head.rsplit(' ').next()?.parse::<u64>().ok()
        })
        .sum()
}

/// The pass verdict for one package.
fn ok_line(pkg: &str, passed: u64, failed: u64, staged: usize) -> String {
    format!(
        "check-tests-pass ok: {pkg} pass {passed}/{} (100%), file coverage {staged} staged file(s) at the {GATE_COVERAGE}% floor or their ratchet baseline (line and region (macro/const misses excluded), functions; branches unmeasured on stable)",
        passed + failed
    )
}

/// One report file's coverage: the report's (absolute) name plus covered/total pairs for the
/// three floor heads; llvm-cov's `regions` stand for statements. Branches are not a head (owner
/// gate A, 2026-10-30): stable cannot measure them (`--branch` needs nightly); the nightly
/// recipe is in docs/dev-scripts.md#check-tests-pass.
#[derive(Debug, PartialEq)]
struct FileCov {
    name: String,
    lines: (u64, u64),
    /// The report's own region summary: the fallback when the record carries no `segments`.
    regions: (u64, u64),
    functions: (u64, u64),
    /// llvm-cov's per-line segments, the only per-region data the report holds; [`region_pair`]
    /// recounts the region head from them.
    segments: Vec<Seg>,
}

/// One llvm-cov segment as the report writes it: `[line, column, count, has_count,
/// is_region_entry, is_gap_region]`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Seg {
    line: u64,
    count: u64,
    has_count: bool,
    entry: bool,
    gap: bool,
}

/// The record's segments, in report order; an absent or malformed array is empty, and the
/// report's own region summary then stands.
fn segments_of(f: &serde_json::Value) -> Vec<Seg> {
    f["segments"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|r| {
                    let r = r.as_array()?;
                    Some(Seg {
                        line: r.first()?.as_u64()?,
                        count: r.get(2).and_then(|v| v.as_u64()).unwrap_or(0),
                        has_count: r.get(3).and_then(|v| v.as_bool()).unwrap_or(false),
                        entry: r.get(4).and_then(|v| v.as_bool()).unwrap_or(false),
                        gap: r.get(5).and_then(|v| v.as_bool()).unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default() // silent-ok: no segments array means the report's summary head stands
}

/// The report's files under `dir` (the package's own source; dep crates are 0% everywhere
/// and would fail every file), failing closed when none are under it. Per-file records are
/// what the gate judges: the file a commit touches must clear the bar itself.
fn parse_coverage_files(text: &str, dir: &Path) -> Result<Vec<FileCov>, String> {
    let v: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("coverage report: {e}"))?;
    let data = v["data"]
        .as_array()
        .ok_or("coverage report: no data array")?;
    let mut files: Vec<FileCov> = Vec::new();
    for d in data {
        for f in d["files"].as_array().unwrap_or(&Vec::new()) {
            // silent-ok: a record without a filename is not a source file
            let Some(name) = f["filename"].as_str() else {
                continue;
            };
            if !Path::new(name).strip_prefix(dir).is_ok() {
                continue;
            }
            let pair = |key: &str| {
                let s = &f["summary"][key];
                (
                    s["covered"].as_u64().unwrap_or(0),
                    s["count"].as_u64().unwrap_or(0),
                )
            };
            files.push(FileCov {
                name: name.to_string(),
                lines: pair("lines"),
                regions: pair("regions"),
                functions: pair("functions"),
                segments: segments_of(f),
            });
        }
    }
    if files.is_empty() {
        return Err(format!("coverage report: no files under {}", dir.display()));
    }
    Ok(files)
}

/// Whether the report's file name is the staged repo-relative path: exact match after
/// absolutizing both (same cwd, so the same case on Windows), else a normalized-suffix
/// match against separator or `\\?\` drift.
fn report_file_matches(report_name: &str, cwd: &Path, staged: &str) -> bool {
    let expected = std::path::absolute(cwd.join(staged)).unwrap_or_else(|_| cwd.join(staged));
    if Path::new(report_name) == expected {
        return true;
    }
    let norm = |s: &str| s.replace('\\', "/");
    let (name, want) = (norm(report_name), norm(&expected.to_string_lossy()));
    name.ends_with(&want) || want.ends_with(&name)
}

/// Names of the failed tests in a `cargo test` run (`---- name stdout ----` blocks), capped at
/// 10 and de-duplicated: the verdict line alone does not say which test broke.
fn failing_names(text: &str) -> Vec<String> {
    let mut names: Vec<String> = text
        .lines()
        .filter_map(|l| {
            let name = l
                .trim()
                .strip_prefix("---- ")?
                .strip_suffix(" stdout ----")?;
            Some(name.trim().to_owned())
        })
        .collect();
    names.dedup();
    names.truncate(10);
    names
}

/// Prints the failed test names of a below-100% run, plus the first line of each failure body
/// (nothing when none were parsed).
fn report_failing(pkg: &str, text: &str, failed: u64) {
    let names = failing_names(text);
    if failed > 0 && !names.is_empty() {
        println!(
            "check-tests-pass: {pkg}: {failed} failing, first {}: {}",
            names.len(),
            names.join(", ")
        );
        for line in failure_lines(text) {
            println!("check-tests-pass: {pkg}:   {line}");
        }
    }
}

/// The first `n` non-empty lines inside each `---- name stdout ----` body: the panic text.
fn failure_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut inside = false;
    let mut taken = 0;
    for line in text.lines() {
        if line.trim().starts_with("---- ") && line.trim().ends_with(" stdout ----") {
            inside = true;
            taken = 0;
            continue;
        }
        if !inside {
            continue;
        }
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if taken < 3 && !t.starts_with("note: run with") {
            lines.push(t.to_owned());
            taken += 1;
        }
        if taken == 3 {
            inside = false;
        }
    }
    lines.truncate(12);
    lines
}

fn rate_pct(passed: u64, failed: u64) -> f64 {
    let ran = passed + failed;
    if ran == 0 {
        0.0
    } else {
        passed as f64 / ran as f64 * 100.0
    }
}

fn coverage_pct(covered: u64, total: u64) -> f64 {
    if total == 0 {
        100.0
    } else {
        covered as f64 / total as f64 * 100.0
    }
}
/// The region head without the missed regions of macro and `const`/`static` lines (owner
/// 2026-11-21, gate A).
///
/// llvm-cov opens a region for every macro expansion (`tracing::info!`, `t!`, `json!`, `assert!`)
/// and every `const`/`static` initializer, and an expansion region stays at count 0 even when the
/// statement ran: real evidence in `crates/bot/src/backends/harness_turn.rs` (77.3% regions, 80.9%
/// lines at `main` 2026-11-21, 54% of the missed regions on `tracing::` lines, a log-capturing test
/// proving those lines execute). So the raw head failed files whose lines and functions pass, and
/// no test can cover an expansion llvm-cov reports at 0. A region that executed always counts
/// (dropping it would punish macro-heavy test code); only a *missed* region on such a line is left
/// out, so a dead statement on a live line still fails the file. No segments in the report -> the
/// report's own summary stands.
///
/// ponytail: line-granular, so a missed second statement sharing a line with a macro invocation is
/// excused too (rare in this tree); a region-level map would need llvm-cov to export expansion
/// provenance, which it does not.
fn region_pair(cov: &FileCov, source: Option<&str>) -> (u64, u64) {
    if cov.segments.is_empty() {
        return cov.regions;
    }
    let exempt = source.map(exempt_lines).unwrap_or_default(); // silent-ok: an unreadable source exempts nothing
    let mut covered = 0;
    let mut total = 0;
    for s in &cov.segments {
        if !s.entry || s.gap {
            continue;
        }
        let hit = s.has_count && s.count > 0;
        if !hit && exempt.contains(&s.line) {
            continue;
        }
        total += 1;
        if hit {
            covered += 1;
        }
    }
    (covered, total)
}

/// The line head with the same exemption as [`region_pair`] (owner 2026-11-22, same rule): the
/// per-line `segments` recounted so one entry stands for each DISTINCT line that carries an
/// entry non-gap segment; a line is covered when any of its entry non-gap segments has a
/// count > 0. A line that is only missed (every one of its segments 0) AND lies in
/// [`exempt_lines`] is left out of the total: llvm-cov reports the invocation lines of a
/// multi-line macro call (`tracing::warn!(\n ... \n);`) at 0 even when the statement ran —
/// `crates/bot/src/worktree_handoff.rs` was ~85 such lines, capping its raw line coverage near
/// 71.5% so a new file could never clear the floor. A covered line on an exempt source line
/// still counts (only MISSED lines drop, like the region rule), and a dead statement on a
/// non-macro line still fails the file. No segments in the report -> the report's own summary
/// stands (same fallback as [`region_pair`]).
fn line_pair(cov: &FileCov, source: Option<&str>) -> (u64, u64) {
    if cov.segments.is_empty() {
        return cov.lines;
    }
    let exempt = source.map(exempt_lines).unwrap_or_default(); // silent-ok: an unreadable source exempts nothing
    // First hit flag per distinct line, then one head entry per line.
    let mut hit_lines = std::collections::BTreeMap::<u64, bool>::new();
    for s in &cov.segments {
        if !s.entry || s.gap {
            continue;
        }
        let hit = s.has_count && s.count > 0;
        *hit_lines.entry(s.line).or_insert(false) |= hit;
    }
    let mut covered = 0;
    let mut total = 0;
    for (&line, &hit) in &hit_lines {
        if !hit && exempt.contains(&line) {
            continue;
        }
        total += 1;
        if hit {
            covered += 1;
        }
    }
    (covered, total)
}

/// Every 1-based source line inside a macro invocation or a `const`/`static` item, the lines
/// [`region_pair`] leaves out. Comments are skipped, and `const fn` is a function, not an item.
fn exempt_lines(source: &str) -> std::collections::HashSet<u64> {
    let lines: Vec<&str> = source.lines().collect();
    let mut out = std::collections::HashSet::new();
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim_start();
        if t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') {
            i += 1;
            continue;
        }
        let span = if starts_const_item(t) {
            Some(item_end(&lines, i, 0, false))
        } else {
            macro_open(t).map(|col| item_end(&lines, i, col, true))
        };
        match span {
            Some(end) => {
                for line in i..=end.min(lines.len() - 1) {
                    out.insert(line as u64 + 1);
                }
                i = end + 1;
            }
            None => i += 1,
        }
    }
    out
}

/// A `const`/`static` item declaration (any visibility), not `const fn`.
fn starts_const_item(t: &str) -> bool {
    let rest = t
        .strip_prefix("pub(crate) ")
        .or_else(|| t.strip_prefix("pub(super) "))
        .or_else(|| t.strip_prefix("pub "))
        .unwrap_or(t);
    (rest.starts_with("const ") || rest.starts_with("static ")) && !rest.starts_with("const fn ")
}

/// Column of the opening bracket of the first macro call on `t` (`name!(`, `name![`, `name!{`,
/// spaces allowed after `!`); `!=` and an operator `!` are skipped.
fn macro_open(t: &str) -> Option<usize> {
    let chars: Vec<char> = t.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c != '!' || chars.get(i + 1) == Some(&'=') {
            continue;
        }
        let Some(prev) = i.checked_sub(1).and_then(|p| chars.get(p)) else {
            continue;
        };
        if !(prev.is_alphanumeric() || *prev == '_') {
            continue;
        }
        let mut j = i + 1;
        while chars.get(j).is_some_and(|c| c.is_whitespace()) {
            j += 1;
        }
        if matches!(chars.get(j), Some('(') | Some('[') | Some('{')) {
            return Some(j);
        }
    }
    None
}

/// Last line of the construct that starts at `(line, col)` in `lines`: with `macro_call`, the
/// bracket opened at `col` closes it; otherwise (`const`/`static`) it runs to the `;` at depth 0.
fn item_end(lines: &[&str], line: usize, col: usize, macro_call: bool) -> usize {
    let mut depth = 0i32;
    let mut opened = false;
    for (n, text) in lines.iter().enumerate().skip(line) {
        let from = if n == line { col } else { 0 };
        for c in text.chars().skip(from) {
            match c {
                '(' | '[' | '{' => {
                    depth += 1;
                    opened = true;
                }
                ')' | ']' | '}' => {
                    depth -= 1;
                    if depth <= 0 && opened && macro_call {
                        return n;
                    }
                    if depth < 0 {
                        return n;
                    }
                }
                ';' if depth == 0 && !macro_call => return n,
                _ => {}
            }
        }
    }
    lines.len().saturating_sub(1)
}

/// One failure line per metric below the gate: the package's pass rate, then each staged
/// file's own floor heads — the file the commit touches must clear 80% on every measured
/// head (a head with nothing to measure cannot fail: an empty-of-lines file), and one the report does not name fails closed. Empty when the
/// package passes.
fn gate_lines(
    pkg: &str,
    passed: u64,
    failed: u64,
    covs: &[FileCov],
    staged: &[String],
    cwd: &Path,
) -> Vec<String> {
    let mut lines = Vec::new();
    let rate = rate_pct(passed, failed);
    if rate < GATE_RATE {
        lines.push(format!(
            "check-tests-pass: {pkg}: pass rate {rate:.1}% ({passed}/{}) below the {GATE_RATE}% gate; add or fix tests (docs/dev-scripts.md#check-tests-pass)",
            passed + failed
        ));
    }
    let baseline = match load_baseline(cwd) {
        Ok(baseline) => baseline,
        Err(error) => {
            lines.push(format!(
                "check-tests-pass: {pkg}: {error}; gate fails closed"
            ));
            Baseline::new()
        }
    };
    for path in staged {
        let Some(cov) = covs
            .iter()
            .find(|f| report_file_matches(&f.name, cwd, path))
        else {
            // A file of `mod`/`use` declarations has no coverable code, so llvm-cov omits it:
            // unmeasured, not failing. So is a build script: llvm-cov never instruments one.
            // Anything else (a deleted or unread file) fails closed.
            if build_script(path)
                || std::fs::read_to_string(cwd.join(path)).is_ok_and(|t| declarations_only(&t))
            {
                continue;
            }
            lines.push(format!(
                "check-tests-pass: {pkg}: {path} is not in the coverage report; gate fails closed"
            ));
            continue;
        };
        let source = std::fs::read_to_string(cwd.join(path)).ok(); // silent-ok: an unreadable source exempts nothing; the file is still gated
        let entry = baseline.get(path).copied();
        for (label, head, (covered, count)) in [
            ("line", "lines", line_pair(cov, source.as_deref())),
            (
                "regions (stmts, macro/const misses excluded)",
                "regions",
                region_pair(cov, source.as_deref()),
            ),
            ("functions", "functions", cov.functions),
        ] {
            if count == 0 {
                continue; // unmeasured head, not a zero score
            }
            let pct = coverage_pct(covered, count);
            let floor = entry.map(|floor| match head {
                "lines" => floor.lines,
                "regions" => floor.regions,
                _ => floor.functions,
            });
            if !clears_floor(pct, floor) {
                lines.push(head_failure(pkg, path, label, pct, covered, count, floor));
            }
        }
    }
    lines
}

/// A package build script: the root `build.rs` or `crates/<pkg>/build.rs`.
fn build_script(path: &str) -> bool {
    let parts: Vec<&str> = path.split(['/', '\\']).collect();
    matches!(parts.as_slice(), ["build.rs"] | ["crates", _, "build.rs"])
}

/// Whether a source file holds only comments, attributes and single-line `mod`/`use`
/// declarations: nothing llvm-cov can instrument.
fn declarations_only(text: &str) -> bool {
    text.lines().map(str::trim).all(|l| {
        let decl = l
            .strip_prefix("pub(crate) ")
            .or_else(|| l.strip_prefix("pub "))
            .unwrap_or(l);
        l.is_empty()
            || l.starts_with("//")
            || l.starts_with("#[")
            || l.starts_with("#![")
            || ((decl.starts_with("mod ") || decl.starts_with("use ")) && l.ends_with(';'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_declarations_only_file_absent_from_the_report_is_unmeasured() {
        assert!(declarations_only(
            "//! doc\r\n\r\n#[cfg(x)]\r\npub mod a;\r\nmod b;\r\npub(crate) use c::d;\r\n"
        ));
        assert!(!declarations_only("pub mod a;\npub fn f() {}\n"));
        assert!(!declarations_only("pub use a::{\n    b,\n};\n"));
        let dir = std::env::temp_dir().join(format!("ctp-decl-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/lib.rs"), "pub mod a;\n").unwrap();
        std::fs::write(dir.join("src/code.rs"), "pub fn f() {}\n").unwrap();
        let none: Vec<FileCov> = Vec::new();
        assert!(gate_lines("t", 1, 0, &none, &["src/lib.rs".into()], &dir).is_empty());
        assert_eq!(
            gate_lines("t", 1, 0, &none, &["src/code.rs".into()], &dir),
            vec![
                "check-tests-pass: t: src/code.rs is not in the coverage report; gate fails closed"
                    .to_string()
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_build_script_absent_from_the_report_is_unmeasured() {
        for path in ["build.rs", "crates/bot/build.rs", "crates\\bot\\build.rs"] {
            assert!(build_script(path), "{path}");
        }
        for path in [
            "src/build.rs",
            "crates/bot/src/build.rs",
            "crates/a/b/build.rs",
            "xbuild.rs",
        ] {
            assert!(!build_script(path), "{path}");
        }
        let dir = std::env::temp_dir().join(format!("ctp-build-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("crates/p/src")).unwrap();
        std::fs::write(dir.join("crates/p/build.rs"), "fn main() { x() }\n").unwrap();
        std::fs::write(dir.join("crates/p/src/build.rs"), "pub fn f() {}\n").unwrap();
        let none: Vec<FileCov> = Vec::new();
        assert!(gate_lines("p", 1, 0, &none, &["crates/p/build.rs".into()], &dir).is_empty());
        assert_eq!(
            gate_lines("p", 1, 0, &none, &["crates/p/src/build.rs".into()], &dir),
            vec![
                "check-tests-pass: p: crates/p/src/build.rs is not in the coverage report; gate fails closed"
                    .to_string()
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failure_lines_read_the_panic_text() {
        let text = "---- a stdout ----\n\nassertion failed\n\nnote: run with `RUST_BACKTRACE=1`\n---- b stdout ----\nsome text\n";
        assert_eq!(failure_lines(text), vec!["assertion failed", "some text"]);
        assert!(failure_lines("all ok").is_empty());
    }

    #[test]
    fn failing_names_read_the_test_blocks() {
        let text = "running 3 tests\n---- jobs::a stdout ----\nboom\n---- jobs::b stdout ----\nboom\n\ntest result: FAILED. 1 passed; 2 failed";
        assert_eq!(failing_names(text), vec!["jobs::a", "jobs::b"]);
        assert!(failing_names("test result: ok. 3 passed; 0 failed").is_empty());
        let many: String = (0..12)
            .map(|i| format!("---- t{i} stdout ----\n"))
            .collect();
        assert_eq!(failing_names(&many).len(), 10, "capped at ten");
    }

    #[test]
    fn only_added_or_modified_rs_outside_tests_counts() {
        assert!(counts_as_source('A', "src/new.rs"));
        assert!(counts_as_source('M', "crates/bot/src/dashboard.rs"));
        assert!(counts_as_source('M', "src/bin.rs"));
        // A deletion never counts (owner rule).
        assert!(!counts_as_source('D', "src/old.rs"));
        assert!(!counts_as_source('A', "tests/new.rs"));
        assert!(!counts_as_source('M', "src/tests.rs"));
        assert!(!counts_as_source('A', "crates/bot/tests/fixtures/a.json"));
        assert!(!counts_as_source('M', "docs/x.md"));
        // Vendored third-party source (owner 2026-11-17) is not this repo's code.
        assert!(!counts_as_source(
            'A',
            "vendors/craft-anything-patched/crates/mcp/src/lib.rs"
        ));
    }

    #[test]
    fn paths_map_to_their_packages() {
        assert_eq!(package_of("crates/bot/src/x.rs", "saengharness"), "bot");
        assert_eq!(
            package_of("crates/memory/src/store.rs", "saengharness"),
            "memory"
        );
        assert_eq!(package_of("xtask/src/util.rs", "saengharness"), "xtask");
        assert_eq!(package_of("src/main.rs", "saengharness"), "saengharness");
        assert_eq!(package_of("build.rs", "saengharness"), "saengharness");
    }

    #[test]
    fn root_package_name_comes_from_the_manifest() {
        assert_eq!(
            package_name_from("[package]\nname = \"saengharness\"\nversion = \"0.1.0\"\n"),
            Some("saengharness".to_string())
        );
        assert_eq!(
            package_name_from("[workspace]\nmembers = [\"crates/*\"]\n"),
            None
        );
        assert_eq!(package_name_from("not a manifest"), None);
    }

    #[test]
    fn test_results_sum_ok_and_failed_runs() {
        let out = "running 2 tests\ntest a ... ok\ntest b ... FAILED\nfailures:\ntest result: \
                   FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n\
                   test result: ok. 88 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n";
        assert_eq!(parse_test_results(out), (89, 1));
        assert_eq!(parse_test_results("no results here"), (0, 0));
    }

    #[test]
    fn each_package_measures_its_own_source_dir() {
        let cwd = Path::new("C:\\r");
        assert_eq!(
            pkg_src_dir(cwd, "xtask", "saengharness"),
            PathBuf::from("C:\\r\\xtask\\src")
        );
        assert_eq!(
            pkg_src_dir(cwd, "bot", "saengharness"),
            PathBuf::from("C:\\r\\crates\\bot\\src")
        );
        assert_eq!(
            pkg_src_dir(cwd, "saengharness", "saengharness"),
            PathBuf::from("C:\\r\\src")
        );
    }

    // Not compiled under `cargo llvm-cov`: the nested gate run stacks `-C instrument-coverage`
    // on the inherited RUSTFLAGS until rustc crashes (0xc0000409); the live smoke
    // `pre_commit_pass_gate_runs_in_the_hook_chain` covers this flow outside instrumentation.
    #[cfg(not(coverage))]
    #[test]
    fn run_in_runs_the_gate_on_a_staged_source() {
        let tmp = std::env::temp_dir().join(format!("xtask-ctp-e2e-{}", std::process::id()));
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        assert!(util::git(&tmp, &["init", "-q"]).is_ok());
        assert!(util::git(&tmp, &["config", "user.name", "t"]).is_ok());
        assert!(util::git(&tmp, &["config", "user.email", "t@t.invalid"]).is_ok());
        std::fs::write(
            tmp.join("Cargo.toml"),
            "[package]\nname = \"gate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        let covered = "pub fn a() -> i32 { 1 }\n\n#[cfg(test)]\nmod tests {\n    use crate::a;\n    #[test]\n    fn t() { assert_eq!(a(), 1); }\n}\n";
        std::fs::write(tmp.join("src").join("lib.rs"), covered).unwrap();
        assert!(util::git(&tmp, &["add", "."]).is_ok());
        assert_eq!(
            run_in(&tmp, &[]).unwrap(),
            0,
            "covered crate passes the gate"
        );
        // An uncovered function drops the package below the 80% coverage gate. It is
        // inserted BEFORE the file's test module (repo convention: tests last) so the hunk
        // sits outside the test region and stays gated.
        std::fs::write(
            tmp.join("src").join("lib.rs"),
            "pub fn a() -> i32 { 1 }\npub fn b() -> i32 { 2 }\n\n#[cfg(test)]\nmod tests {\n    use crate::a;\n    #[test]\n    fn t() { assert_eq!(a(), 1); }\n}\n",
        )
        .unwrap();
        assert!(util::git(&tmp, &["add", "."]).is_ok());
        assert_eq!(run_in(&tmp, &[]).unwrap(), 1);
        // A test-only modification (every hunk inside `#[cfg(test)]`) lands without the gate.
        std::fs::write(
            tmp.join("src").join("lib.rs"),
            "pub fn a() -> i32 { 1 }\npub fn b() -> i32 { 2 }\n\n#[cfg(test)]\nmod tests {\n    use crate::{a, b};\n    #[test]\n    fn t() { assert_eq!(a() + b(), 3); }\n}\n",
        )
        .unwrap();
        assert!(util::git(&tmp, &["add", "."]).is_ok());
        assert_eq!(run_in(&tmp, &[]).unwrap(), 0);
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn run_in_skips_on_no_manifest_no_source_and_merges() {
        let tmp = std::env::temp_dir().join(format!("xtask-ctp-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        assert!(util::git(&tmp, &["init", "-q"]).is_ok());
        assert!(util::git(&tmp, &["config", "user.name", "t"]).is_ok());
        assert!(util::git(&tmp, &["config", "user.email", "t@t.invalid"]).is_ok());
        // Unknown option errors before anything else.
        assert!(run_in(&tmp, &["--bogus".to_string()]).is_err());
        // No Cargo.toml: skip without running cargo.
        assert_eq!(run_in(&tmp, &[]).unwrap(), 0);
        // Merge commit on main (MERGE_HEAD present): skip.
        std::fs::write(tmp.join("Cargo.toml"), "[package]\nname = \"t\"\n").unwrap();
        assert!(util::git(&tmp, &["add", "Cargo.toml"]).is_ok());
        assert!(util::git(&tmp, &["commit", "-q", "-m", "seed"]).is_ok());
        let head = util::git(&tmp, &["rev-parse", "HEAD"]).unwrap();
        let gitdir = util::git(&tmp, &["rev-parse", "--absolute-git-dir"]).unwrap();
        std::fs::write(Path::new(gitdir.trim()).join("MERGE_HEAD"), head.trim()).unwrap();
        assert_eq!(run_in(&tmp, &[]).unwrap(), 0);
        std::fs::remove_file(Path::new(gitdir.trim()).join("MERGE_HEAD")).unwrap();
        // Staged non-source files only: no source staged, skip.
        std::fs::write(
            tmp.join("Cargo.toml"),
            "[package]\nname = \"t\"\nedition = \"2021\"\n",
        )
        .unwrap();
        assert!(util::git(&tmp, &["add", "Cargo.toml"]).is_ok());
        assert_eq!(run_in(&tmp, &[]).unwrap(), 0);
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn per_file_coverage_reads_each_file_under_the_dir() {
        let report = r#"{"data":[{"files":[
            {"filename":"C:\\r\\xtask\\src\\a.rs","summary":{
                "lines":{"count":100,"covered":85},
                "regions":{"count":90,"covered":70},
                "functions":{"count":5,"covered":4}}},
            {"filename":"C:\\r\\xtask\\src\\empty.rs","summary":{"lines":{"count":0,"covered":0}}}
        ]}]}"#;
        let files = parse_coverage_files(report, Path::new("C:\\r\\xtask\\src")).unwrap();
        assert_eq!(files.len(), 2, "only the package's own files");
        assert_eq!(files[0].name, "C:\\r\\xtask\\src\\a.rs");
        assert_eq!(files[0].lines, (85, 100));
        assert_eq!(files[0].regions, (70, 90));
        assert_eq!(files[0].functions, (4, 5));
        assert_eq!(
            files[1].regions,
            (0, 0),
            "a summary missing a key reads unmeasured"
        );
        assert!(parse_coverage_files("not json", Path::new("C:\\r")).is_err());
        // No file under the dir: fail closed.
        assert!(parse_coverage_files(report, Path::new("C:\\r\\nope")).is_err());
    }

    #[test]
    fn branches_are_not_a_gate_head() {
        // Owner gate A (2026-10-30, PLAN.md step 6): stable cannot measure branches, so a
        // report that carries them (nightly `--branch`) never fails on them.
        let report = r#"{"data":[{"files":[
            {"filename":"C:\\r\\src\\a.rs","summary":{
                "lines":{"count":100,"covered":85},
                "regions":{"count":100,"covered":90},
                "functions":{"count":10,"covered":9},
                "branches":{"count":10,"covered":1}}}
        ]}]}"#;
        let files = parse_coverage_files(report, Path::new("C:\\r\\src")).unwrap();
        let out = gate_lines(
            "t",
            8,
            0,
            &files,
            &["src/a.rs".to_string()],
            Path::new("C:\\r"),
        );
        assert!(out.is_empty(), "{out:?}");
        assert_eq!(
            ok_line("t", 8, 0, 1),
            "check-tests-pass ok: t pass 8/8 (100%), file coverage 1 staged file(s) at the 80% floor or their ratchet baseline (line and region (macro/const misses excluded), functions; branches unmeasured on stable)"
        );
    }

    #[test]
    fn the_report_file_matches_the_staged_relative_path() {
        assert!(report_file_matches(
            "C:\\r\\src\\a.rs",
            Path::new("C:\\r"),
            "src/a.rs"
        ));
        assert!(!report_file_matches(
            "C:\\r\\src\\a.rs",
            Path::new("C:\\r"),
            "src/b.rs"
        ));
        assert!(!report_file_matches(
            "C:\\other\\src\\a.rs",
            Path::new("C:\\r"),
            "src/a.rs"
        ));
    }
    #[test]
    fn gate_requires_100_percent_pass_rate_and_per_file_coverage() {
        let file = |name: &str, lines: (u64, u64), regions: (u64, u64), functions: (u64, u64)| {
            vec![FileCov {
                name: name.to_string(),
                lines,
                regions,
                functions,
                segments: Vec::new(),
            }]
        };
        let cwd = Path::new("C:\\r");
        let ok = file("C:\\r\\src\\a.rs", (85, 100), (90, 100), (9, 10));
        let staged = ["src/a.rs".to_string()];
        // All heads at or above the gate, all tests pass: no failures.
        assert!(gate_lines("t", 8, 0, &ok, &staged, cwd).is_empty());
        // One failed test: the rate line (unchanged rule).
        assert_eq!(
            gate_lines("t", 4, 1, &ok, &staged, cwd),
            vec!["check-tests-pass: t: pass rate 80.0% (4/5) below the 100% gate; add or fix tests (docs/dev-scripts.md#check-tests-pass)".to_string()]
        );
        // Lines below: the line head names the file.
        assert_eq!(
            gate_lines("t", 10, 0, &file("C:\\r\\src\\a.rs", (69, 100), (90, 100), (9, 10)), &staged, cwd),
            vec!["check-tests-pass: t: src/a.rs line coverage 69.0% (69/100) below the 80% gate; add tests (docs/dev-scripts.md#check-tests-pass)".to_string()]
        );
        // Statements (llvm-cov regions) below while lines pass: its own line.
        assert_eq!(
            gate_lines("t", 10, 0, &file("C:\\r\\src\\a.rs", (85, 100), (70, 100), (9, 10)), &staged, cwd),
            vec!["check-tests-pass: t: src/a.rs regions (stmts, macro/const misses excluded) coverage 70.0% (70/100) below the 80% gate; add tests (docs/dev-scripts.md#check-tests-pass)".to_string()]
        );
        // Functions below too: one line per failing head.
        let out = gate_lines(
            "t",
            10,
            0,
            &file("C:\\r\\src\\a.rs", (85, 100), (70, 100), (1, 2)),
            &staged,
            cwd,
        );
        assert_eq!(out.len(), 2, "{out:?}");
        assert!(out[1].contains("functions coverage 50.0%"), "{out:?}");
        // A staged file the report does not name fails closed.
        assert_eq!(
            gate_lines("t", 10, 0, &ok, &["src/gone.rs".to_string()], cwd),
            vec![
                "check-tests-pass: t: src/gone.rs is not in the coverage report; gate fails closed"
                    .to_string()
            ]
        );
        // Rate and three heads below: the rate line first, then one per head.
        let out = gate_lines(
            "t",
            1,
            3,
            &file("C:\\r\\src\\a.rs", (10, 100), (10, 100), (0, 1)),
            &staged,
            cwd,
        );
        assert_eq!(out.len(), 4, "{out:?}");
    }

    #[test]
    fn report_failing_prints_the_first_failures() {
        // The verdict goes to stdout; under the coverage build this is the only way the
        // failing-run reporter executes (the e2e run is cfg(not(coverage))).
        report_failing(
            "t",
            "---- jobs::a stdout ----\nboom\n\nnote: run with `RUST_BACKTRACE=1`\n",
            1,
        );
        // A green run prints nothing.
        report_failing("t", "all ok", 0);
        // Failures without parseable names: no crash, no invented names.
        report_failing("t", "test result: FAILED. 0 passed; 2 failed", 2);
    }

    // A manifest-less dir makes the capped `cargo llvm-cov` fail before it compiles
    // anything (no nested-instrumentation crash): the error is reported as one line.
    #[test]
    fn run_package_reports_a_cargo_failure() {
        let tmp = std::env::temp_dir().join(format!("xtask-ctp-pkg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let err = run_package(&tmp, "xtask", &tmp.join("xtask").join("src")).unwrap_err();
        assert!(err.contains("cargo llvm-cov failed"), "{err}");
        std::fs::remove_dir_all(&tmp).ok();
    }

    // 2026-11-15: `cargo llvm-cov failed: Compiling thiserror v1.0.69` hid the real cause, since
    // a crate name holds "error". The gate quotes the diagnostic and cargo's exit status.
    #[test]
    fn cargo_failure_quotes_the_diagnostic_not_a_crate_name() {
        let build = "info: cargo-llvm-cov currently setting cfg(coverage)\r\n   Compiling thiserror v1.0.69\r\n   Compiling terror v0.1.0 (C:\\t)\r\nerror[E0425]: cannot find value `x` in this scope\r\n --> src\\lib.rs:1:21\r\nerror: could not compile `terror` (lib test) due to 1 previous error\r\n";
        assert_eq!(
            cargo_failure(build, "exit code: 1"),
            "cargo llvm-cov failed (exit code: 1): error[E0425]: cannot find value `x` in this scope"
        );
        // No diagnostic at all (a crash mid-build): the last line, never passed off as the error.
        assert_eq!(
            cargo_failure(
                "   Compiling thiserror v1.0.69\n\n",
                "exit code: 0xc0000409"
            ),
            "cargo llvm-cov failed (exit code: 0xc0000409) with no error line; last output: Compiling thiserror v1.0.69"
        );
    }

    // Owner gate A (2026-11-21): the region head leaves out macro-expansion and `const`/`static`
    // lines. llvm-cov opens a region per expansion and reports it at 0 while the statement ran
    // (`harness_turn.rs`: 77.3% raw regions, 80.9% lines on `main`, 54% of the misses on
    // `tracing::` lines), so the file the commit touches could never clear the head.
    #[test]
    fn macro_and_const_lines_are_exempt_from_the_region_head() {
        let src = "const RULES: &str = \"a\";\n\
                   const JSON: serde_json::Value = serde_json::json!({\n\
                       \"a\": 1,\n\
                       \"b\": 2,\n\
                   });\n\
                   fn f(b: u8) {\n\
                       tracing::warn!(\n\
                           value = b,\n\
                           \"x\"\n\
                       );\n\
                       let _ = b != 0;\n\
                   }\n\
                   const fn g() -> u8 { 1 }\n";
        let exempt = exempt_lines(src);
        let want: std::collections::HashSet<u64> =
            [1, 2, 3, 4, 5, 7, 8, 9, 10].into_iter().collect();
        assert_eq!(exempt, want, "{exempt:?}");
        // `const fn` is a function, not an exempt item; `a != b` is no macro call.
        assert!(!exempt.contains(&12) && !exempt.contains(&13));
    }

    #[test]
    fn the_region_head_counts_only_the_lines_that_stay() {
        let src = "fn f() {\n    tracing::warn!(\"x\");\n    g();\n    h();\n}\n";
        let seg = |line: u64, count: u64, entry: bool| Seg {
            line,
            count,
            has_count: true,
            entry,
            gap: false,
        };
        let cov = FileCov {
            name: "C:\\r\\src\\a.rs".to_string(),
            lines: (3, 4),
            regions: (2, 9),
            functions: (2, 2),
            segments: vec![
                seg(2, 0, true),
                seg(3, 1, true),
                seg(4, 0, true),
                seg(3, 1, false),
            ],
        };
        assert_eq!(region_pair(&cov, Some(src)), (1, 2));
        // An unreadable source exempts nothing: the same segments, every entry counted.
        assert_eq!(region_pair(&cov, None), (1, 3));
        // No segments at all (an older report): the summary stands too.
        let summary_only = FileCov {
            segments: Vec::new(),
            ..cov
        };
        assert_eq!(region_pair(&summary_only, Some(src)), (2, 9));
    }

    #[test]
    fn a_file_whose_only_missed_regions_are_macro_ones_passes_the_gate() {
        let dir = std::env::temp_dir().join(format!("ctp-macro-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/a.rs"),
            "fn f() {\n    tracing::warn!(\"x\");\n    g();\n    h();\n}\n",
        )
        .unwrap();
        let cov = |dead_statement: u64| FileCov {
            name: dir.join("src").join("a.rs").to_string_lossy().into_owned(),
            lines: (4, 5),
            regions: (2, 9),
            functions: (2, 2),
            segments: vec![
                Seg {
                    line: 2,
                    count: 0,
                    has_count: true,
                    entry: true,
                    gap: false,
                },
                Seg {
                    line: 3,
                    count: 1,
                    has_count: true,
                    entry: true,
                    gap: false,
                },
                Seg {
                    line: 4,
                    count: dead_statement,
                    has_count: true,
                    entry: true,
                    gap: false,
                },
            ],
        };
        let staged = ["src/a.rs".to_string()];
        assert!(
            gate_lines("t", 3, 0, &[cov(1)], &staged, &dir).is_empty(),
            "a macro-only miss must not fail the file"
        );
        assert_eq!(
            gate_lines("t", 3, 0, &[cov(0)], &staged, &dir),
            vec![
                // The line head fails too now: line 4 is a genuinely dead statement on a
                // non-macro line, only the macro line is exempt.
                "check-tests-pass: t: src/a.rs line coverage 50.0% (1/2) below the 80% gate; add tests (docs/dev-scripts.md#check-tests-pass)".to_string(),
                "check-tests-pass: t: src/a.rs regions (stmts, macro/const misses excluded) coverage 50.0% (1/2) below the 80% gate; add tests (docs/dev-scripts.md#check-tests-pass)".to_string()
            ]
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    // Owner 2026-11-22: the LINE head leaves out the missed lines of macro invocations and
    // `const`/`static` items, same rule as the region head. llvm-cov reports every invocation
    // line of a multi-line macro call at 0 while the statement ran (evidence:
    // `crates/bot/src/worktree_handoff.rs`, ~85 such lines capping raw line coverage near
    // 71.5%), so a new file could never clear the floor.
    #[test]
    fn multi_line_macro_invocation_lines_do_not_fail_the_line_head() {
        let src = "fn f(b: u8) {\n    tracing::warn!(\n        value = b,\n        \"x\"\n    );\n    g();\n}\n";
        let exempt = exempt_lines(src);
        // The whole invocation span (lines 2-5) is exempt, not just the first line.
        assert_eq!(
            exempt,
            [2, 3, 4, 5]
                .into_iter()
                .collect::<std::collections::HashSet<u64>>()
        );
        let seg = |line: u64, count: u64| Seg {
            line,
            count,
            has_count: true,
            entry: true,
            gap: false,
        };
        let dir = std::env::temp_dir().join(format!("ctp-line-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), src).unwrap();
        let cov = FileCov {
            name: dir.join("src").join("a.rs").to_string_lossy().into_owned(),
            lines: (1, 4),
            regions: (0, 0),
            functions: (1, 1),
            // The invocation lines 2-5 carry missed segments; line 6 ran.
            segments: vec![seg(2, 0), seg(3, 0), seg(4, 0), seg(5, 0), seg(6, 1)],
        };
        assert_eq!(line_pair(&cov, Some(src)), (1, 1));
        let staged = ["src/a.rs".to_string()];
        let dir = std::env::temp_dir().join(format!("ctp-line-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), src).unwrap();
        assert!(
            gate_lines("t", 1, 0, &[cov], &staged, &dir).is_empty(),
            "missed invocation lines must not fail the line head"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_dead_statement_on_a_non_macro_line_still_fails_the_line_head() {
        let src = "fn f() {\n    tracing::warn!(\"x\");\n    g();\n    h();\n}\n";
        let seg = |line: u64, count: u64| Seg {
            line,
            count,
            has_count: true,
            entry: true,
            gap: false,
        };
        let cov = FileCov {
            name: "C:\\r\\src\\a.rs".to_string(),
            lines: (2, 3),
            regions: (0, 0),
            functions: (1, 1),
            segments: vec![seg(2, 0), seg(3, 1), seg(4, 0)],
        };
        // Line 2 is the exempt macro line (dropped); line 4 is a dead statement that stays.
        assert_eq!(line_pair(&cov, Some(src)), (1, 2));
    }

    #[test]
    fn a_covered_macro_line_still_counts_in_the_line_head() {
        let src = "fn f() {\n    tracing::warn!(\"x\");\n    g();\n}\n";
        let seg = |line: u64, count: u64| Seg {
            line,
            count,
            has_count: true,
            entry: true,
            gap: false,
        };
        // Same line, two segments: a missed one and a covered one — the line is covered.
        let cov = FileCov {
            name: "C:\\r\\src\\a.rs".to_string(),
            lines: (2, 2),
            regions: (0, 0),
            functions: (1, 1),
            segments: vec![seg(2, 0), seg(2, 1), seg(3, 1)],
        };
        assert_eq!(line_pair(&cov, Some(src)), (2, 2));
        // And the same segments without an exempt source: line 2 still counts, as a covered
        // line always does (only MISSED exempt lines drop).
        assert_eq!(line_pair(&cov, None), (2, 2));
    }

    #[test]
    fn the_line_head_falls_back_to_the_summary_without_segments() {
        let src = "fn f() {\n    tracing::warn!(\"x\");\n}\n";
        let cov = FileCov {
            name: "C:\\r\\src\\a.rs".to_string(),
            lines: (3, 4),
            regions: (0, 0),
            functions: (1, 1),
            segments: Vec::new(),
        };
        assert_eq!(line_pair(&cov, Some(src)), (3, 4));
        assert_eq!(line_pair(&cov, None), (3, 4));
    }

    // ── the 2026-11-21 ratchet (xtask/coverage-baseline.json) ──

    /// A temp repo dir with `crates/bot/src/jobs.rs` and, when `baseline` is set, that JSON.
    fn repo_dir(name: &str, baseline: Option<&str>) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ctp-{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("crates/bot/src")).unwrap();
        std::fs::create_dir_all(dir.join("xtask")).unwrap();
        std::fs::write(dir.join("crates/bot/src/jobs.rs"), "pub fn f() {}\n").unwrap();
        if let Some(json) = baseline {
            std::fs::write(dir.join(BASELINE), json).unwrap();
        }
        dir
    }

    fn jobs_floor() -> Floor {
        Floor {
            lines: 75.9,
            regions: 74.2,
            functions: 81.0,
        }
    }

    fn jobs_cov(dir: &Path, lines: (u64, u64)) -> Vec<FileCov> {
        vec![FileCov {
            name: dir
                .join("crates/bot/src/jobs.rs")
                .to_string_lossy()
                .into_owned(),
            lines,
            regions: (0, 0),
            functions: (0, 0),
            segments: Vec::new(),
        }]
    }

    #[test]
    fn a_file_at_or_over_the_floor_passes_and_a_new_one_under_it_fails() {
        assert!(clears_floor(80.0, None));
        assert!(clears_floor(96.5, None));
        assert!(!clears_floor(79.9, None));
    }

    #[test]
    fn a_baseline_holds_a_below_floor_file_within_its_slack() {
        assert!(clears_floor(80.0, Some(75.9)));
        assert!(clears_floor(75.9, Some(75.9)));
        assert!(clears_floor(75.8, Some(75.9)), "the 0.1 slack");
        assert!(!clears_floor(75.7, Some(75.9)));
    }

    #[test]
    fn a_baseline_never_demands_more_than_the_floor() {
        // A stale entry above 80 is capped: 79.9 clears its floor (79.9), 79.0 does not.
        assert!(clears_floor(79.9, Some(90.0)));
        assert!(!clears_floor(79.0, Some(90.0)));
    }

    #[test]
    fn the_baseline_json_round_trips() {
        let mut baseline = Baseline::new();
        baseline.insert("crates/bot/src/jobs.rs".to_owned(), jobs_floor());
        let text = baseline_json(&baseline);
        assert_eq!(parse_baseline(&text).unwrap(), baseline);
        assert!(text.contains("\"crates/bot/src/jobs.rs\""), "{text}");
        assert!(text.contains("\"regions\": 74.2"), "{text}");
        assert!(parse_baseline("[]").is_err(), "not an object");
        assert!(
            parse_baseline("{\"a.rs\": {\"lines\": 70.0}}").is_err(),
            "a missing head"
        );
        assert!(parse_baseline("not json").is_err());
        // A missing file is an empty baseline, not an error.
        let empty = repo_dir("no-baseline", None);
        assert!(load_baseline(&empty).unwrap().is_empty());
        std::fs::remove_dir_all(&empty).ok();
    }

    #[test]
    fn a_staged_file_is_judged_against_its_baseline_entry() {
        let dir = repo_dir(
            "ratchet",
            Some(&baseline_json(&{
                let mut b = Baseline::new();
                b.insert("crates/bot/src/jobs.rs".to_owned(), jobs_floor());
                b
            })),
        );
        let staged = ["crates/bot/src/jobs.rs".to_string()];
        // At the entry's floor (the 0.1 slack included): no failure.
        assert!(
            gate_lines("bot", 5, 0, &jobs_cov(&dir, (758, 1000)), &staged, &dir).is_empty(),
            "the baseline keeps the file committable"
        );
        // Past the slack: one line, naming the baseline it must not drop under.
        assert_eq!(
            gate_lines("bot", 5, 0, &jobs_cov(&dir, (700, 1000)), &staged, &dir),
            vec![
                "check-tests-pass: bot: crates/bot/src/jobs.rs line coverage 70.0% (700/1000) below the 80% gate and under its baseline 75.9% (must stay >= 75.8%, never above 80%); add tests (docs/dev-scripts.md#check-tests-pass)".to_string()
            ]
        );
        // A file with no entry keeps the plain floor: a new file must stay >= 80%.
        let plain = dir.join("crates/bot/src/plain.rs");
        std::fs::write(&plain, "pub fn g() {}\n").unwrap();
        let cov = vec![FileCov {
            name: plain.to_string_lossy().into_owned(),
            lines: (799, 1000),
            regions: (0, 0),
            functions: (0, 0),
            segments: Vec::new(),
        }];
        let staged_plain = ["crates/bot/src/plain.rs".to_string()];
        assert_eq!(
            gate_lines("bot", 5, 0, &cov, &staged_plain, &dir),
            vec![
                "check-tests-pass: bot: crates/bot/src/plain.rs line coverage 79.9% (799/1000) below the 80% gate; add tests (docs/dev-scripts.md#check-tests-pass)".to_string()
            ]
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn measured_heads_and_keys_come_from_one_real_report_record() {
        let dir = repo_dir("measured", None);
        let cov = FileCov {
            name: dir
                .join("crates/bot/src/jobs.rs")
                .to_string_lossy()
                .into_owned(),
            lines: (759, 1000),
            regions: (742, 1000),
            functions: (8, 10),
            segments: Vec::new(),
        };
        assert_eq!(
            relative_path(&cov.name, &dir).as_deref(),
            Some("crates/bot/src/jobs.rs")
        );
        assert_eq!(relative_path("C:\\other\\a.rs", &dir), None);
        assert_eq!(package_src_prefix("bot", "saengharness"), "crates/bot/src/");
        assert_eq!(package_src_prefix("saengharness", "saengharness"), "src/");
        assert_eq!(
            measured_floors(&dir, &[cov]),
            vec![(
                "crates/bot/src/jobs.rs".to_owned(),
                Floor {
                    lines: 75.9,
                    regions: 74.2,
                    functions: 80.0
                }
            )]
        );
        assert!(under_floor(&jobs_floor()));
        assert!(!under_floor(&Floor {
            lines: 80.0,
            regions: 80.0,
            functions: 80.0
        }));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn only_a_file_that_existed_at_head_may_keep_a_below_floor_level() {
        let dir = std::env::temp_dir().join(format!("ctp-head-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.rs"), "pub fn f() {}\n").unwrap();
        for args in [
            &["init", "-q"][..],
            &["config", "user.email", "t@t"][..],
            &["config", "user.name", "t"][..],
            &["add", "-A"][..],
            &["commit", "-qm", "init"][..],
        ] {
            util::git(&dir, args).unwrap();
        }
        assert!(exists_at(&dir, "HEAD", "src/a.rs"));
        assert!(!exists_at(&dir, "HEAD", "src/new.rs"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn since_parses_with_or_without_the_baseline_flag_and_needs_a_ref() {
        let s = |a: &[&str]| parse_args(&a.iter().map(|x| x.to_string()).collect::<Vec<_>>());
        assert_eq!(s(&[]), Ok((false, None)));
        assert_eq!(
            s(&["--since", "origin/main"]),
            Ok((false, Some("origin/main".into())))
        );
        assert_eq!(
            s(&["--update-baseline", "--since", "main"]),
            Ok((true, Some("main".into())))
        );
        assert!(s(&["--since"]).is_err());
        assert!(s(&["--since", "--update-baseline"]).is_err());
        assert!(s(&["--bogus"]).is_err());
    }

    /// Feedback theme 10 (#3): a committed branch with a clean index used to print "no source
    /// staged" and test nothing; `--since` judges `merge-base..HEAD`.
    #[test]
    fn since_judges_the_committed_branch_not_the_empty_index() {
        let dir = std::env::temp_dir().join(format!("ctp-since-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let git = |args: &[&str]| util::git(&dir, args).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"t\"\n").unwrap();
        std::fs::write(dir.join("notes.md"), "n\n").unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@t"][..],
            &["config", "user.name", "t"][..],
            &["add", "-A"][..],
            &["commit", "-qm", "init"][..],
            &["checkout", "-q", "-b", "topic"][..],
        ] {
            git(args);
        }
        // Docs only on the branch: nothing to run, said in the --since words.
        std::fs::write(dir.join("notes.md"), "n2\n").unwrap();
        git(&["commit", "-qam", "docs"]);
        let since = ["--since".to_owned(), "main".to_owned()];
        assert_eq!(run_in(&dir, &since), Ok(0));
        // A committed test-only hunk is still skipped (judged on base..HEAD, not the index).
        std::fs::write(
            dir.join("src/lib.rs"),
            "pub fn a() {}\n#[cfg(test)]\nmod tests {}\n",
        )
        .unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-qm", "lib"]);
        let changes = Changes::Since {
            base: git(&["merge-base", "main", "HEAD"]).trim().to_owned(),
        };
        let mut status = changes.diff_args();
        status.extend(["--name-status", "-z", "--no-renames"]);
        let listed = parse_status(&git(&status));
        assert!(
            listed.contains(&('A', "src/lib.rs".to_owned())),
            "{listed:?}"
        );
        assert_eq!(changes.new_spec("src/lib.rs"), "HEAD:src/lib.rs");
        assert!(show(&dir, &changes.new_spec("src/lib.rs")).contains("pub fn a"));
        assert!(
            !exists_at(&dir, changes.old_rev(), "src/lib.rs"),
            "new on the branch"
        );
        // The index is clean: the plain (staged) mode has nothing to judge.
        assert_eq!(Changes::Staged.diff_args(), ["diff", "--cached"]);
        assert!(git(&["diff", "--cached", "--name-only"]).trim().is_empty());
        // No merge base: a usage error, not a silent pass.
        let bad = ["--since".to_owned(), "no-such-ref".to_owned()];
        assert!(run_in(&dir, &bad).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn update_baseline_parses_its_flag_and_an_unknown_option_is_a_usage_error() {
        let dir = repo_dir("flag", None);
        assert!(run_in(&dir, &["--bogus".to_owned()]).is_err());
        // No Cargo.toml: nothing to measure, so the flag runs and stops before any cargo call.
        assert_eq!(run_in(&dir, &["--update-baseline".to_owned()]), Ok(0));
        std::fs::remove_dir_all(&dir).ok();
    }
}
