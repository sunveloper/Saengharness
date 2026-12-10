//! Git plumbing of the shell guard: the per-command snapshot (ROADMAP M0 method C), the turn-end
//! tree (method A, the `lead/audit.rs` temp index), restore and the HEAD guard's ref move.
//! docs/orchestrator.md#shell-guard-and-restore.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use common::process::{ConsoleMode, Program, plain_command};

thread_local! {
    /// Test seam (this thread only, so parallel tests are unaffected): every restore write fails
    /// as a locked file would.
    pub(super) static FAIL_WRITES: Cell<bool> = const { Cell::new(false) };
}
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
const LOCK_TRIES: u32 = 4;
const LOCK_WAIT: Duration = Duration::from_millis(300);

/// `git <args>` in `dir`: stdout bytes on exit 0, else `Err(<args>: <stderr>)`.
/// ponytail: no timeout (as `lead/audit.rs`); a hung git stalls this one tool call.
pub(super) fn git_bytes(
    dir: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    env: &[(&str, &Path)],
) -> Result<Vec<u8>, String> {
    let what = || format!("git {}", args.join(" "));
    let mut cmd = plain_command(&Program::Git, ConsoleMode::NoWindow)
        .map_err(|e| format!("{}: {e}", what()))?;
    cmd.args(args)
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        // refs/replace must not change what the guard reads (a child could `git replace`).
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", what()))?;
    // stdin is fed from its own thread while `wait_with_output` drains stdout/stderr: writing it
    // all first deadlocks once git's output fills the pipe (hash-object --stdin-paths, CG.6).
    let feed = stdin.zip(child.stdin.take());
    let (out, fed) = std::thread::scope(|s| {
        // The pipe drops when the thread ends: git sees EOF.
        let feeder = feed.map(|(input, mut pipe)| s.spawn(move || pipe.write_all(input)));
        let out = child.wait_with_output();
        let fed = feeder.map_or(Ok(()), |h| {
            h.join()
                .unwrap_or_else(|_| Err(std::io::Error::other("stdin writer panicked")))
        });
        (out, fed)
    });
    fed.map_err(|e| format!("{}: stdin: {e}", what()))?;
    let out = out.map_err(|e| format!("{}: {e}", what()))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(format!(
            "{}: exit {:?}: {}",
            what(),
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

pub(super) fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    git_bytes(dir, args, None, &[]).map(|b| String::from_utf8_lossy(&b).trim().to_owned())
}

/// The repo top level of `dir`; `None` = not in a git work tree.
pub(super) fn toplevel(dir: &Path) -> Option<PathBuf> {
    git(dir, &["rev-parse", "--show-toplevel"])
        .ok() // silent-ok: not a repo = the per-command diff is off; the caller logs it once
        .filter(|t| !t.is_empty())
        .map(PathBuf::from)
}

/// One dirty path as `git status --porcelain=v2` shows it, plus its raw worktree blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entry {
    xy: String,
    /// Index mode and blob (`000000` = no index entry).
    mi: String,
    hi: String,
    /// `hash-object -w --no-filters` of the file; `None` = absent on disk.
    wt: Option<String>,
}

/// Method C: HEAD, its branch ref and every dirty path (tracked or untracked).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Snap {
    pub head: String,
    pub branch: String,
    /// The branch the child works on: `branch`, or while a stopped rebase detached HEAD the
    /// branch it rewrites (`rebase-merge|rebase-apply/head-name`); "" = none.
    pub own_ref: String,
    /// `MERGE_HEAD` commit; "" = no merge in progress.
    pub merge_head: String,
    entries: BTreeMap<String, Entry>,
    /// Roots (`dir/`) of linked worktrees nested in this tree: another checkout, never judged.
    nested: Vec<String>,
}

impl Snap {
    pub fn files(&self) -> usize {
        self.entries.len()
    }
}

