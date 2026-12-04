//! Shared helpers: repo root, git and cargo spawning, file walking, markdown row parsing.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Repo root: the parent of xtask's manifest dir (embedded at build time, so any cwd works).
pub fn repo_root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest.parent().unwrap_or(manifest).to_path_buf()
}

/// cargo as `cargo run` exported it in `CARGO`, else `cargo` from PATH.
pub fn cargo() -> OsString {
    std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

/// `git -C <dir> <args>`: stdout on success, else the first stderr line.
pub fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    git_env(dir, args, &[])
}

/// Repo-locating `GIT_*` vars: `git -C <dir>` must mean `<dir>`'s repo and index, never the
/// caller's. Git exports them to hooks (pre-commit runs with the committing repo's env), and
/// the checks and temp-repo tests target their own dir and re-discover from the cwd.
const GIT_LOCATOR_VARS: [&str; 8] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
];

/// [`git`] with extra environment variables for git and the hooks it runs.
pub fn git_env(dir: &Path, args: &[&str], env: &[(&str, &Path)]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args).envs(env.iter().copied());
    for var in GIT_LOCATOR_VARS {
        cmd.env_remove(var);
    }
    let out = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    Err(format!(
        "git {} failed: {}",
        args.join(" "),
        first_line(&err)
    ))
}

/// Uncommitted paths in `root` per `git status --porcelain=v1 -z --untracked-files=all`.
pub fn changed_paths(root: &Path) -> Result<Vec<String>, String> {
    let out = git(
        root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    Ok(porcelain_paths(&out))
}

/// Paths of `git status --porcelain=v1 -z` output: entries are `XY PATH\0`, renames and copies
/// `XY TO\0FROM\0` (both sides returned). Deleted paths are kept.
pub fn porcelain_paths(out: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut fields = out.split('\0');
    while let Some(entry) = fields.next() {
        let (Some(xy), Some(path)) = (entry.get(..2), entry.get(3..).filter(|p| !p.is_empty()))
        else {
            continue;
        };
        paths.push(path.to_string());
        if xy.contains(['R', 'C'])
            && let Some(from) = fields.next()
        {
            paths.push(from.to_string());
        }
    }
    paths
}

/// Runs cargo in `dir` with stdout and stderr merged in order; returns (success, output).
pub fn cargo_merged(args: &[String], dir: &Path) -> Result<(bool, String), String> {
    cargo_merged_env(args, dir, &[])
}

/// [`cargo_merged`] with extra env vars set on the cargo process.
pub fn cargo_merged_env(
    args: &[String],
    dir: &Path,
    envs: &[(&str, &str)],
) -> Result<(bool, String), String> {
    let (mut reader, writer) = std::io::pipe().map_err(|e| format!("cannot create pipe: {e}"))?;
    let writer_err = writer
        .try_clone()
        .map_err(|e| format!("cannot create pipe: {e}"))?;
    // The Command is a temporary: it drops at the `;`, closing our write ends, so the read ends.
    let mut child = Command::new(cargo())
        .args(args)
        .current_dir(dir)
        .env("CARGO_TERM_COLOR", "never")
        .envs(envs.iter().copied())
        .stdin(Stdio::null())
        .stdout(writer)
        .stderr(writer_err)
        .spawn()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|e| format!("cannot read cargo output: {e}"))?;
    let status = child
        .wait()
        .map_err(|e| format!("cannot wait for cargo: {e}"))?;
    Ok((
        status.success(),
        String::from_utf8_lossy(&bytes).into_owned(),
    ))
}

/// First non-empty trimmed line, or `no output`.
pub fn first_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("no output")
}

/// First `error…` line of cargo output (compile errors, `error: test failed`), else the last
/// non-empty line.
pub fn first_error(out: &str) -> &str {
    let mut lines = out.lines().map(str::trim).filter(|l| !l.is_empty());
    let last = lines.clone().next_back().unwrap_or("no output");
    lines.find(|l| l.starts_with("error")).unwrap_or(last)
}

