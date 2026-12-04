// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Ignore engine shared by the file and listing tools: built-in defaults, per-dir ignore files,
//! env-file policy. Rules: docs/harness.md#tools.

use std::io;
use std::path::{Path, PathBuf};

use ignore::gitignore::{Gitignore, GitignoreBuilder};

use super::paths;

pub const DEFAULT_IGNORED: &[&str] = &[
    ".git",
    ".env",
    ".env.*",
    "*.min.*",
    "node_modules",
    "venv",
    "virtualenv",
    ".venv",
    ".virtualenv",
    "__pycache__",
    "*.egg-info/",
    "*.pyc",
    ".DS_Store",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".next",
    "package-lock.json",
    "bun.lockb",
];

/// Ignore files read in every dir, in order.
pub const IGNORE_FILES: &[&str] = &[".gitignore", ".saengharnessignore"];

/// One dir's rules; `base` = its posix path relative to the project root (`""` = root).
pub struct DirIgnore {
    pub base: String,
    pub ig: Gitignore,
}

/// A dir that starts its own git repo: it holds `.git` (dir = nested repo, file = submodule or
/// worktree). Every file-access tool asks this one function (owner 2026-10-27): below a repo root
/// the rules of the dirs above it no longer apply, as in git. docs/harness.md#tools.
pub fn is_repo_root(dir: &Path) -> bool {
    dir.join(".git").exists()
}

/// Child dirs of `dir` that are repo roots ([`is_repo_root`]), sorted.
pub fn nested_repos(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new(); // silent-ok: the caller's own walk reports an unreadable dir
    };
    let mut repos: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .filter(|p| is_repo_root(p))
        .collect();
    repos.sort();
    repos
}

/// Entering `dir` (not the walk root): a repo root drops every rule above it, the defaults
/// (`chain[0]`) kept. Call before pushing `dir`'s own ignore files.
pub fn enter_dir(chain: &mut Vec<DirIgnore>, dir: &Path, is_walk_root: bool) {
    if !is_walk_root && is_repo_root(dir) {
        chain.truncate(1);
    }
}

/// [`is_ignored_by_chain`] for one walked entry `full` (posix `rel`): a repo root is hidden only
/// by the defaults, never by its wrapper's ignore files.
pub fn is_entry_ignored(chain: &[DirIgnore], rel: &str, full: &Path) -> bool {
    let rules = if is_repo_root(full) {
        &chain[..chain.len().min(1)]
    } else {
        chain
    };
    is_ignored_by_chain(rules, rel)
}

/// Rules from `lines` (trimmed; blank, `#` and invalid patterns skipped). Case-insensitive like
/// the npm `ignore` package.
pub fn matcher<'a>(lines: impl IntoIterator<Item = &'a str>) -> Gitignore {
    let mut b = GitignoreBuilder::new("");
    b.case_insensitive(true).ok(); // silent-ok: case_insensitive builder flag cannot fail
    for line in lines {
        let line = line.trim();
        if !line.is_empty() && !line.starts_with('#') {
            let _ = b.add_line(None, line); // silent-ok: invalid pattern lines are skipped by design (see fn doc)
        }
    }
    b.build().unwrap_or_else(|_| Gitignore::empty())
}

/// Built-in defaults plus `extra`; `allow_env_template` drops `.env` / `.env.*`.
pub fn default_matcher(allow_env_template: bool, extra: &[&str]) -> Gitignore {
    let defaults = DEFAULT_IGNORED
        .iter()
        .filter(|p| !(allow_env_template && matches!(**p, ".env" | ".env.*")));
    matcher(defaults.chain(extra).copied())
}

