//! `cargo xtask check-tests`: every integration test file of a bundled package is a module of
//! its `tests/all.rs` (docs/dev-scripts.md#test-layout); with `autotests = false` a file left out
//! never compiles, so its tests silently stop running.
//! Usage: cargo xtask check-tests (run by `.githooks/pre-commit`; docs/dev-scripts.md#check-tests)
//! Checks the working tree of the cwd (like check-smoke, so the hook smoke can run it on a temp
//! repo): `./Cargo.toml`, `./crates/*/Cargo.toml`, `./xtask/Cargo.toml`. Bundled = a `[[test]]`
//! named `all`. Wanted mods: each `tests/<stem>.rs` and `tests/<dir>/mod.rs` that is not another
//! `[[test]]` target. Prints one `<path>: not a mod of <all.rs> …` line per miss, exit 1; else
//! `check-tests ok: <n> packages, <n> modules`, exit 0.

use crate::{checks_doc, util};
use std::collections::BTreeSet;
use std::path::Path;

pub fn run(_root: &Path, args: &[String]) -> Result<i32, String> {
    if let Some(a) = args.first() {
        return Err(format!("unknown option {a:?}"));
    }
    let cwd = Path::new(".");
    let mut dirs = vec![cwd.to_path_buf(), cwd.join("xtask")];
    // silent-ok: no crates/ dir means a single-package repo
    if let Ok(entries) = std::fs::read_dir(cwd.join("crates")) {
        // silent-ok: an unreadable dir entry is skipped; the hook only counts test files
        let mut crates: Vec<_> = entries.filter_map(|e| Some(e.ok()?.path())).collect();
        crates.sort();
        dirs.extend(crates);
    }
    let (mut packages, mut modules, mut fails) = (0, 0, Vec::new());
    for dir in dirs {
        let manifest = dir.join("Cargo.toml");
        if !manifest.is_file() {
            continue;
        }
        let targets = checks_doc::test_targets_in(&util::read(&manifest)?)
            .map_err(|e| format!("{}: {e}", util::rel(cwd, &manifest)))?;
        if !targets.contains("all") {
            continue;
        }
        let tests = dir.join("tests");
        let all = util::read(&tests.join("all.rs"))?;
        let found = test_modules(&tests)?;
        packages += 1;
        modules += found.iter().filter(|m| !targets.contains(*m)).count();
        let all_label = util::rel(cwd, &tests.join("all.rs"));
        for stem in missing(&found, &all, &targets) {
            let file = match tests.join(format!("{stem}.rs")).is_file() {
                true => tests.join(format!("{stem}.rs")),
                false => tests.join(&stem).join("mod.rs"),
            };
            fails.push(format!(
                "{}: not a mod of {all_label}, so it never compiles; add `mod {stem};` (docs/dev-scripts.md#check-tests)",
                util::rel(cwd, &file)
            ));
        }
    }
    if fails.is_empty() {
        println!("check-tests ok: {packages} packages, {modules} modules");
        return Ok(0);
    }
    fails.iter().for_each(|f| println!("{f}"));
    Ok(1)
}

/// Module names under `tests`: `<stem>.rs` files and `<dir>/mod.rs` dirs.
fn test_modules(tests: &Path) -> Result<BTreeSet<String>, String> {
    let entries =
        std::fs::read_dir(tests).map_err(|e| format!("cannot read {}: {e}", tests.display()))?;
    let mut names = BTreeSet::new();
    // silent-ok: an unreadable dir entry is skipped; the hook only counts test files
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(stem) = name.strip_suffix(".rs").filter(|_| path.is_file()) {
            names.insert(stem.to_string());
        } else if path.join("mod.rs").is_file() {
            names.insert(name);
        }
    }
    Ok(names)
}

/// Modules of `found` that `all_rs` does not declare (`mod <name>;`), skipping `all` itself and
/// the package's other `[[test]]` targets.
pub fn missing(found: &BTreeSet<String>, all_rs: &str, targets: &BTreeSet<String>) -> Vec<String> {
    let declared: BTreeSet<&str> = all_rs
        .lines()
        .filter_map(|l| l.trim().strip_prefix("mod ")?.strip_suffix(';'))
        .map(str::trim)
        .collect();
    found
        .iter()
        .filter(|m| *m != "all" && !targets.contains(*m) && !declared.contains(m.as_str()))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    #[test]
    fn a_test_file_left_out_of_all_rs_is_reported() {
        let found = set(&["all", "a", "b", "fake", "rule_hook"]);
        let all_rs = "//! doc\n#[path = \"x/mod.rs\"]\nmod fake;\n\nmod a;\r\n";
        let targets = set(&["all", "rule_hook"]);
        assert_eq!(missing(&found, all_rs, &targets), ["b"]);
        assert!(missing(&found, &format!("{all_rs}mod b;\n"), &targets).is_empty());
    }
}
