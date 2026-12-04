//! `cargo xtask check-silent`: no new error dropped without a log line.
//! Usage: cargo xtask check-silent [--write-baseline | --list <path-prefix>] (run by `.githooks/pre-commit`;
//! docs/dev-scripts.md#check-silent)
//! Scans the cwd's `src/`, `crates/*/src/`, `xtask/src/` `.rs` files (text before the first
//! test-module cfg attribute; `tests` dirs and `tests.rs` skipped) for error drops (`let _ =`, `.ok();`,
//! `.ok()?`, `Err(_)`, `unwrap_or_default()`, `if let Ok(`, `filter_map` + `.ok()`). A drop is
//! fine when a log macro sits within 2 lines above / 4 below, or `// silent-ok: <reason>` is on
//! its line or the line above. Per (path, kind) counts above `xtask/silent-baseline.txt` fail.

use std::collections::BTreeMap;
use std::path::Path;

const BASELINE: &str = "xtask/silent-baseline.txt";
const ALLOW: &str = "silent-ok:";
/// Split so check-smoke does not take this line for the start of the test module.
const TEST_CFG: &str = concat!("#[cfg", "(test)]");
const LOGS: [&str; 5] = ["warn!(", "error!(", "info!(", "debug!(", "trace!("];

/// (path, kind) -> line numbers (1-based) of unlogged drops.
type Found = BTreeMap<(String, String), Vec<usize>>;
/// (path, kind) -> allowed count.
type Baseline = BTreeMap<(String, String), usize>;

pub fn run(_root: &Path, args: &[String]) -> Result<i32, String> {
    run_in(Path::new("."), args)
}

fn run_in(cwd: &Path, args: &[String]) -> Result<i32, String> {
    let (write, list) = match args {
        [] => (false, None),
        [a] if a == "--write-baseline" => (true, None),
        [a, prefix] if a == "--list" => (false, Some(prefix.as_str())),
        [a, ..] => return Err(format!("unknown option {a:?}")),
    };
    let found = collect(cwd)?;
    if let Some(prefix) = list {
        let mine: Found = found
            .into_iter()
            .filter(|((path, _), _)| path.starts_with(prefix))
            .collect();
        let mut sites: Vec<(&str, usize, &str)> = mine
            .iter()
            .flat_map(|((p, k), lines)| lines.iter().map(move |l| (p.as_str(), *l, k.as_str())))
            .collect();
        sites.sort();
        for (path, line, kind) in &sites {
            println!("{path}:{line}: {kind}");
        }
        println!("check-silent: {} site(s) under {prefix}", sites.len());
        return Ok(0);
    }
    let base_path = cwd.join(BASELINE);
    if write {
        std::fs::write(&base_path, render_baseline(&found))
            .map_err(|e| format!("cannot write {BASELINE}: {e}"))?;
        let total: usize = found.values().map(Vec::len).sum();
        println!("check-silent: baseline written, {total} site(s)");
        return Ok(0);
    }
    let baseline = match std::fs::read_to_string(&base_path) {
        Ok(text) => parse_baseline(&text)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Baseline::new(),
        Err(e) => return Err(format!("cannot read {BASELINE}: {e}")),
    };
    let lines = verdict(&found, &baseline);
    for line in &lines {
        println!("{line}");
    }
    if !lines.is_empty() {
        return Ok(1);
    }
    let total: usize = found.values().map(Vec::len).sum();
    let allowed: usize = baseline.values().sum();
    println!("check-silent ok: {total} baselined site(s) of {allowed} allowed");
    Ok(0)
}

/// Every scanned file under `root`, keyed by `/`-separated relative path.
fn collect(root: &Path) -> Result<Found, String> {
    let mut found = Found::new();
    for (rel, text) in source_files(root)? {
        for (line, kind) in scan_text(&text) {
            found
                .entry((rel.clone(), kind.to_owned()))
                .or_default()
                .push(line);
        }
    }
    Ok(found)
}

/// (`/`-separated relative path, text) of every shipped `.rs` file under `root`: `src/`,
/// `xtask/src/`, `crates/*/src/`, minus `tests` dirs and `tests.rs`. Also used by check-config.
pub(crate) fn source_files(root: &Path) -> Result<Vec<(String, String)>, String> {
    let mut dirs = vec![root.join("src"), root.join("xtask").join("src")];
    // silent-ok: no crates dir = nothing to scan there
    if let Ok(entries) = std::fs::read_dir(root.join("crates")) {
        for entry in entries.flatten() {
            dirs.push(entry.path().join("src"));
        }
    }
    let mut out = Vec::new();
    for dir in dirs.iter().filter(|d| d.is_dir()) {
        let mut files = Vec::new();
        walk(dir, &mut files)?;
        for file in files {
            let rel = file
                .strip_prefix(root)
                .unwrap_or(&file)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            let rel = rel.strip_prefix("./").unwrap_or(&rel).to_owned();
            let text =
                std::fs::read_to_string(&file).map_err(|e| format!("cannot read {rel}: {e}"))?;
            out.push((rel, text));
        }
    }
    Ok(out)
}

fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> Result<(), String> {
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("cannot list {}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry
            .map_err(|e| format!("cannot list {}: {e}", dir.display()))?
            .path();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        if path.is_dir() {
            if name.as_deref() != Some("tests") {
                walk(&path, out)?;
            }
        } else if path.extension().is_some_and(|e| e == "rs") && name.as_deref() != Some("tests.rs")
        {
            out.push(path);
        }
    }
    Ok(())
}

/// Drop kind of one code line, first match wins.
fn kind_of(line: &str) -> Option<&'static str> {
    // silent-ok: the pattern literals below are what this scanner looks for
    let kinds: [(&str, bool); 7] = [
        ("let-underscore", line.contains("let _ = ")), // silent-ok: pattern
        (
            "filter-ok",
            // silent-ok: pattern
            line.contains("Result::ok") || line.contains("filter_map(") && line.contains(".ok()"),
        ), // silent-ok: pattern
        ("ok-question", line.contains(".ok()?")),      // silent-ok: pattern
        ("ok-semicolon", line.contains(".ok();")),     // silent-ok: pattern
        ("err-wildcard", line.contains("Err(_)")),     // silent-ok: pattern
        ("unwrap-or-default", line.contains("unwrap_or_default()")), // silent-ok: pattern
        ("if-let-ok", line.contains("if let Ok(")),    // silent-ok: pattern
    ];
    kinds.iter().find(|(_, hit)| *hit).map(|(k, _)| *k)
}

/// Unlogged, unannotated drops in one file's non-test text: (1-based line, kind).
fn scan_text(text: &str) -> Vec<(usize, &'static str)> {
    let lines: Vec<&str> = text
        .lines()
        .take_while(|l| !l.trim_start().starts_with(TEST_CFG))
        .collect();
    let mut hits = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let code = line.trim_start();
        if code.starts_with("//") {
            continue;
        }
        let Some(kind) = kind_of(code) else { continue };
        let allowed = line.contains(ALLOW) || (i > 0 && lines[i - 1].contains(ALLOW));
        let window = &lines[i.saturating_sub(2)..(i + 5).min(lines.len())];
        let logged = window.iter().any(|l| LOGS.iter().any(|m| l.contains(m)));
        if !allowed && !logged {
            hits.push((i + 1, kind));
        }
    }
    hits
}

/// `kind<TAB>count<TAB>path` lines; blank and `#` lines skipped.
fn parse_baseline(text: &str) -> Result<Baseline, String> {
    let mut base = Baseline::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = || format!("{BASELINE}:{}: expected kind<TAB>count<TAB>path", n + 1);
        let mut parts = line.splitn(3, '\t');
        let (Some(kind), Some(count), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(bad());
        };
        let count = count.parse::<usize>().map_err(|_| bad())?;
        base.insert((path.to_owned(), kind.to_owned()), count);
    }
    Ok(base)
}

fn render_baseline(found: &Found) -> String {
    let mut out = String::from(
        "# cargo xtask check-silent baseline: kind<TAB>count<TAB>path. Shrink only; regenerate with\n# cargo xtask check-silent --write-baseline (docs/dev-scripts.md#check-silent).\n",
    );
    for ((path, kind), lines) in found {
        out.push_str(&format!("{kind}\t{}\t{path}\n", lines.len()));
    }
    out
}

