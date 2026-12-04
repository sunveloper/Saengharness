//! `cargo xtask clippy-new <pkg> [--base <ref>]`: clippy diagnostics on lines the diff adds.
//! Runs `cargo clippy -p <pkg> --all-targets --keep-going --message-format=short`, keeps only the
//! `path:line:col: warning|error: msg` lines that sit on a line added since the base (committed,
//! staged, unstaged or untracked). Exit 0 none new, 1 some new, 2 git/cargo failure.

use crate::util;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Inclusive added line ranges per repo-relative `/` path.
pub type Added = BTreeMap<String, Vec<(u32, u32)>>;

/// One clippy line: normalized path, line, and the whole line for printing.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct Diagnostic {
    pub path: String,
    pub line: u32,
    pub text: String,
}

pub fn run(root: &Path, args: &[String]) -> Result<i32, String> {
    let (pkg, base) = parse_args(args)?;
    let base = match base {
        Some(b) => b,
        None => default_base(root)?,
    };
    let sha = util::git(root, &["rev-parse", "--short", &base])?;
    let sha = sha.trim();
    let diff = util::git(root, &["diff", "-U0", "--no-color", "--no-ext-diff", &base])?;
    let mut added = parse_added_lines(&diff);
    let untracked = util::git(root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    for path in untracked.split('\0').filter(|p| !p.is_empty()) {
        added.insert(path.replace('\\', "/"), vec![(1, u32::MAX)]);
    }
    let cargo_args: Vec<String> = [
        "clippy",
        "-p",
        pkg.as_str(),
        "--all-targets",
        "--keep-going",
        "--message-format=short",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let (ok, out) = util::cargo_merged(&cargo_args, root)?;
    let mut seen = BTreeSet::new();
    let all: Vec<Diagnostic> = out
        .lines()
        .filter_map(|l| parse_diagnostic(root, l))
        .filter(|d| seen.insert(d.text.clone()))
        .collect();
    if all.is_empty() && !ok {
        let tail: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
        for l in &tail[tail.len().saturating_sub(5)..] {
            eprintln!("{l}");
        }
        return Err("cargo clippy failed with no diagnostics parsed".to_string());
    }
    let new = filter(&all, &added);
    for d in &new {
        println!("{}", d.text);
    }
    println!(
        "clippy-new: {} new of {} diagnostics (base {sha})",
        new.len(),
        all.len()
    );
    Ok(i32::from(!new.is_empty()))
}

fn parse_args(args: &[String]) -> Result<(String, Option<String>), String> {
    let (mut pkg, mut base) = (None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--base" => base = Some(util::value(&mut it, "--base")?.to_string()),
            f if f.starts_with('-') => return Err(format!("unknown option {f:?}")),
            p if pkg.is_none() => pkg = Some(p.to_string()),
            p => return Err(format!("unexpected argument {p:?}")),
        }
    }
    let pkg = pkg.ok_or("usage: cargo xtask clippy-new <pkg> [--base <ref>]")?;
    Ok((pkg, base))
}

/// `git merge-base HEAD origin/main`, else `main`.
fn default_base(root: &Path) -> Result<String, String> {
    for upstream in ["origin/main", "main"] {
        // silent-ok: next upstream candidate is tried
        if let Ok(sha) = util::git(root, &["merge-base", "HEAD", upstream]) {
            return Ok(sha.trim().to_string());
        }
    }
    Err("no merge-base of HEAD with origin/main or main; pass --base <ref>".to_string())
}

/// Added line ranges from `git diff -U0` text: `+++ b/<path>` then `@@ -a,b +c,d @@` hunks.
pub fn parse_added_lines(diff: &str) -> Added {
    let mut added = Added::new();
    let mut current: Option<String> = None;
    for line in diff.lines() {
        if let Some(path) = line.strip_prefix("+++ ") {
            current = path
                .strip_prefix("b/")
                .map(|p| p.trim_matches('"').replace('\\', "/"));
        } else if let (Some(path), Some(rest)) = (&current, line.strip_prefix("@@ ")) {
            let new = rest.split(' ').find_map(|f| f.strip_prefix('+'));
            let Some((start, count)) = new.and_then(|n| match n.split_once(',') {
                // silent-ok: unparsable hunk header is skipped
                Some((s, c)) => Some((s.parse::<u32>().ok()?, c.parse::<u32>().ok()?)),
                // silent-ok: unparsable hunk header is skipped
                None => Some((n.parse::<u32>().ok()?, 1)),
            }) else {
                continue;
            };
            if count > 0 {
                added
                    .entry(path.clone())
                    .or_default()
                    .push((start, start + count - 1));
            }
        }
    }
    added
}

/// `path:line:col: warning|error: msg` (short format); None for any other line. The path is
/// made repo-relative with `/` separators (a Windows drive colon is fine: fields split from the
/// right of the text before the severity).
pub fn parse_diagnostic(root: &Path, line: &str) -> Option<Diagnostic> {
    let line = line.trim_end();
    let at = [": warning", ": error"]
        .iter()
        .filter_map(|m| line.find(m))
        .min()?;
    let mut head = line[..at].rsplitn(3, ':');
    // silent-ok: non-diagnostic line, not an error
    let _col: u32 = head.next()?.parse().ok()?;
    // silent-ok: non-diagnostic line, not an error
    let n: u32 = head.next()?.parse().ok()?;
    let path = head.next()?.replace('\\', "/");
    let root = root.to_string_lossy().replace('\\', "/");
    let path = path
        .strip_prefix(&format!("{}/", root.trim_end_matches('/')))
        .unwrap_or(&path)
        .trim_start_matches("./")
        .to_string();
    Some(Diagnostic {
        path,
        line: n,
        text: line.to_string(),
    })
}

/// Diagnostics whose line lies in an added range of their file.
pub fn filter(all: &[Diagnostic], added: &Added) -> Vec<Diagnostic> {
    all.iter()
        .filter(|d| {
            added
                .get(&d.path)
                .is_some_and(|r| r.iter().any(|&(s, e)| (s..=e).contains(&d.line)))
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "diff --git a/xtask/src/a.rs b/xtask/src/a.rs\n--- a/xtask/src/a.rs\n+++ b/xtask/src/a.rs\n@@ -1,0 +2,3 @@ fn x\n+a\n+b\n+c\n@@ -10 +20 @@\n+z\n@@ -30,2 +40,0 @@\n-gone\n-gone\ndiff --git a/old.rs b/old.rs\n--- a/old.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n";

    #[test]
    fn added_lines_come_from_hunk_headers() {
        let added = parse_added_lines(DIFF);
        assert_eq!(added.len(), 1);
        assert_eq!(added["xtask/src/a.rs"], [(2, 4), (20, 20)]);
    }

    #[test]
    fn diagnostics_parse_unix_windows_and_skip_noise() {
        let root = Path::new("C:\\repo");
        let d =
            parse_diagnostic(root, "xtask\\src\\a.rs:3:5: warning: unused [clippy::x]").unwrap();
        assert_eq!((d.path.as_str(), d.line), ("xtask/src/a.rs", 3));
        let d = parse_diagnostic(root, "C:\\repo\\xtask\\src\\a.rs:7:1: error: bad").unwrap();
        assert_eq!((d.path.as_str(), d.line), ("xtask/src/a.rs", 7));
        assert!(parse_diagnostic(root, "warning: `xtask` generated 2 warnings").is_none());
        assert!(parse_diagnostic(root, "error: could not compile `xtask`").is_none());
        assert!(parse_diagnostic(root, "    Checking xtask v0.1.0").is_none());
    }

    #[test]
    fn filter_keeps_only_added_lines() {
        let root = Path::new("/repo");
        let added = parse_added_lines(DIFF);
        let mk =
            |p: &str, l: u32| parse_diagnostic(root, &format!("{p}:{l}:1: warning: w")).unwrap();
        let all = [
            mk("xtask/src/a.rs", 1),
            mk("xtask/src/a.rs", 4),
            mk("xtask/src/a.rs", 20),
            mk("xtask/src/a.rs", 21),
            mk("xtask/src/b.rs", 4),
        ];
        let kept: Vec<u32> = filter(&all, &added).iter().map(|d| d.line).collect();
        assert_eq!(kept, [4, 20]);
    }

    #[test]
    fn args_need_a_package_and_reject_unknowns() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            parse_args(&a(&["xtask", "--base", "main"])).unwrap(),
            ("xtask".to_string(), Some("main".to_string()))
        );
        assert!(parse_args(&a(&[])).is_err());
        assert!(parse_args(&a(&["x", "--bogus"])).is_err());
        assert!(parse_args(&a(&["x", "--base"])).is_err());
        assert!(parse_args(&a(&["x", "y"])).is_err());
    }
}