/// Rules of the ignore files in `dir`. A missing file is skipped; another read error is
/// returned when `strict`, else the file is skipped.
pub fn dir_matcher(dir: &Path, strict: bool) -> io::Result<Gitignore> {
    let mut text = String::new();
    for name in IGNORE_FILES {
        match std::fs::read_to_string(dir.join(name)) {
            Ok(t) => {
                text.push_str(&t);
                text.push('\n');
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound || !strict => {}
            Err(e) => return Err(e),
        }
    }
    Ok(matcher(text.split('\n')))
}

fn test_chain(chain: &[DirIgnore], candidate: &str) -> bool {
    let mut ignored = false;
    for DirIgnore { base, ig } in chain {
        let scoped = if base.is_empty() {
            candidate
        } else {
            match candidate
                .strip_prefix(base.as_str())
                .and_then(|r| r.strip_prefix('/'))
            {
                Some(rest) => rest,
                None => continue,
            }
        };
        if scoped.is_empty() {
            continue;
        }
        let is_dir = scoped.ends_with('/');
        match ig.matched(scoped.trim_end_matches('/'), is_dir) {
            ignore::Match::Ignore(_) => ignored = true,
            ignore::Match::Whitelist(_) => ignored = false,
            ignore::Match::None => {}
        }
    }
    ignored
}

/// Each ancestor `dir/` is tested first (an ignored dir hides everything under it, even against
/// a later negation), then the posix relative path itself; last matching rule wins.
pub fn is_ignored_by_chain(chain: &[DirIgnore], rel: &str) -> bool {
    let segments: Vec<&str> = rel.split('/').collect();
    (1..segments.len()).any(|i| test_chain(chain, &format!("{}/", segments[..i].join("/"))))
        || test_chain(chain, rel)
}

/// Defaults + ignore files from the root down to the file's dir. Outside the root: false.
/// `allow_env_template` lets `.env.example` / `.env.sample` / `.env.template` past the defaults
/// but fails closed (true) when an ignore file exists and cannot be read.
pub fn is_file_ignored(root: &Path, file_path: &str, allow_env_template: bool) -> bool {
    IgnoreCache::new(root).is_ignored(file_path, allow_env_template)
}

/// `is_file_ignored` for many files: keeps the last dir's rule chain, so a sorted walk reads each
/// dir's ignore files once.
pub struct IgnoreCache {
    root: PathBuf,
    /// (dir relative to the root, allow flag, its chain or `None` = unreadable ignore file).
    last: Option<(PathBuf, bool, Option<Vec<DirIgnore>>)>,
}

impl IgnoreCache {
    pub fn new(root: &Path) -> Self {
        Self {
            root: paths::normalize(root),
            last: None,
        }
    }

    pub fn is_ignored(&mut self, file_path: &str, allow_env_template: bool) -> bool {
        let allow = allow_env_template && is_env_template(file_path);
        let full = paths::normalize(&self.root.join(file_path));
        let Some(rel) = paths::relative(&self.root, &full).filter(|r| !r.as_os_str().is_empty())
        else {
            return false;
        };
        let dir = rel.parent().unwrap_or(Path::new("")).to_path_buf();
        let hit = matches!(&self.last, Some((d, a, _)) if *d == dir && *a == allow);
        if !hit {
            self.last = Some((dir.clone(), allow, chain(&self.root, &dir, allow)));
        }
        match &self.last {
            Some((_, _, Some(chain))) => is_ignored_by_chain(chain, &paths::posix(&rel)),
            _ => true,
        }
    }
}

/// Defaults + ignore files from the root down to `dir`; `None` when `allow` and one is unreadable.
/// A dir below the root holding `.git` (dir = nested repo, file = submodule/worktree) starts its
/// own repo: the ignore files above it are dropped, as git does (owner gate 2026-10-27).
fn chain(root: &Path, dir: &Path, allow: bool) -> Option<Vec<DirIgnore>> {
    let mut chain = vec![DirIgnore {
        base: String::new(),
        ig: default_matcher(allow, &[]),
    }];
    let mut dirs = Vec::new();
    // Every ancestor of the file, the root (`""`) included.
    let mut d = Some(dir);
    while let Some(x) = d {
        dirs.push(x.to_path_buf());
        d = x.parent();
    }
    for d in dirs.iter().rev() {
        enter_dir(&mut chain, &root.join(d), d.as_os_str().is_empty());
        let ig = dir_matcher(&root.join(d), allow)
            .map_err(|e| {
                super::log(
                    crate::log::Level::Warn,
                    "read_files: ignore file unreadable",
                    serde_json::json!({"path": root.join(d).display().to_string(), "error": e.to_string(), "reason": "no ignore chain"}),
                );
            })
            .ok()?; // silent-ok: error logged by map_err above
        chain.push(DirIgnore {
            base: paths::posix(d),
            ig,
        });
    }
    Some(chain)
}

/// Lowercased last segment, `..` folded, a `C:` drive prefix stripped.
fn basename(path: &str) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for s in path.split(['/', '\\']) {
        match s {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            s => segments.push(s),
        }
    }
    let name = segments
        .last()
        .map(|s| s.to_lowercase())
        .unwrap_or_default(); // silent-ok: empty path has no segments, empty basename is the right value
    let b = name.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_lowercase() && b[1] == b':' {
        name[2..].to_string()
    } else {
        name
    }
}