/// Reads a UTF-8 text file, or a one-line reason.
pub fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// Every file under `dir`, sorted; a missing `dir` yields none.
pub fn walk(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    if !dir.exists() {
        return Ok(files);
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let entries =
            std::fs::read_dir(&d).map_err(|e| format!("cannot list {}: {e}", d.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("cannot list {}: {e}", d.display()))?;
            let kind = entry
                .file_type()
                .map_err(|e| format!("cannot stat {}: {e}", entry.path().display()))?;
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                files.push(entry.path());
            }
        }
    }
    files.sort();
    Ok(files)
}

/// `src/` and every `crates/<name>/src/`, sorted.
pub fn code_roots(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut roots = vec![root.join("src")];
    let crates = root.join("crates");
    if crates.is_dir() {
        let entries = std::fs::read_dir(&crates)
            .map_err(|e| format!("cannot list {}: {e}", crates.display()))?;
        let mut dirs: Vec<PathBuf> = entries
            // silent-ok: an unreadable dir entry is skipped; only listed crates are scanned
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        roots.extend(dirs.into_iter().map(|d| d.join("src")));
    }
    Ok(roots)
}

/// Third-party source kept in the repo (`vendors/<name>/`, e.g. `vendors/craft-anything-patched`
/// built by `cargo xtask craft-build`): outside every gate that judges this repo's own code
/// (check-fmt, check-smoke, check-tests-pass; owner 2026-11-17). Its own tests stay its own.
pub fn is_vendored(path: &str) -> bool {
    path == "vendors" || path.starts_with("vendors/")
}

/// `path` relative to `root` with `/` separators; a path outside `root` is shown whole.
pub fn rel(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(inside) => inside
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/"),
        // silent-ok: a path outside the root is shown in full
        Err(_) => path.display().to_string(),
    }
}

/// The value after an option flag, or a usage error.
pub fn value<'a>(it: &mut std::slice::Iter<'a, String>, flag: &str) -> Result<&'a str, String> {
    it.next()
        .map(String::as_str)
        .ok_or_else(|| format!("{flag} needs a value"))
}

/// `M<n>` as n.
pub fn milestone(field: &str) -> Option<u32> {
    let digits = field.strip_prefix('M')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// `--through M<n>` value as n.
pub fn through(v: &str) -> Result<u32, String> {
    milestone(v).ok_or_else(|| format!("--through needs M<n>, got {v:?}"))
}

/// A checkbox row: `- [ ] rest` is unticked, `- [x] rest` / `- [X] rest` ticked; `- []` or
/// `- [?]` is malformed; any other line (prose, `- [link](url)`) is not a row.
pub fn checkbox(line: &str) -> Option<Result<(bool, &str), String>> {
    let body = line.trim_end().strip_prefix("- [")?;
    let mut chars = body.chars();
    let mark = chars.next()?;
    if mark == ']' {
        return Some(Err("empty checkbox `[]`, use `[ ]` or `[x]`".into()));
    }
    if chars.next() != Some(']') {
        return None;
    }
    let ticked = match mark {
        ' ' => false,
        'x' | 'X' => true,
        other => return Some(Err(format!("checkbox mark {other:?} is not ' ' or 'x'"))),
    };
    match chars.as_str().strip_prefix(' ') {
        Some(rest) => Some(Ok((ticked, rest.trim()))),
        None => Some(Err("checkbox needs a space after `]`".into())),
    }
}

/// A markdown line outside ``` fences: 1-based number, its `## ` section, text without `\r`.
#[derive(Debug, PartialEq)]
pub struct DocLine<'a> {
    pub number: usize,
    pub section: Option<&'a str>,
    pub text: &'a str,
}

