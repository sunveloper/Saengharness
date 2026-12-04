// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Project file tree walk shared by glob and tree.
//! Rules: docs/harness.md#tools.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use serde_json::json;

use super::ignore::{self, DirIgnore};
use super::paths;
use crate::log::{Level, Logger};

pub const DEFAULT_MAX_FILES: usize = 10_000;
/// Shallow-scan limits when the root is the home dir or one of its ancestors.
const HOME_MAX_DEPTH: usize = 3;
const HOME_MAX_FILES: usize = 2_000;
const HOME_MAX_DIRS: usize = 500;

/// `children` is `None` for a file, `Some` (maybe empty) for a dir. `path` is posix, relative to
/// the scan root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTreeNode {
    pub name: String,
    pub path: String,
    pub children: Option<Vec<FileTreeNode>>,
}

struct Pending {
    /// Index path from the top level to this dir's node (empty = root).
    at: Vec<usize>,
    full: PathBuf,
    /// The parent's full chain, shared by its subdirs.
    chain: Rc<Vec<DirIgnore>>,
    depth: usize,
}

/// One unreadable entry: debug line (logged only in debug mode); the walk counts them for
/// one WARN summary.
fn debug(log: &Logger, op: &str, path: &Path, err: &std::io::Error) {
    log.stderr(
        Level::Debug,
        &format!("[FileTree] {op} failed for \"{}\": {err}", path.display()),
        None,
    );
}

fn children_at<'a>(top: &'a mut Vec<FileTreeNode>, at: &[usize]) -> &'a mut Vec<FileTreeNode> {
    let mut nodes = top;
    for &i in at {
        nodes = nodes[i].children.get_or_insert_with(Vec::new);
    }
    nodes
}

/// Breadth-first walk of `root` honoring the default ignores and every dir's ignore files; stops
/// at `max_files` files. Read errors are swallowed (debug line each, one WARN count per walk).
/// Dirs are tested without a trailing slash, so a dir-only rule (`build/`) leaves the dir as an
/// empty node and prunes only its contents.
pub fn project_file_tree(root: &Path, home: Option<&Path>, max_files: usize) -> Vec<FileTreeNode> {
    project_file_tree_with(root, home, max_files, false)
}

/// What stays hidden when `all_files` is on (`ToolCtx::read_allow_all`, every Anvil turn; owner
/// 2026-11-16): git's own dir and `.env` secrets, which `read_files` refuses whatever the flag.
const ALWAYS_HIDDEN: &[&str] = &[
    ".git",
    ".env",
    ".env.*",
    "!.env.example",
    "!.env.sample",
    "!.env.template",
];

