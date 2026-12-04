// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Path resolution for tool arguments.
//! (Node `path.resolve` / `path.relative` semantics, lexical, no filesystem access).

use std::path::{Component, Path, PathBuf, Prefix};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub full: PathBuf,
    /// Project-relative when inside the project, else the absolute path (OS separators).
    pub display: PathBuf,
    /// False for the root itself and for paths escaping it.
    pub within: bool,
}

/// `p` against `root`: absolute `p` honored, relative joined; `.`/`..` folded lexically.
pub fn resolve(root: &Path, p: &str) -> Resolved {
    let root = normalize(root);
    let full = normalize(&root.join(p));
    match relative(&root, &full) {
        Some(rel) if !rel.as_os_str().is_empty() => Resolved {
            display: rel,
            full,
            within: true,
        },
        _ => Resolved {
            display: full.clone(),
            full,
            within: false,
        },
    }
}

/// `resolveFilePathWithinProject`: `(full, relative)` or `None` outside / at the root.
pub fn within_project(root: &Path, p: &str) -> Option<(PathBuf, PathBuf)> {
    let r = resolve(root, p);
    r.within.then_some((r.full, r.display))
}

/// `[relative, p]` deduped (just `[p]` outside the project).
pub fn lookup_keys(root: &Path, p: &str) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some((_, rel)) = within_project(root, p) {
        keys.push(rel.to_string_lossy().into_owned());
    }
    if !keys.iter().any(|k| k == p) {
        keys.push(p.to_string());
    }
    keys
}

/// `path` relative to `root` when inside it (`""` for the root itself); case-insensitive on
/// Windows like Node's `path.relative`.
/// Verbatim and plain prefixes of one drive or share compare equal (`strip_verbatim`).
pub fn relative(root: &Path, path: &Path) -> Option<PathBuf> {
    let (root, path) = (strip_verbatim(root), strip_verbatim(path));
    let root: Vec<_> = root.components().collect();
    let path: Vec<_> = path.components().collect();
    if path.len() < root.len() {
        return None;
    }
    let same = |a: &Component, b: &Component| {
        if cfg!(windows) {
            a.as_os_str().to_string_lossy().to_lowercase()
                == b.as_os_str().to_string_lossy().to_lowercase()
        } else {
            a == b
        }
    };
    if !root.iter().zip(&path).all(|(a, b)| same(a, b)) {
        return None;
    }
    Some(path[root.len()..].iter().collect())
}

/// `\\?\C:\x` to `C:\x`, `\\?\UNC\srv\share\x` to `\\srv\share\x`; anything else unchanged.
fn strip_verbatim(path: &Path) -> PathBuf {
    let mut parts = path.components();
    let plain = match parts.next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::VerbatimDisk(d) => PathBuf::from(format!("{}:\\", d as char)),
            Prefix::VerbatimUNC(server, share) => {
                let mut unc = std::ffi::OsString::from(r"\\");
                unc.push(server);
                unc.push(r"\");
                unc.push(share);
                unc.push(r"\");
                PathBuf::from(unc)
            }
            _ => return path.to_path_buf(),
        },
        _ => return path.to_path_buf(),
    };
    // Skip the verbatim root separator; the plain prefix above already carries one.
    let rest = parts.as_path();
    plain.join(rest.strip_prefix(r"\").unwrap_or(rest))
}

/// Lexical `.`/`..` folding (Node `path.resolve` minus the cwd join).
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Forward-slash form of a relative path (ignore rules and glob patterns are POSIX-only).
pub fn posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_inside_outside_and_root() {
        let root = std::env::temp_dir().join("proj");
        let r = resolve(&root, "src/../src/a.rs");
        assert!(r.within);
        assert_eq!(r.display, Path::new("src").join("a.rs"));
        assert_eq!(r.full, root.join("src").join("a.rs"));

        let out = resolve(&root, "../other/b.rs");
        assert!(!out.within);
        assert_eq!(out.display, out.full);
        assert_eq!(out.full, std::env::temp_dir().join("other").join("b.rs"));

        assert!(!resolve(&root, ".").within);
        let abs = root.join("c.rs");
        assert_eq!(
            resolve(&root, &abs.to_string_lossy()).display,
            Path::new("c.rs")
        );
        assert_eq!(within_project(&root, ".."), None);
    }

    #[test]
    fn lookup_keys_dedupe() {
        let root = std::env::temp_dir().join("proj");
        assert_eq!(lookup_keys(&root, "a.rs"), ["a.rs"]);
        let dotted = lookup_keys(&root, "./a.rs");
        assert_eq!(dotted, ["a.rs", "./a.rs"]);
        assert_eq!(lookup_keys(&root, "../x"), ["../x"]);
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_and_unc_prefixes_match_their_plain_form() {
        let plain = Path::new(r"C:\proj");
        let verbatim = Path::new(r"\\?\C:\proj");
        let rel = Some(Path::new("src").join("a.rs"));
        assert_eq!(relative(verbatim, Path::new(r"C:\proj\src\a.rs")), rel);
        assert_eq!(relative(plain, Path::new(r"\\?\c:\proj\src\a.rs")), rel);
        assert!(resolve(verbatim, r"C:\proj\src\a.rs").within);
        assert!(resolve(plain, r"\\?\C:\proj\src\a.rs").within);
        assert!(!resolve(verbatim, r"C:\other\a.rs").within);
        let share = Path::new(r"\\server\share\proj");
        let unc = Path::new(r"\\?\UNC\server\share\proj\x.rs");
        assert_eq!(relative(share, unc), Some(PathBuf::from("x.rs")));
        assert_eq!(
            relative(
                Path::new(r"\\?\UNC\server\share\proj"),
                Path::new(r"\\server\share\proj")
            ),
            Some(PathBuf::new())
        );
    }
}