/// Non-heading lines outside fences, plus every `## ` title. `# ` ends a section; `###` keeps it.
pub fn doc_lines(text: &str) -> (Vec<DocLine<'_>>, Vec<&str>) {
    let (mut lines, mut titles) = (Vec::new(), Vec::new());
    let (mut section, mut fenced) = (None, false);
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim_end();
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        if let Some((level, title)) = heading(line) {
            match level {
                1 => section = None,
                2 => {
                    section = Some(title);
                    titles.push(title);
                }
                _ => {}
            }
            continue;
        }
        lines.push(DocLine {
            number: i + 1,
            section,
            text: line,
        });
    }
    (lines, titles)
}

fn heading(line: &str) -> Option<(usize, &str)> {
    let level = line.bytes().take_while(|&b| b == b'#').count();
    let rest = &line[level..];
    (level > 0 && (rest.is_empty() || rest.starts_with(' '))).then(|| (level, rest.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_root_cargo_and_git_helpers() {
        // repo_root: the parent of xtask's manifest dir holds the root manifest.
        assert!(repo_root().join("Cargo.toml").is_file());
        // cargo(): under `cargo test` the CARGO env is exported.
        assert!(!cargo().is_empty());

        let tmp = std::env::temp_dir().join(format!("xtask-util-test-{}", std::process::id()));
        let dir = tmp.join("repo");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(git(&dir, &["init", "-q"]).is_ok());
        let err = git(&dir, &["rev-parse", "HEAD"]).unwrap_err();
        assert!(err.contains("git rev-parse HEAD failed"), "{err}");
        assert!(git_env(&dir, &["config", "user.name", "t"], &[]).is_ok());
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        let paths = changed_paths(&dir).unwrap();
        assert!(paths.iter().any(|p| p.ends_with("a.txt")), "{paths:?}");
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn checkbox_reads_ticks_and_rejects_bad_boxes() {
        assert_eq!(checkbox("- [ ] a | b"), Some(Ok((false, "a | b"))));
        assert_eq!(checkbox("- [x] a\r"), Some(Ok((true, "a"))));
        assert_eq!(checkbox("- [X] a"), Some(Ok((true, "a"))));
        assert!(matches!(checkbox("- [] a"), Some(Err(_))));
        assert!(matches!(checkbox("- [-] a"), Some(Err(_))));
        assert!(matches!(checkbox("- [x]a"), Some(Err(_))));
        assert_eq!(checkbox("- [link](link.md) notes"), None);
        assert_eq!(checkbox("prose - [ ] inside"), None);
        assert_eq!(checkbox("  - [ ] indented"), None);
    }

    #[test]
    fn milestone_needs_m_and_digits() {
        assert_eq!(milestone("M1"), Some(1));
        assert_eq!(milestone("M12"), Some(12));
        assert_eq!(milestone("M?"), None);
        assert_eq!(milestone("M"), None);
        assert_eq!(milestone("m1"), None);
        assert_eq!(milestone("M1a"), None);
        assert!(through("M3").is_ok_and(|n| n == 3));
        assert!(through("3").is_err());
    }

    #[test]
    fn doc_lines_track_sections_and_skip_fences() {
        let text = "# Title\r\nintro\r\n## Commands\r\n- [ ] a\r\n### Sub\r\n- [ ] b\r\n```\r\n\
                    ## Fake\r\n- [ ] c\r\n```\r\n## Backends\r\nx\r\n# Appendix\r\ny\r\n";
        let (lines, titles) = doc_lines(text);
        let got: Vec<(usize, Option<&str>, &str)> = lines
            .iter()
            .map(|l| (l.number, l.section, l.text))
            .collect();
        assert_eq!(
            got,
            [
                (2, None, "intro"),
                (4, Some("Commands"), "- [ ] a"),
                (6, Some("Commands"), "- [ ] b"),
                (12, Some("Backends"), "x"),
                (14, None, "y"),
            ]
        );
        assert_eq!(titles, ["Commands", "Backends"]);
    }

    #[test]
    fn first_error_prefers_error_lines() {
        let out =
            "   Compiling a v0.1.0\r\nerror[E0425]: cannot find value `x`\r\nerror: aborting\r\n";
        assert_eq!(first_error(out), "error[E0425]: cannot find value `x`");
        assert_eq!(first_error("warning: w\n  last line  \n\n"), "last line");
        assert_eq!(first_error(""), "no output");
    }

    #[test]
    fn porcelain_paths_keep_both_rename_sides() {
        let out = " M xtask/src/main.rs\0RM crates/b/src/new.rs\0crates/a/src/old.rs\0\
                   ?? docs/a b.md\0D  src/gone.rs\0C  y.rs\0x.rs\0";
        assert_eq!(
            porcelain_paths(out),
            [
                "xtask/src/main.rs",
                "crates/b/src/new.rs",
                "crates/a/src/old.rs",
                "docs/a b.md",
                "src/gone.rs",
                "y.rs",
                "x.rs",
            ]
        );
        assert!(porcelain_paths("").is_empty());
    }

    #[test]
    fn rel_uses_forward_slashes() {
        let root = Path::new("repo");
        assert_eq!(rel(root, &root.join("crates").join("a.rs")), "crates/a.rs");
        assert_eq!(rel(root, Path::new("other/x.txt")), "other/x.txt");
    }

    #[test]
    fn cargo_merged_captures_output_and_reports_spawn_failures() {
        let (ok, out) = cargo_merged(&["--version".to_string()], &repo_root()).unwrap();
        assert!(ok, "{out}");
        assert!(out.contains("cargo"), "{out}");
        // A missing working dir fails the spawn, reported as one line.
        let err = cargo_merged(
            &["--version".to_string()],
            Path::new("Z:/no/such/dir-for-xtask-tests"),
        )
        .unwrap_err();
        assert!(err.contains("cannot run cargo"), "{err}");
    }

    #[test]
    fn walk_lists_nested_files_sorted_and_a_missing_dir_is_empty() {
        let tmp = std::env::temp_dir().join(format!("xtask-util-walk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("a").join("b")).unwrap();
        std::fs::write(tmp.join("a/2.txt"), "2").unwrap();
        std::fs::write(tmp.join("a/b/1.txt"), "1").unwrap();
        std::fs::write(tmp.join("a/b/3.dat"), "3").unwrap();
        let files = walk(&tmp).unwrap();
        assert_eq!(
            files,
            vec![
                tmp.join("a/2.txt"),
                tmp.join("a/b/1.txt"),
                tmp.join("a/b/3.dat"),
            ]
        );
        assert!(walk(&tmp.join("missing")).unwrap().is_empty());
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn code_roots_add_every_crate_src_sorted() {
        let tmp = std::env::temp_dir().join(format!("xtask-util-roots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::create_dir_all(tmp.join("crates/b/src")).unwrap();
        std::fs::create_dir_all(tmp.join("crates/a/src")).unwrap();
        std::fs::create_dir_all(tmp.join("crates/plain")).unwrap();
        assert_eq!(
            code_roots(&tmp).unwrap(),
            vec![
                tmp.join("src"),
                tmp.join("crates/a/src"),
                tmp.join("crates/b/src"),
                tmp.join("crates/plain/src"),
            ]
        );
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn git_env_targets_its_own_dir_not_the_callers_git_env() {
        // A git hook runs with the committing repo's GIT_* env exported; the command must
        // still mean its own dir (a temp repo here), discovered from the cwd.
        let tmp = std::env::temp_dir().join(format!("xtask-git-env-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let (a, b) = (tmp.join("a"), tmp.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        git(&a, &["init", "-q"]).unwrap();
        let a_git = a.join(".git");
        git_env(&b, &["init", "-q"], &[("GIT_DIR", a_git.as_path())]).unwrap();
        let gitdir = git_env(
            &b,
            &["rev-parse", "--git-dir"],
            &[("GIT_DIR", a_git.as_path())],
        )
        .unwrap();
        assert_eq!(
            gitdir.trim(),
            ".git",
            "B must be its own repo, not {a_git:?}"
        );
        std::fs::remove_dir_all(&tmp).ok();
    }
}