/// [`project_file_tree`]; `all_files` lists what `read_files` under `read_allow_all` can open:
/// the default ignores and every ignore file are skipped, only [`ALWAYS_HIDDEN`] applies (the
/// home shallow-scan dotfile rule too).
pub fn project_file_tree_with(
    root: &Path,
    home: Option<&Path>,
    max_files: usize,
    all_files: bool,
) -> Vec<FileTreeNode> {
    let log = Logger::from_env();
    let root = paths::normalize(root);
    let shallow = home.is_some_and(|h| paths::relative(&root, &paths::normalize(h)).is_some());
    let (max_depth, max_files, max_dirs, extra): (usize, usize, usize, &[&str]) = if shallow {
        (
            HOME_MAX_DEPTH,
            max_files.min(HOME_MAX_FILES),
            HOME_MAX_DIRS,
            &[".*"],
        )
    } else {
        (usize::MAX, max_files, usize::MAX, &[])
    };
    let base_matcher = if all_files {
        ignore::matcher(ALWAYS_HIDDEN.iter().chain(extra).copied())
    } else {
        ignore::default_matcher(false, extra)
    };
    if all_files {
        log.stderr(
            Level::Info,
            "file tree: ignore files skipped (read_allow_all)",
            Some(json!({"root": root.display().to_string()})),
        );
    }
    if shallow {
        log.stderr(
            Level::Info,
            "file tree: root is home or above it, shallow scan",
            Some(json!({"root": root.display().to_string(), "maxDepth": max_depth, "maxFiles": max_files})),
        );
    }
    let mut skipped = 0usize;
    let mut top = Vec::new();
    let mut queue = VecDeque::from([Pending {
        at: Vec::new(),
        full: root.clone(),
        chain: Rc::new(vec![DirIgnore {
            base: String::new(),
            ig: base_matcher,
        }]),
        depth: 0,
    }]);
    let (mut total_files, mut dirs_scanned) = (0, 0);
    while total_files < max_files && dirs_scanned < max_dirs {
        let Some(dir) = queue.pop_front() else { break };
        dirs_scanned += 1;
        let mut chain: Vec<DirIgnore> = dir
            .chain
            .iter()
            .map(|d| DirIgnore {
                base: d.base.clone(),
                ig: d.ig.clone(),
            })
            .collect();
        ignore::enter_dir(&mut chain, &dir.full, dir.at.is_empty());
        let base = paths::relative(&root, &dir.full).unwrap_or_default(); // silent-ok: dir is under root by construction; empty base means root
        if !all_files {
            chain.push(DirIgnore {
                base: paths::posix(&base),
                ig: ignore::dir_matcher(&dir.full, false).unwrap_or_else(|e| {
                    log.stderr(
                        Level::Warn,
                        "file tree: ignore files unreadable, dir scanned without them",
                        Some(
                            json!({"dir": dir.full.display().to_string(), "error": e.to_string()}),
                        ),
                    );
                    ignore::matcher([])
                }),
            });
        }
        let chain = Rc::new(chain);
        let entries = match std::fs::read_dir(&dir.full) {
            Ok(e) => e,
            Err(e) => {
                debug(&log, "readdir", &dir.full, &e);
                skipped += 1;
                continue;
            }
        };
        for entry in entries {
            if total_files >= max_files {
                break;
            }
            let Ok(entry) = entry else { continue };
            let full = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = paths::posix(&base.join(&name));
            if ignore::is_entry_ignored(&chain, &rel, &full) {
                continue;
            }
            let meta = match std::fs::metadata(&full) {
                Ok(m) => m,
                Err(e) => {
                    debug(&log, "stat", &full, &e);
                    skipped += 1;
                    continue;
                }
            };
            let nodes = children_at(&mut top, &dir.at);
            if meta.is_dir() {
                nodes.push(FileTreeNode {
                    name,
                    path: rel,
                    children: Some(Vec::new()),
                });
                if dir.depth + 1 < max_depth {
                    let mut at = dir.at.clone();
                    at.push(nodes.len() - 1);
                    queue.push_back(Pending {
                        at,
                        full,
                        chain: Rc::clone(&chain),
                        depth: dir.depth + 1,
                    });
                }
            } else {
                nodes.push(FileTreeNode {
                    name,
                    path: rel,
                    children: None,
                });
                total_files += 1;
            }
        }
    }
    if total_files >= max_files {
        log.stderr(
            Level::Info,
            "file tree: file cap reached, deeper dirs not scanned",
            Some(json!({"root": root.display().to_string(), "maxFiles": max_files})),
        );
    }
    if skipped > 0 {
        log.stderr(
            Level::Warn,
            "file tree: unreadable entries skipped",
            Some(json!({"root": root.display().to_string(), "skipped": skipped})),
        );
    }
    top
}

/// File paths depth-first, in tree order.
pub fn flatten(nodes: &[FileTreeNode]) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(nodes: &[FileTreeNode], out: &mut Vec<String>) {
        for n in nodes {
            match &n.children {
                Some(c) => walk(c, out),
                None => out.push(n.path.clone()),
            }
        }
    }
    walk(nodes, &mut out);
    out
}