pub(super) fn snapshot(root: &Path) -> Result<Snap, String> {
    let raw = git_bytes(
        root,
        &["status", "--porcelain=v2", "-z", "--untracked-files=all"],
        None,
        &[],
    )?;
    let text = String::from_utf8_lossy(&raw);
    let mut records = text.split('\0').filter(|r| !r.is_empty());
    let mut entries = BTreeMap::new();
    let entry = |xy: &str, mi: &str, hi: &str| Entry {
        xy: xy.to_owned(),
        mi: mi.to_owned(),
        hi: hi.to_owned(),
        wt: None,
    };
    while let Some(r) = records.next() {
        let f: Vec<&str> = match r.as_bytes().first() {
            Some(b'1') => r.splitn(9, ' ').collect(),
            Some(b'2') => r.splitn(10, ' ').collect(),
            Some(b'u') => r.splitn(11, ' ').collect(),
            Some(b'?') => vec!["?", "??", r.get(2..).unwrap_or("")], // silent-ok: `? ` always has a path
            _ => continue,
        };
        match f[0] {
            "1" if f.len() == 9 => {
                entries.insert(f[8].to_owned(), entry(f[1], f[4], f[7]));
            }
            "2" if f.len() == 10 => {
                entries.insert(f[9].to_owned(), entry(f[1], f[4], f[7]));
                if let Some(orig) = records.next() {
                    entries.insert(orig.to_owned(), entry("orig", "000000", ""));
                }
            }
            "u" if f.len() == 11 => {
                entries.insert(f[10].to_owned(), entry(f[1], "unmerged", ""));
            }
            "?" => {
                entries.insert(f[2].to_owned(), entry("??", "000000", ""));
            }
            _ => {}
        }
    }
    // A nested linked worktree (an untracked `dir/` holding a `.git` file that `worktree list`
    // names: a forged `.git` file hides nothing) is another checkout.
    let candidates: Vec<String> = entries
        .iter()
        .filter(|(p, e)| e.xy == "??" && p.ends_with('/') && root.join(p).join(".git").is_file())
        .map(|(p, _)| p.clone())
        .collect();
    let nested = if candidates.is_empty() {
        Vec::new()
    } else {
        linked_worktrees(root, candidates)?
    };
    entries.retain(|p, _| !under(&nested, p));
    let on_disk: Vec<String> = entries
        .keys()
        .filter(|p| root.join(p).is_file())
        .cloned()
        .collect();
    if !on_disk.is_empty() {
        let list: String = on_disk.iter().map(|p| format!("{p}\n")).collect();
        let out = git_bytes(
            root,
            &["hash-object", "-w", "--no-filters", "--stdin-paths"],
            Some(list.as_bytes()),
            &[],
        )?;
        let hashes = String::from_utf8_lossy(&out);
        for (path, hash) in on_disk.iter().zip(hashes.lines()) {
            if let Some(e) = entries.get_mut(path) {
                e.wt = Some(hash.trim().to_owned());
            }
        }
    }
    let branch = git(root, &["symbolic-ref", "-q", "HEAD"]).unwrap_or_default(); // silent-ok: detached HEAD = no branch
    let own_ref = if branch.is_empty() {
        rebase_head_name(root)
    } else {
        branch.clone()
    };
    Ok(Snap {
        merge_head: commit_of(root, "MERGE_HEAD").unwrap_or_default(), // silent-ok: no merge in progress
        head: git(root, &["rev-parse", "-q", "--verify", "HEAD"]).unwrap_or_default(), // silent-ok: unborn HEAD = no commit yet
        branch,
        own_ref,
        entries,
        nested,
    })
}

/// The `candidates` (`dir/` under `root`) that `git worktree list` names as linked worktrees.
fn linked_worktrees(root: &Path, candidates: Vec<String>) -> Result<Vec<String>, String> {
    let out = git(root, &["worktree", "list", "--porcelain"])?;
    let listed: BTreeSet<PathBuf> = out
        .lines()
        .filter_map(|l| l.trim().strip_prefix("worktree "))
        .filter_map(|p| std::fs::canonicalize(p).ok()) // silent-ok: a pruned entry names no dir here
        .collect();
    Ok(candidates
        .into_iter()
        .filter(|c| std::fs::canonicalize(root.join(c)).is_ok_and(|p| listed.contains(&p))) // silent-ok: unreadable = judged as before
        .collect())
}

/// True when `path` is one of `roots` (`dir/`) or under one.
fn under(roots: &[String], path: &str) -> bool {
    roots.iter().any(|r| path.starts_with(r.as_str()))
}