/// One failure line per site of a (path, kind) whose count exceeds its baseline.
fn verdict(found: &Found, baseline: &Baseline) -> Vec<String> {
    let mut out = Vec::new();
    for (key, lines) in found {
        let allowed = baseline.get(key).copied().unwrap_or(0);
        if lines.len() > allowed {
            let (path, kind) = key;
            for line in lines {
                out.push(format!(
                    "{path}:{line}: {kind} drops an error without a log line ({} found, {allowed} baselined); add warn!(\"<feature>: <event>\", error = %e) or `// silent-ok: <reason>` (docs/dev-scripts.md#check-silent)",
                    lines.len()
                ));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_scan_baseline_and_verdict_roundtrip() {
        let root = std::env::temp_dir().join(format!("xtask-silent-test-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("src/a.rs"),
            "fn f() {\n    let _ = g();\n    let _r = h().ok();\n    let _q = i().ok()?;\n    match e() { Err(_) => {}, _ => {} }\n    let _d = j().unwrap_or_default();\n    if let Ok(_k) = l() {}\n    let _m: Vec<_> = v.iter().filter_map(|x| x.ok()).collect();\n}\n",
        )
        .unwrap();
        let found = collect(&root).unwrap();
        let kinds: Vec<&str> = found
            .keys()
            .filter(|(p, _)| p == "src/a.rs")
            .map(|(_, k)| k.as_str())
            .collect();
        assert_eq!(
            kinds,
            vec![
                "err-wildcard",
                "filter-ok",
                "if-let-ok",
                "let-underscore",
                "ok-question",
                "ok-semicolon",
                "unwrap-or-default"
            ]
        );
        let text = render_baseline(&found);
        let parsed = parse_baseline(&text).unwrap();
        assert!(verdict(&found, &parsed).is_empty());
        // A baseline row set to 0 fails exactly that (path, kind); rows missing from the
        // baseline allow nothing at all.
        let mut over = parsed;
        over.insert(("src/a.rs".to_string(), "let-underscore".to_string()), 0);
        let lines = verdict(&found, &over);
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].contains("let-underscore drops an error"),
            "{}",
            lines[0]
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn flags_unlogged_drops_by_kind() {
        let text = "fn a() {\n    let _ = std::fs::remove_file(p);\n    let x = s.parse::<u8>().ok()?;\n    match r { Ok(v) => v, Err(_) => 0 };\n    let y = f().unwrap_or_default();\n    if let Ok(t) = read() { t }\n    v.iter().filter_map(|x| x.ok());\n    fs::remove_dir_all(&d).ok();\n}\n";
        let kinds: Vec<_> = scan_text(text).into_iter().map(|(_, k)| k).collect();
        assert_eq!(
            kinds,
            [
                "let-underscore",
                "ok-question",
                "err-wildcard",
                "unwrap-or-default",
                "if-let-ok",
                "filter-ok",
                "ok-semicolon"
            ]
        );
    }

    #[test]
    fn logged_annotated_comment_and_test_code_pass() {
        let text = "fn a() {\n    if let Err(e) = w() {\n        tracing::warn!(\"x: y\", error = %e);\n    }\n    let _ = g(); // silent-ok: best-effort cleanup\n    // silent-ok: tmp file\n    let _ = h();\n    // let _ = commented();\n}\n\n\n\n\nfn b() {\n    let n = q().ok()?;\n    warn!(\"x: z\");\n}\n#[cfg(test)]\nmod tests {\n    fn t() { let _ = z(); }\n}\n";
        assert_eq!(scan_text(text), []);
    }

    #[test]
    fn baseline_round_trip_and_verdict_counts() {
        let mut found = Found::new();
        found.insert(
            ("crates/a/src/x.rs".into(), "let-underscore".into()),
            vec![3, 9],
        );
        let base = parse_baseline(&render_baseline(&found)).unwrap();
        assert_eq!(
            base.get(&("crates/a/src/x.rs".into(), "let-underscore".into())),
            Some(&2)
        );
        assert!(verdict(&found, &base).is_empty());
        found
            .get_mut(&("crates/a/src/x.rs".into(), "let-underscore".into()))
            .unwrap()
            .push(12);
        let lines = verdict(&found, &base);
        assert_eq!(lines.len(), 3);
        assert!(lines[2].starts_with("crates/a/src/x.rs:12: let-underscore drops an error"));
        assert!(
            parse_baseline("bad line\n")
                .unwrap_err()
                .contains("expected kind")
        );
        assert!(verdict(&found, &Baseline::new()).len() == 3);
    }

    #[test]
    fn run_in_fails_unbaselined_drops_and_passes_after_the_baseline() {
        let tmp = std::env::temp_dir().join(format!("xtask-silent-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::write(tmp.join("src/a.rs"), "fn f() {\n    let _ = g();\n}\n").unwrap();
        // The baseline lives under <cwd>/xtask; create the dir for --write-baseline.
        std::fs::create_dir_all(tmp.join("xtask")).unwrap();
        // Unknown option errors before anything else.
        assert!(run_in(&tmp, &["--bogus".to_string()]).is_err());
        // No baseline yet: the drop fails with one line.
        assert_eq!(run_in(&tmp, &[]).unwrap(), 1);
        // --list prints the sites under the prefix and stays green.
        assert_eq!(
            run_in(&tmp, &["--list".to_string(), "src".to_string()]).unwrap(),
            0
        );
        // Writing the baseline under <cwd>/xtask turns the verdict green.
        assert_eq!(run_in(&tmp, &["--write-baseline".to_string()]).unwrap(), 0);
        assert!(tmp.join("xtask").join("silent-baseline.txt").is_file());
        assert_eq!(run_in(&tmp, &[]).unwrap(), 0);
        // A broken baseline row is a setup error; a zero count rejects the site again.
        let base = tmp.join("xtask").join("silent-baseline.txt");
        std::fs::write(&base, "bad row\n").unwrap();
        assert!(run_in(&tmp, &[]).is_err());
        std::fs::write(&base, "let-underscore\t0\tsrc/a.rs\n").unwrap();
        assert_eq!(run_in(&tmp, &[]).unwrap(), 1);
        std::fs::remove_dir_all(&tmp).ok();
    }
}