pub fn is_env_template(path: &str) -> bool {
    matches!(
        basename(path).as_str(),
        ".env.example" | ".env.sample" | ".env.template"
    )
}

/// `.env` / `.env.*`, including Win32 aliases (trailing dots/spaces, `:stream` suffixes).
pub fn is_env_file(path: &str) -> bool {
    let name = basename(path);
    let base = name
        .split(':')
        .next()
        .unwrap_or("")
        .trim_end_matches([' ', '.']);
    base == ".env" || base.starts_with(".env.")
}

pub fn is_sensitive_env(path: &str) -> bool {
    is_env_file(path) && !is_env_template(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn env_templates_pass_defaults_but_not_project_rules() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, ".env.example", "");
        assert!(is_file_ignored(root, ".env.example", false));
        assert!(!is_file_ignored(root, ".env.example", true));
        assert!(is_file_ignored(root, ".env.local", true));
        write(root, ".gitignore", ".env.example\n");
        assert!(is_file_ignored(root, ".env.example", true));
    }

    #[test]
    fn default_ignored_dirs_beat_a_root_negation() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), ".gitignore", "!*.md\n");
        assert!(is_file_ignored(
            dir.path(),
            "node_modules/pkg/README.md",
            false
        ));
        assert!(!is_file_ignored(dir.path(), "docs/README.md", false));
        assert!(!is_file_ignored(dir.path(), "../outside.md", false));
    }

    #[test]
    fn nested_rules_with_negation_and_product_ignore_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, ".gitignore", "private/\n*.sample\n");
        write(root, "config/.gitignore", "*.template\n!.env.template\n");
        write(root, "sub/.saengharnessignore", "secret.txt\n");
        assert!(is_file_ignored(root, "private/notes.md", false));
        assert!(is_file_ignored(root, "config/x.sample", false));
        assert!(is_file_ignored(root, "config/a.template", false));
        assert!(!is_file_ignored(root, "config/.env.template", true));
        assert!(is_file_ignored(root, "sub/secret.txt", false));
        assert!(!is_file_ignored(root, "secret.txt", false));
    }

    #[test]
    fn a_nested_repo_drops_the_outer_rules_at_every_level() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // Wrapper repo ignores its nested repos (`C:/1/Wrapper` + `Demo Project/`).
        write(
            root,
            ".gitignore",
            "inner/
*.log
plain/
",
        );
        std::fs::create_dir_all(root.join("inner/.git")).unwrap();
        write(
            root,
            "inner/.gitignore",
            "dist/
",
        );
        // A submodule / worktree marks itself with a `.git` file.
        write(
            root,
            "inner/deep/.git",
            "gitdir: ../../.git/modules/deep
",
        );
        write(
            root,
            "inner/deep/.gitignore",
            "secret.txt
",
        );
        assert!(!is_file_ignored(root, "inner/src/a.ts", false));
        assert!(!is_file_ignored(root, "inner/run.log", false));
        assert!(is_file_ignored(root, "inner/dist/a.js", false));
        assert!(is_file_ignored(root, "inner/node_modules/x/a.js", false));
        assert!(!is_file_ignored(root, "inner/deep/dist/a.js", false));
        assert!(is_file_ignored(root, "inner/deep/secret.txt", false));
        // Not a repo: the wrapper's rules still hold.
        assert!(is_file_ignored(root, "plain/a.ts", false));
        assert!(is_file_ignored(root, "top.log", false));
        // The cache reuses a chain per dir: the same answers through one cache.
        let mut cache = IgnoreCache::new(root);
        assert!(!cache.is_ignored("inner/src/a.ts", false));
        assert!(cache.is_ignored("plain/a.ts", false));
    }

    #[test]
    fn env_path_policy() {
        assert!(is_sensitive_env("a/.env"));
        assert!(is_sensitive_env(".ENV.local"));
        assert!(is_sensitive_env(".env. "));
        assert!(is_sensitive_env(".env:stream"));
        assert!(is_sensitive_env("C:.env"));
        assert!(!is_sensitive_env(".env.example"));
        assert!(!is_sensitive_env("x/.environment"));
        assert!(is_env_template("dir\\.env.sample"));
    }
}