/// The branch a stopped rebase rewrites (`head-name` of `rebase-merge/` or `rebase-apply/`);
/// "" = no rebase in progress, or it rewrites a detached HEAD.
fn rebase_head_name(root: &Path) -> String {
    for dir in ["rebase-merge", "rebase-apply"] {
        let rel = git(
            root,
            &["rev-parse", "--git-path", &format!("{dir}/head-name")],
        )
        .unwrap_or_default(); // silent-ok: no git path = no rebase state
        let text = std::fs::read_to_string(root.join(rel)).unwrap_or_default(); // silent-ok: absent = no rebase of this kind
        if text.trim().starts_with("refs/heads/") {
            return text.trim().to_owned();
        }
    }
    String::new()
}

/// Paths changed between two commits (`diff-tree -r --name-only`); empty when either is unknown.
pub(super) fn tree_diff(root: &Path, a: &str, b: &str) -> Result<BTreeSet<String>, String> {
    if a.is_empty() || b.is_empty() || a == b {
        return Ok(BTreeSet::new());
    }
    let out = git_bytes(
        root,
        &["diff-tree", "-r", "--name-only", "-z", a, b],
        None,
        &[],
    )?;
    Ok(String::from_utf8_lossy(&out)
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Every path whose status, index blob or worktree blob differs, plus what HEAD's move changed.
pub(super) fn changed(root: &Path, pre: &Snap, post: &Snap) -> Result<BTreeSet<String>, String> {
    let mut out: BTreeSet<String> = pre
        .entries
        .keys()
        .chain(post.entries.keys())
        .filter(|p| pre.entries.get(*p) != post.entries.get(*p))
        .cloned()
        .collect();
    out.extend(tree_diff(root, &pre.head, &post.head)?);
    out.retain(|p| !under(&pre.nested, p) && !under(&post.nested, p));
    Ok(out)
}

/// Method A: the tree of the whole worktree through a temp copy of the index (real one untouched).
pub(super) fn worktree_tree(root: &Path) -> Result<String, String> {
    let index = git(root, &["rev-parse", "--git-path", "index"])?;
    let index = root.join(index);
    let tmp = std::env::temp_dir().join(format!(
        "saengharness-shell-guard-index-{}-{}",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    if index.exists() {
        std::fs::copy(&index, &tmp).map_err(|e| format!("copy index: {e}"))?;
    }
    let env = [("GIT_INDEX_FILE", tmp.as_path())];
    let tree = git_bytes(root, &["add", "-A"], None, &env)
        .and_then(|_| git_bytes(root, &["write-tree"], None, &env))
        .map(|t| String::from_utf8_lossy(&t).trim().to_owned());
    let _ = std::fs::remove_file(&tmp); // silent-ok: best-effort temp index cleanup
    tree
}

/// `diff-tree -r` (raw) of two worktree trees: the changed paths. A gitlink (`160000`, what
/// `add -A` makes of a nested worktree) appearing, vanishing or moving is not a change.
pub(super) fn tree_changes(root: &Path, a: &str, b: &str) -> Result<BTreeSet<String>, String> {
    if a == b {
        return Ok(BTreeSet::new());
    }
    let out = git_bytes(root, &["diff-tree", "-r", "-z", a, b], None, &[])?;
    let text = String::from_utf8_lossy(&out);
    let mut parts = text.split('\0').filter(|p| !p.is_empty());
    let mut paths = BTreeSet::new();
    while let Some(meta) = parts.next() {
        // `:<mode a> <mode b> <blob a> <blob b> <status>`
        let f: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        let status = f.get(4).copied().unwrap_or(""); // silent-ok: a short line names one path
        let names = if status.starts_with(['R', 'C']) { 2 } else { 1 };
        let gitlink = f.iter().take(2).all(|m| matches!(*m, "160000" | "000000"));
        for _ in 0..names {
            paths.extend(parts.next().filter(|_| !gitlink).map(str::to_owned));
        }
    }
    Ok(paths)
}

/// The state a layer-4 check judged: the post-call snapshot or the turn-end worktree tree.
pub(super) enum Judged<'a> {
    Call(&'a Snap),
    Tree(&'a str),
}

/// Restore compare-and-swap: the paths of `paths` whose content changed since `judged` (another
/// process wrote them after the check); a restore never overwrites them.
pub(super) fn changed_since(
    root: &Path,
    judged: &Judged,
    paths: &[String],
) -> Result<BTreeSet<String>, String> {
    let now = match judged {
        Judged::Call(post) => changed(root, post, &snapshot(root)?)?,
        Judged::Tree(tree) => tree_changes(root, tree, &worktree_tree(root)?)?,
    };
    Ok(paths.iter().filter(|p| now.contains(*p)).cloned().collect())
}

fn with_retry(what: &str, mut op: impl FnMut() -> std::io::Result<()>) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 0..LOCK_TRIES {
        if attempt > 0 {
            std::thread::sleep(LOCK_WAIT);
        }
        let result = if FAIL_WRITES.get() {
            Err(std::io::Error::other("test seam: file locked"))
        } else {
            op()
        };
        match result {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && what.starts_with("remove") => {
                return Ok(());
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(format!("{what}: {last} ({LOCK_TRIES} tries)"))
}

/// Puts `path`'s worktree file and real index entry back to `pre`.
fn restore_path(root: &Path, pre: &Snap, path: &str) -> Result<(), String> {
    let file = root.join(path);
    let entry = pre.entries.get(path);
    let content = match entry {
        Some(e) => match &e.wt {
            Some(blob) => Some(git_bytes(root, &["cat-file", "blob", blob], None, &[])?),
            None => None,
        },
        // Clean before: HEAD's file (smudged as checkout would), or absent when HEAD lacks it.
        None if pre.head.is_empty() => None,
        None => git_bytes(
            root,
            &["cat-file", "--filters", &format!("{}:{path}", pre.head)],
            None,
            &[],
        )
        .ok(), // silent-ok: not in HEAD = the path was absent before
    };
    match content {
        Some(bytes) => with_retry(&format!("write {path}"), || {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&file, &bytes)
        })?,
        None => with_retry(&format!("remove {path}"), || std::fs::remove_file(&file))?,
    }
    let index = match entry {
        Some(e) if e.mi == "unmerged" => return Ok(()), // ponytail: conflict stages not restored
        Some(e) if e.mi != "000000" && !e.hi.is_empty() => Some((e.mi.clone(), e.hi.clone())),
        Some(_) => None,
        None if pre.head.is_empty() => None,
        None => {
            let line = git(root, &["ls-tree", &pre.head, "--", path])?;
            line.split_once('\t').and_then(|(meta, _)| {
                let f: Vec<&str> = meta.split_whitespace().collect();
                (f.len() == 3).then(|| (f[0].to_owned(), f[2].to_owned()))
            })
        }
    };
    match index {
        Some((mode, blob)) => git(
            root,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("{mode},{blob},{path}"),
            ],
        )?,
        None => git(root, &["update-index", "--force-remove", "--", path])?,
    };
    Ok(())
}

/// Every path back to `pre`, then a third snapshot proves none of them still differs.
pub(super) fn restore(root: &Path, pre: &Snap, paths: &[String]) -> Result<(), String> {
    let mut failed = Vec::new();
    for path in paths {
        if let Err(e) = restore_path(root, pre, path) {
            failed.push(e);
        }
    }
    if !failed.is_empty() {
        return Err(failed.join("; "));
    }
    let after = snapshot(root)?;
    let left: Vec<&String> = paths
        .iter()
        .filter(|p| pre.entries.get(*p) != after.entries.get(*p))
        .collect();
    if !left.is_empty() {
        return Err(format!("verify: still changed {left:?}"));
    }
    Ok(())
}

/// The paths of `paths` whose presence on disk differs from `pre` (absent before = no worktree
/// blob in its entry, or no entry and not in HEAD). A direct `symlink_metadata`: `NotFound` =
/// absent; `Ok` or any other error (a delete-pending file) = present.
pub(super) fn presence_mismatch(
    root: &Path,
    pre: &Snap,
    paths: &[String],
) -> Result<Vec<String>, String> {
    let mut left = Vec::new();
    for path in paths {
        let before = match pre.entries.get(path) {
            Some(e) => e.wt.is_some(),
            None if pre.head.is_empty() => false,
            None => blob_at(root, &pre.head, path)?.is_some(),
        };
        let now = !matches!(
            std::fs::symlink_metadata(root.join(path)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound
        );
        if before != now {
            left.push(path.clone());
        }
    }
    Ok(left)
}

/// `path` did not exist before the call and is not in HEAD: an untracked new file (in a shared
/// tree another agent may own it). Same "absent before" test as [`presence_mismatch`].
pub(super) fn new_untracked(root: &Path, pre: &Snap, path: &str) -> Result<bool, String> {
    if pre.entries.get(path).is_some_and(|e| e.wt.is_some()) {
        return Ok(false);
    }
    Ok(pre.head.is_empty() || blob_at(root, &pre.head, path)?.is_none())
}

/// The blob id of `path` in `rev`; `None` = absent there (or not a blob).
fn blob_at(root: &Path, rev: &str, path: &str) -> Result<Option<String>, String> {
    let out = git(root, &["ls-tree", rev, "--", path])?;
    Ok(out.split_once('\t').and_then(|(meta, _)| {
        let f: Vec<&str> = meta.split_whitespace().collect();
        (f.len() == 3 && f[1] == "blob").then(|| f[2].to_owned())
    }))
}

/// `<ref>^{commit}` as a commit id; `None` = not a commit (a flag value, a path, ...).
fn commit_of(root: &Path, name: &str) -> Option<String> {
    git(
        root,
        &["rev-parse", "--verify", "-q", &format!("{name}^{{commit}}")],
    )
    .ok() // silent-ok: not a ref = not a target
    .filter(|c| !c.is_empty())
}

/// The refs a `git merge|rebase|reset` in `command` names: the first positional, plus the
/// `--onto` value. Commands are split on `; & | newline`; a hidden `git` (`$g merge x`) is not seen.
fn named_refs(command: &str) -> Vec<String> {
    const VALUE_FLAGS: [&str; 8] = [
        "-c",
        "-C",
        "-s",
        "-X",
        "-m",
        "--strategy",
        "--strategy-option",
        "--exec",
    ];
    let mut refs = Vec::new();
    for segment in command.split([';', '&', '|', '\n']) {
        let mut words = segment.split_whitespace();
        if !words.any(|w| w == "git" || w.ends_with("/git")) {
            continue;
        }
        let mut sub = None;
        let mut positional_taken = false;
        while let Some(w) = words.next() {
            if w == "--onto" {
                refs.extend(words.next().map(str::to_owned));
            } else if let Some(v) = w.strip_prefix("--onto=") {
                refs.push(v.to_owned());
            } else if VALUE_FLAGS.contains(&w) {
                words.next();
            } else if w.starts_with('-') {
            } else if sub.is_none() {
                sub = Some(w);
                if !matches!(w, "merge" | "rebase" | "reset") {
                    break;
                }
            } else if !positional_taken {
                positional_taken = true;
                refs.push(w.to_owned());
            }
        }
    }
    refs
}

/// Target commits of a child's merge/rebase/reset (design child-git-own-branch D2): `MERGE_HEAD`,
/// the rebase `onto`, and, when `moved` or a state exists, the refs `command` names.
/// `Err` = a probe failed (the caller judges as before).
pub(super) fn targets(root: &Path, command: &str, moved: bool) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    out.extend(commit_of(root, "MERGE_HEAD"));
    for dir in ["rebase-merge", "rebase-apply"] {
        let rel = git(root, &["rev-parse", "--git-path", &format!("{dir}/onto")])?;
        let file = root.join(rel);
        if file.is_file() {
            let text = std::fs::read_to_string(&file)
                .map_err(|e| format!("read {}: {e}", file.display()))?;
            out.extend(commit_of(root, text.trim()));
        }
    }
    if moved || !out.is_empty() {
        out.extend(
            named_refs(command)
                .iter()
                .filter_map(|r| commit_of(root, r)),
        );
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// True when `path`'s post content equals its content in some target (blob ids), or it is absent
/// both in the worktree and in a target: the change was brought in, not authored.
pub(super) fn brought_in(
    root: &Path,
    post: &Snap,
    targets: &[String],
    path: &str,
) -> Result<bool, String> {
    let now = match post.entries.get(path) {
        Some(e) => e.wt.clone(),
        None => blob_at(root, &post.head, path)?, // clean: HEAD's blob
    };
    for t in targets {
        if blob_at(root, t, path)? == now {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Every ref a child must not move: `refs/heads`, `refs/remotes`, `refs/replace`, name to object
/// id (never stash or tags).
pub(super) type Refs = BTreeMap<String, String>;

pub(super) fn refs(root: &Path) -> Result<Refs, String> {
    let out = git(
        root,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/heads",
            "refs/remotes",
            "refs/replace",
        ],
    )?;
    Ok(out
        .lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(name, sha)| (name.to_owned(), sha.to_owned()))
        .collect())
}

/// Tips a target must descend from to count as reviewed: branch tips except `own` (a replace ref
/// is never a tip).
pub(super) fn trusted_tips(refs: &Refs, own: &str) -> Vec<String> {
    refs.iter()
        .filter(|(name, _)| !name.starts_with("refs/replace/") && name.as_str() != own)
        .map(|(_, sha)| sha.clone())
        .collect()
}

/// Refs added, changed or deleted between `pre` and `post`, except `own` (the child's own branch).
pub(super) fn ref_changes(pre: &Refs, post: &Refs, own: &str) -> Vec<String> {
    pre.keys()
        .chain(post.keys())
        .filter(|n| n.as_str() != own && pre.get(*n) != post.get(*n))
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Branches checked out in the repo's other worktrees (`worktree list --porcelain` `branch`
/// lines, full ref names), the worktree at `root` and the main worktree (the first entry: the
/// owner's checkout) excluded.
pub(super) fn other_worktree_branches(root: &Path) -> Result<BTreeSet<String>, String> {
    let out = git(root, &["worktree", "list", "--porcelain"])?;
    let mut own = false;
    let mut first = true;
    let mut set = BTreeSet::new();
    for line in out.lines().map(str::trim) {
        if let Some(path) = line.strip_prefix("worktree ") {
            own = std::mem::take(&mut first) || Path::new(path) == root;
        } else if let Some(branch) = line.strip_prefix("branch ").filter(|_| !own) {
            set.insert(branch.to_owned());
        }
    }
    Ok(set)
}

/// Puts `names` back to `pre` (`update-ref <ref> <old>`, `-d` for an added ref), then verifies.
pub(super) fn restore_refs(root: &Path, pre: &Refs, names: &[String]) -> Result<(), String> {
    let mut failed = Vec::new();
    for name in names {
        let result = match pre.get(name) {
            Some(old) => git(root, &["update-ref", name, old]),
            None => git(root, &["update-ref", "-d", name]),
        };
        if let Err(e) = result {
            failed.push(e);
        }
    }
    if !failed.is_empty() {
        return Err(failed.join("; "));
    }
    let after = refs(root)?;
    let left: Vec<&String> = names
        .iter()
        .filter(|n| pre.get(*n) != after.get(*n))
        .collect();
    if left.is_empty() {
        Ok(())
    } else {
        Err(format!("verify: refs still changed {left:?}"))
    }
}

/// True when `target` is an ancestor of (or equal to) one of the `tips`.
pub(super) fn is_trusted(root: &Path, target: &str, tips: &[String]) -> bool {
    tips.iter().any(|tip| {
        git_bytes(
            root,
            &["merge-base", "--is-ancestor", target, tip],
            None,
            &[],
        )
        .is_ok() // silent-ok: exit 1 = not an ancestor
    })
}

/// A refused merge leaves `MERGE_HEAD` and a staged index behind: `git merge --abort` returns
/// index and worktree to the pre-merge HEAD. No-op when `pre` already had a merge going or none
/// is in progress now. `true` = a merge was aborted.
pub(super) fn abort_new_merge(root: &Path, pre: &Snap) -> Result<bool, String> {
    if !pre.merge_head.is_empty() || commit_of(root, "MERGE_HEAD").is_none() {
        return Ok(false);
    }
    git(root, &["merge", "--abort"]).map(|_| true)
}

/// True when `command` is one plain `git [-c user.*=..] rebase <ref>` (no other flag, no shell
/// syntax), HEAD is on a non-main branch and `<ref>` is a commit trusted by `tips` (the
/// orchestrator's own-branch rebase onto origin/main or another reviewed tip).
pub(super) fn own_rebase_trusted(root: &Path, command: &str, tips: &[String]) -> bool {
    if command.contains([';', '&', '|', '\n', '$', '`', '<', '>', '(', ')', '"', '\'']) {
        return false;
    }
    let mut words = command.split_whitespace();
    if words.next() != Some("git") {
        return false;
    }
    let mut word = words.next();
    while word == Some("-c") {
        match words.next() {
            Some(kv) if kv.starts_with("user.name=") || kv.starts_with("user.email=") => {}
            _ => return false,
        }
        word = words.next();
    }
    let (Some("rebase"), Some(target), None) = (word, words.next(), words.next()) else {
        return false;
    };
    if target.starts_with('-') {
        return false;
    }
    let on_branch = git(root, &["symbolic-ref", "-q", "HEAD"]).unwrap_or_default(); // silent-ok: detached = not an own branch
    if on_branch.is_empty() || is_main(&on_branch) {
        return false;
    }
    commit_of(root, target).is_some_and(|c| is_trusted(root, &c, tips))
}

/// MM.7: the remote-tracking ref `refs/remotes/<r>/<main|master>` that proves local `name`
/// (`main`/`master`) was fast-forwarded to a pushed tip: `post[name]` equals it, `pre[name]`
/// exists and is an ancestor of `post[name]` (one git call), and `remote_ok(remote)` holds (the
/// caller's rule for how that ref may have moved). `None` = no evidence.
pub(super) fn main_pushed(
    root: &Path,
    name: &str,
    pre: &Refs,
    post: &Refs,
    remote_ok: impl Fn(&str) -> bool,
) -> Option<String> {
    let short = name.strip_prefix("refs/heads/").filter(|_| is_main(name))?;
    let (old, new) = (pre.get(name)?, post.get(name)?);
    let remotes = post.iter().filter(|(r, sha)| {
        *sha == new
            && r.strip_prefix("refs/remotes/")
                .and_then(|x| x.split_once('/'))
                .is_some_and(|(_, b)| b == short)
    });
    let remote = remotes.map(|(r, _)| r).find(|r| remote_ok(r))?;
    (old != new && is_trusted(root, old, std::slice::from_ref(new))).then(|| remote.clone())
}

/// The subject of `name`'s newest reflog entry (`git reflog -1 --format=%gs`); `None` = no entry
/// or git failed (the failure is not an error: the subject only annotates a refusal).
pub(super) fn reflog_subject(root: &Path, name: &str) -> Option<String> {
    git(root, &["reflog", "-1", "--format=%gs", name])
        .ok()
        .filter(|s| !s.is_empty())
}

/// `refs/heads/main|master`.
pub(super) fn is_main(branch: &str) -> bool {
    matches!(branch, "refs/heads/main" | "refs/heads/master")
}

/// The HEAD guard's move: the branch back to `pre.head` (compare-and-swap against `post.head`),
/// or HEAD itself back to `pre`'s branch when the command switched branches.
pub(super) fn move_head_back(root: &Path, pre: &Snap, post: &Snap) -> Result<(), String> {
    if pre.head.is_empty() || is_main(&pre.branch) || is_main(&post.branch) {
        return Err(format!(
            "HEAD guard: never moves main/master or an unborn branch (pre {} post {})",
            pre.branch, post.branch
        ));
    }
    if pre.branch == post.branch && !pre.branch.is_empty() {
        git(
            root,
            &[
                "update-ref",
                "-m",
                "policy: HEAD guard",
                &pre.branch,
                &pre.head,
                &post.head,
            ],
        )?;
    } else if !pre.branch.is_empty() {
        git(root, &["symbolic-ref", "HEAD", &pre.branch])?;
    } else {
        git(root, &["update-ref", "--no-deref", "HEAD", &pre.head])?;
    }
    Ok(())
}
