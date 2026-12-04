//! `cargo xtask check-fmt`: every staged `.rs` file is rustfmt-clean (owner 2026-11-02: unformatted
//! test files reached main through four merges). Checks the staged blob (`git show :<path>`) piped
//! into `rustfmt --edition 2024` and compared with its output, so it judges exactly what the commit records and never
//! follows `mod` into unstaged files. Runs in the cwd (the committing repo), so the hook smoke can
//! run it on a temp repo.
//! Usage: cargo xtask check-fmt (run by `.githooks/pre-commit`; docs/dev-scripts.md#check-fmt)
//! Output: `check-fmt ok: <n> staged .rs file(s)` exit 0; one `<path>: not rustfmt-clean ...` line
//! per file, exit 1; git or rustfmt missing: exit 2.

use crate::util;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// The workspace edition (`Cargo.toml` `[workspace.package] edition`); rustfmt's default is 2015.
const EDITION: &str = "2024";

pub fn run(_root: &Path, args: &[String]) -> Result<i32, String> {
    run_in(Path::new("."), args)
}

fn run_in(cwd: &Path, args: &[String]) -> Result<i32, String> {
    if let Some(a) = args.first() {
        return Err(format!("unknown option {a:?}"));
    }
    let out = util::git(
        cwd,
        &[
            "diff",
            "--cached",
            "--name-only",
            "-z",
            "--diff-filter=ACMR",
        ],
    )?;
    let staged: Vec<&str> = out
        .split('\0')
        .filter(|p| p.ends_with(".rs") && !util::is_vendored(p))
        .collect();
    let mut fails = Vec::new();
    for path in &staged {
        let blob = util::git(cwd, &["show", &format!(":{path}")])?;
        if !formatted(cwd, &blob)? {
            fails.push(format!(
                "{path}: not rustfmt-clean; run `cargo fmt` and re-stage (docs/dev-scripts.md#check-fmt)"
            ));
        }
    }
    if fails.is_empty() {
        println!("check-fmt ok: {} staged .rs file(s)", staged.len());
        return Ok(0);
    }
    fails.iter().for_each(|f| println!("{f}"));
    Ok(1)
}

/// `rustfmt` on `source` from stdin: true when its output equals the input (line endings
/// ignored). Not `--check`: on stdin rustfmt 1.10 prints the diff but exits 0. A parse error
/// (non-zero exit) counts as not clean; the compiler names the real error.
fn formatted(cwd: &Path, source: &str) -> Result<bool, String> {
    let out = rustfmt(cwd, source).map_err(|e| format!("cannot run rustfmt: {e}"))?;
    Ok(out.is_some_and(|out| lf(&out) == lf(source)))
}

/// rustfmt's stdout for `source`, `None` = non-zero exit. rustfmt reads all of stdin before it
/// writes, so writing first and then waiting cannot deadlock on a full pipe.
fn rustfmt(cwd: &Path, source: &str) -> std::io::Result<Option<String>> {
    let mut child = Command::new("rustfmt")
        .args(["--edition", EDITION])
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(source.as_bytes())?;
    }
    let out = child.wait_with_output()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    Ok(out.status.success().then_some(text))
}

fn lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLEAN: &str = "pub fn a() {}\n";
    const MESSY: &str = "pub fn a(){ }\n";

    fn repo() -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("xtask-fmt-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        assert!(util::git(&root, &["init", "-q"]).is_ok());
        root
    }

    #[test]
    fn run_in_judges_the_staged_rs_blobs_only() {
        let root = repo();
        assert!(run(&root, &["--bogus".to_string()]).is_err());
        assert!(run_in(&root, &["--bogus".to_string()]).is_err());
        assert_eq!(run_in(&root, &[]).unwrap(), 0, "nothing staged");
        let lib = root.join("src").join("lib.rs");
        std::fs::write(&lib, MESSY).unwrap();
        std::fs::write(root.join("notes.md"), MESSY).unwrap();
        assert!(util::git(&root, &["add", "src/lib.rs", "notes.md"]).is_ok());
        assert_eq!(run_in(&root, &[]).unwrap(), 1, "a messy staged .rs fails");
        // Fixed in the tree but not re-staged: still the messy blob.
        std::fs::write(&lib, CLEAN).unwrap();
        assert_eq!(run_in(&root, &[]).unwrap(), 1, "the staged blob decides");
        assert!(util::git(&root, &["add", "src/lib.rs"]).is_ok());
        assert_eq!(run_in(&root, &[]).unwrap(), 0, "re-staged clean passes");
        // Messy in the tree only: the staged blob is clean, pass.
        std::fs::write(&lib, MESSY).unwrap();
        assert_eq!(run_in(&root, &[]).unwrap(), 0);
        // Vendored third-party source (owner 2026-11-17) is never judged: upstream's rustfmt.toml.
        let vendored = root.join("vendors").join("x").join("src");
        std::fs::create_dir_all(&vendored).unwrap();
        std::fs::write(vendored.join("lib.rs"), MESSY).unwrap();
        assert!(util::git(&root, &["add", "vendors/x/src/lib.rs"]).is_ok());
        assert_eq!(
            run_in(&root, &[]).unwrap(),
            0,
            "a messy vendored file passes"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn formatted_uses_the_2024_edition() {
        let cwd = std::env::temp_dir();
        assert!(formatted(&cwd, CLEAN).unwrap());
        assert!(!formatted(&cwd, MESSY).unwrap());
        assert!(
            formatted(&cwd, "pub fn a() {}\r\n").unwrap(),
            "CRLF is not a diff"
        );
        assert!(
            !formatted(&cwd, "pub fn a( {\n").unwrap(),
            "a parse error is not clean"
        );
        // 2024 style sorts `use` items version-aware (u8 before u16); 2015 sorts as text.
        assert!(formatted(&cwd, "use std::{u8, u16};\n").unwrap());
        let gone = cwd.join(format!("xtask-fmt-gone-{}", std::process::id()));
        let err = formatted(&gone, CLEAN).unwrap_err();
        assert!(err.starts_with("cannot run rustfmt:"), "{err}");
    }
}
