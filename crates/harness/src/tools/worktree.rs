//! Sub-agent worktree guard (owner 2026-11-16, gate A; docs/harness.md#sub-agents). A sub-agent
//! that edits the parent's working tree (the main checkout on `main`) instead of its own branch
//! breaks the branch rule before any hook can see it: the edit sits uncommitted in the owner's
//! tree. So the `agent` tool refuses such a spawn and names the fix, and a child carries its
//! parent's tree in [`PARENT_TREE_ENV`] so its edit tools refuse that tree whatever path it
//! types. No switch: the owner wants a hard rule. Everything fails open on git trouble (no git,
//! no repo): a dir that is no work tree has no branches to protect.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};
use serde_json::json;

use super::log;
use crate::log::Level;

/// Env the `agent` tool sets on a child whose parent runs in a git work tree: the parent's
/// toplevel (canonical). The child's `write_file`, `str_replace` and a terminal `cwd` inside it
/// are refused ([`inside`]).
pub const PARENT_TREE_ENV: &str = "SAENGHARNESS_AGENT_PARENT_TREE";
/// Tool result marker of a refused write into the parent's tree.
pub const BLOCKED_PARENT_TREE: &str = "[BLOCKED_PARENT_TREE]";
/// Branches a sub-agent never works on: the integration branches the owner reads.
pub const PROTECTED_BRANCHES: &[&str] = &["main", "master"];

/// What git says about a dir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// `git rev-parse --show-toplevel`, canonical.
    pub toplevel: PathBuf,
    /// `git rev-parse --git-common-dir`, canonical: the same for every worktree of one repo.
    pub common_dir: PathBuf,
    /// `git branch --show-current`; `None` on a detached HEAD.
    pub branch: Option<String>,
}

/// The `agent` tool's decision for a child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Spawn with `cwd`; `branch` is what the child works on (`None` outside a repo);
    /// `parent_tree` goes to the child's env when the parent runs in a work tree.
    Allowed {
        cwd: PathBuf,
        branch: Option<String>,
        parent_tree: Option<PathBuf>,
    },
    /// The owner-facing reason, with the fix.
    Refused(String),
}

/// `git <args>` in `dir`: trimmed stdout on exit 0, else `None` (not a repo, no git). Like
/// `prompt::run_git`: a failure means no git facts, and no facts means no guard.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let spec = SpawnSpec {
        program: &Program::Git,
        inputs: &ProgramInputs::default(),
        args: args.iter().map(Into::into).collect(),
        cwd: Some(dir.to_path_buf()),
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let out = std_command(&spec)
        .ok()? // silent-ok: no git on this machine = nothing to guard (std_command warned)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?; // silent-ok: a dir git cannot run in has no facts
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// A canonical path, or the path itself when the filesystem cannot answer (not on disk).
fn canonical(path: &Path) -> PathBuf {
    match path.canonicalize() {
        Ok(c) => c,
        Err(_) => path.to_path_buf(), // silent-ok: a path not on disk keeps its lexical form
    }
}

/// The git facts of `dir`: `None` when it is no work tree (or does not exist, or git is missing).
pub fn facts(dir: &Path) -> Option<Facts> {
    if !dir.is_dir() {
        return None;
    }
    let toplevel = git(dir, &["rev-parse", "--show-toplevel"])?;
    if toplevel.is_empty() {
        // Inside `.git` itself: no work tree.
        return None;
    }
    let common = git(dir, &["rev-parse", "--git-common-dir"])?;
    let branch = git(dir, &["branch", "--show-current"])?;
    Some(Facts {
        toplevel: canonical(Path::new(&toplevel)),
        common_dir: canonical(&dir.join(common)),
        branch: (!branch.is_empty()).then_some(branch),
    })
}

/// `path` is `tree` or under it (both compared canonically where the path exists; a path not yet
/// on disk is compared through its first existing ancestor).
pub fn inside(tree: &Path, path: &Path) -> bool {
    let tree = canonical(tree);
    let mut probe = path.to_path_buf();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    // Peel missing components until something exists (a root always does).
    while !probe.exists() && probe.file_name().is_some() {
        rest.push(probe.file_name().unwrap_or_default().to_owned()); // silent-ok: checked above
        probe.pop();
    }
    let mut full = canonical(&probe);
    for name in rest.iter().rev() {
        full.push(name);
    }
    full.starts_with(&tree)
}

/// The owner-facing refusal when a parent in a work tree spawns a child without a `cwd`.
/// The worktree-mode text; in place a bare editing child is allowed ([`check_child_cwd`]), so the
/// in-place variant is [`in_place_refusal`].
fn bare_refusal(parent: &Facts) -> String {
    let branch = parent
        .branch
        .clone()
        .unwrap_or_else(|| "(detached)".to_owned());
    format!(
        "Refused: a sub-agent that edits files must work in its own worktree on its own branch, never in this working tree (branch `{branch}`, {tree}). Fix: call `agent` again with `cwd: \"new\"` (the harness makes the worktree and its branch from this tree's HEAD), or with `cwd: \"<dir>\"` of an existing worktree of this repo on its own branch; when its work is done, review its diff and merge the branch yourself. A child that only reads or reviews (investigator, reviewer) needs no worktree: pass `read_only: true` and it gets no edit tools.",
        tree = parent.toplevel.display()
    )
}

/// The verdict for a child of a parent running in `parent_cwd`: `child_cwd` is the call's `cwd`
/// (none = the parent's), `read_only` the call's flag. A refusal ends in `[guard: worktree]`.
pub fn check_child_cwd(parent_cwd: &Path, child_cwd: Option<&Path>, read_only: bool) -> Verdict {
    // In-place workspace (design thread-settings P6): an editing child works in this tree, no
    // worktree; any `cwd` is refused. A read-only child keeps the rules below.
    if crate::shell_guard::in_place() && !read_only {
        let parent = facts(parent_cwd);
        return match child_cwd {
            None => Verdict::Allowed {
                cwd: parent_cwd.to_path_buf(),
                branch: parent.and_then(|p| p.branch),
                parent_tree: None,
            },
            Some(c) => Verdict::Refused(in_place_refusal(&c.display().to_string())),
        };
    }
    match child_verdict(parent_cwd, child_cwd, read_only) {
        Verdict::Refused(reason) => Verdict::Refused(tagged(&reason)),
        allowed => allowed,
    }
}

fn child_verdict(parent_cwd: &Path, child_cwd: Option<&Path>, read_only: bool) -> Verdict {
    let Some(parent) = facts(parent_cwd) else {
        // Not a git work tree: no branch to protect, the child runs where it is told.
        return Verdict::Allowed {
            cwd: child_cwd.unwrap_or(parent_cwd).to_path_buf(),
            branch: None,
            parent_tree: None,
        };
    };
    let Some(child_cwd) = child_cwd else {
        if read_only {
            return Verdict::Allowed {
                cwd: parent_cwd.to_path_buf(),
                branch: parent.branch.clone(),
                parent_tree: Some(parent.toplevel),
            };
        }
        return Verdict::Refused(bare_refusal(&parent));
    };
    if !child_cwd.is_dir() {
        return Verdict::Refused(format!(
            "Refused: cwd {} does not exist. Fix: `cwd: \"new\"` (the harness makes the worktree and its branch from this tree's HEAD), or an existing worktree of this repo on its own branch.",
            child_cwd.display()
        ));
    }
    let Some(child) = facts(child_cwd) else {
        return Verdict::Refused(format!(
            "Refused: cwd {} is not a git working tree of this repo. A sub-agent of a repo turn works in a worktree of the same repo. Fix: `cwd: \"new\"` (the harness makes the worktree and its branch from this tree's HEAD).",
            child_cwd.display()
        ));
    };
    if child.common_dir != parent.common_dir {
        return Verdict::Refused(format!(
            "Refused: cwd {} belongs to another repo ({}), not this one ({}). Fix: `cwd: \"new\"` (the harness makes a worktree of this repo and its branch from this tree's HEAD), or an existing worktree of this repo on its own branch.",
            child_cwd.display(),
            child.common_dir.display(),
            parent.common_dir.display()
        ));
    }
    if child.toplevel == parent.toplevel && !read_only {
        return Verdict::Refused(format!(
            "Refused: cwd {} is the same working tree the parent works in (branch `{}`). The child must have its own worktree on its own branch. Fix: `cwd: \"new\"` (the harness makes the worktree and its branch from this tree's HEAD); or `read_only: true` for a child that only reads.",
            child_cwd.display(),
            parent.branch.as_deref().unwrap_or("(detached)")
        ));
    }
    if !read_only {
        match child.branch.as_deref() {
            None => {
                return Verdict::Refused(format!(
                    "Refused: cwd {} has a detached HEAD; a sub-agent works on a named work branch. Fix: `cwd: \"new\"` (the harness makes a worktree and its branch from this tree's HEAD), or a worktree of this repo on its own branch.",
                    child_cwd.display()
                ));
            }
            Some(b) if PROTECTED_BRANCHES.contains(&b) => {
                return Verdict::Refused(format!(
                    "Refused: cwd {} is on `{b}`; a sub-agent never edits on `{b}`. Fix: `cwd: \"new\"` (the harness makes a worktree and its branch from this tree's HEAD), or a worktree of this repo on its own work branch.",
                    child_cwd.display()
                ));
            }
            Some(_) => {}
        }
    }
    Verdict::Allowed {
        cwd: child_cwd.to_path_buf(),
        branch: child.branch,
        parent_tree: Some(parent.toplevel),
    }
}

/// The `cwd` value that asks the harness to make the child's worktree ([`new_worktree`]).
pub const NEW_CWD: &str = "new";

/// The first `YYYY-MM-DD-HHMMSS` name from `start` on, adding one second at a time, whose dir
/// under `root` does not exist and whose branch `taken` does not report (two children started in
/// the same second get distinct names; only this format passes `check-branch`).
pub fn next_free_name(
    root: &Path,
    start: chrono::NaiveDateTime,
    taken: impl Fn(&str) -> bool,
) -> String {
    let mut at = start;
    loop {
        let name = at.format("%Y-%m-%d-%H%M%S").to_string();
        if !root.join(&name).exists() && !taken(&name) {
            return name;
        }
        at += chrono::Duration::seconds(1);
    }
}

/// Max `worktree add` attempts when another thread takes the picked name in between.
const ADD_ATTEMPTS: u32 = 5;

/// [`next_free_name`] then `add(name)`; an `already exists` failure (a concurrent spawn took the
/// name after the check) retries with the next free name strictly after it, `ADD_ATTEMPTS` tries
/// in all. `Err((name, error))` = the last failed name and its error.
pub fn add_free_name(
    root: &Path,
    start: chrono::NaiveDateTime,
    taken: impl Fn(&str) -> bool,
    mut add: impl FnMut(&str) -> Result<(), String>,
) -> Result<String, (String, String)> {
    let mut at = start;
    let mut attempt = 1;
    loop {
        let name = next_free_name(root, at, &taken);
        let e = match add(&name) {
            Ok(()) => return Ok(name),
            Err(e) => e,
        };
        let failed = chrono::NaiveDateTime::parse_from_str(&name, "%Y-%m-%d-%H%M%S");
        match failed {
            Ok(t) if e.contains("already exists") && attempt < ADD_ATTEMPTS => {
                attempt += 1;
                log(
                    Level::Info,
                    "agent: worktree name taken, retrying",
                    json!({"op": "worktree.name_retry", "name": name, "attempt": attempt}),
                );
                at = t + chrono::Duration::seconds(1);
            }
            _ => return Err((name, e)),
        }
    }
}

/// D-W2 (docs/designs/worktree-lifecycle.md): `agent {cwd: "new"}`. Runs, from the caller's tree
/// `caller`, `git worktree add <main>-wt/<name> -b <name> HEAD` and returns the new dir. `Err` =
/// the refusal text (untagged): read-only child, not a git tree, or the git error tail.
pub fn new_worktree(agent: &str, caller: &Path, read_only: bool) -> Result<PathBuf, String> {
    if read_only {
        return Err("Refused: a read-only child needs no worktree: drop cwd.".into());
    }
    let not_git = || "Refused: cwd: \"new\" needs a git work tree.".to_owned();
    if facts(caller).is_none() {
        return Err(not_git());
    }
    let main = common::worktree_gc::main_worktree(caller).ok_or_else(not_git)?;
    let root = common::worktree_gc::wt_root(&main);
    let from = git(caller, &["rev-parse", "HEAD"]).unwrap_or_default(); // silent-ok: log detail only
    let opts = common::process::GitOpts {
        scrub_env: true,
        timeout: Some(std::time::Duration::from_secs(60)),
        ..Default::default()
    };
    // Name check then add is not atomic: `add_free_name` retries an `already exists` collision.
    let taken = |b: &str| {
        git(
            caller,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{b}"),
            ],
        )
        .is_some()
    };
    let result = add_free_name(&root, chrono::Local::now().naive_local(), taken, |n| {
        let dir_text = root.join(n).to_string_lossy().into_owned();
        let args = ["worktree", "add", dir_text.as_str(), "-b", n, "HEAD"];
        common::process::git_text(caller, &args, &opts).map(|_| ())
    });
    match result {
        Ok(name) => {
            let dir = root.join(&name);
            let dir_text = dir.to_string_lossy().into_owned();
            log(
                Level::Info,
                "agent: worktree created",
                json!({"op": "worktree.create", "agent": agent, "dir": dir_text, "branch": name, "from": from, "caller": caller.display().to_string()}),
            );
            Ok(dir)
        }
        Err((name, e)) => {
            let dir_text = root.join(&name).to_string_lossy().into_owned();
            let lines: Vec<&str> = e.lines().filter(|l| !l.trim().is_empty()).collect();
            let tail = lines[lines.len().saturating_sub(3)..].join("\n");
            log(
                Level::Error,
                "agent: worktree not created",
                json!({"op": "worktree.create", "agent": agent, "dir": dir_text, "branch": name, "from": from, "caller": caller.display().to_string(), "error": e, "next": "spawn refused"}),
            );
            Err(format!(
                "Refused: `git worktree add {dir_text} -b {name} HEAD` failed: {tail}"
            ))
        }
    }
}

/// Keeps two temp patches of one process apart (parallel spawns seed at once).
static SEED_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

thread_local! {
    /// Test seam ([`seed_failure_for_test`]): the reason [`seed_pending`] fails with instead.
    static SEED_FAILURE: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Test seam: `Some(why)` = every [`seed_pending`] on this thread fails with `why`; `None` = seed
/// for real. A real seed failure is environmental (a locked file, a full disk): the child worktree
/// is a clean checkout of the caller's HEAD, so the patch it applies always matches.
pub fn seed_failure_for_test(why: Option<&str>) {
    SEED_FAILURE.set(why.map(str::to_owned));
}

/// Design main-only-repos D4: a child worktree of a main-only repo starts from the caller's pending
/// changes (`git diff --binary <HEAD tree> <caller snapshot>` applied in the child), so it sees
/// what earlier items merged without any commit. Returns the base tree: the caller snapshot the
/// child's attestation and `merge_branch` diff from. `Err` = the refusal text (the caller
/// [`discard`]s the worktree and refuses the spawn).
pub fn seed_pending(agent: &str, caller: &Path, child: &Path) -> Result<String, String> {
    if let Some(why) = SEED_FAILURE.with(|f| f.borrow().clone()) {
        return Err(why);
    }
    let opts = common::process::GitOpts {
        scrub_env: true,
        timeout: Some(std::time::Duration::from_secs(120)),
        ..Default::default()
    };
    let snap = common::process::snapshot_tree(caller)?;
    let head = common::process::git_text(caller, &["rev-parse", "HEAD^{tree}"], &opts)
        .map_err(|e| format!("git rev-parse HEAD^{{tree}} in {}: {e}", caller.display()))?;
    if head.trim() == snap {
        log(
            Level::Info,
            "agent: main-only seed empty",
            json!({"op": "worktree.seed", "agent": agent, "caller": caller.display().to_string(), "base_tree": snap, "reason": "nothing pending"}),
        );
        return Ok(snap);
    }
    // `--no-renames`: the patch a rename makes is a delete plus an add, as every other main-only
    // tree diff (merge::diff_names, merge::write_patch).
    let diff = common::process::git(
        caller,
        &["diff", "--binary", "--no-renames", head.trim(), &snap],
        &opts,
    )
    .map_err(|e| format!("git diff in {}: {e}", caller.display()))?;
    if diff.exit_code != Some(0) {
        return Err(format!(
            "git diff --binary {} {} in {}: {}",
            head.trim(),
            snap,
            caller.display(),
            diff.stderr.trim()
        ));
    }
    let patch = std::env::temp_dir().join(format!(
        "saengharness-seed-{}-{}.patch",
        std::process::id(),
        SEED_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::write(&patch, &diff.stdout).map_err(|e| format!("write {}: {e}", patch.display()))?;
    let patch_text = patch.to_string_lossy().into_owned();
    let applied =
        common::process::git_text(child, &["apply", "--whitespace=nowarn", &patch_text], &opts);
    let _ = std::fs::remove_file(&patch); // silent-ok: best-effort temp patch cleanup
    applied.map_err(|e| format!("git apply --whitespace=nowarn in {}: {e}", child.display()))?;
    log(
        Level::Info,
        "agent: main-only seed applied",
        json!({"op": "worktree.seed", "agent": agent, "caller": caller.display().to_string(), "child": child.display().to_string(), "base_tree": snap, "bytes": diff.stdout.len()}),
    );
    Ok(snap)
}

/// A half-made worktree whose seed failed: its dir and the branch `git worktree add -b` made for
/// it, which the dir is named after ([`new_worktree`]). Best effort, each step logged on its own.
pub fn discard(agent: &str, caller: &Path, dir: &Path) {
    let opts = common::process::GitOpts {
        scrub_env: true,
        timeout: Some(std::time::Duration::from_secs(60)),
        ..Default::default()
    };
    let text = dir.to_string_lossy().into_owned();
    let branch = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default(); // silent-ok: a dir with no name names no branch, reported below
    if branch.is_empty() {
        log(
            Level::Error,
            "agent: seed worktree not removed",
            json!({"op": "worktree.discard", "agent": agent, "dir": text, "error": "the dir names no branch", "next": "the owner removes the dir and its branch"}),
        );
        return;
    }
    match common::process::git_text(caller, &["worktree", "remove", "--force", &text], &opts) {
        Ok(_) => log(
            Level::Info,
            "agent: seed worktree removed",
            json!({"op": "worktree.discard", "agent": agent, "dir": text, "branch": branch}),
        ),
        Err(error) => log(
            Level::Error,
            "agent: seed worktree not removed",
            json!({"op": "worktree.discard", "agent": agent, "dir": text, "branch": branch, "error": error, "next": "the owner removes the dir"}),
        ),
    }
    match common::process::git_text(caller, &["branch", "-D", &branch], &opts) {
        Ok(_) => log(
            Level::Info,
            "agent: seed branch deleted",
            json!({"op": "worktree.discard", "agent": agent, "branch": branch}),
        ),
        Err(error) => log(
            Level::Error,
            "agent: seed branch not deleted",
            json!({"op": "worktree.discard", "agent": agent, "branch": branch, "error": error, "next": "the owner deletes it"}),
        ),
    }
}

/// The in-place refusal of an editing child's `cwd` (`new` or a dir), tagged `[guard: workspace]`.
pub fn in_place_refusal(cwd: &str) -> String {
    format!(
        "Refused: this thread works in place: an editing sub-agent runs in this working tree, with no worktree and no `cwd` (got `{cwd}`). Fix: call `agent` again without `cwd`; one editing sub-agent runs at a time. {}",
        common::policy::guard_tag(common::policy::GUARD_WORKSPACE)
    )
}

/// `reason` + ` [guard: worktree]` (O.R3: a refusal names the guard its rule is tagged with).
pub fn tagged(reason: &str) -> String {
    format!(
        "{reason} {}",
        common::policy::guard_tag(common::policy::GUARD_WORKTREE)
    )
}

/// The parent's tree from [`PARENT_TREE_ENV`], when this process is such a child.
pub fn parent_tree_from_env() -> Option<PathBuf> {
    std::env::var_os(PARENT_TREE_ENV)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// The refusal for a terminal command with an explicit `cwd` inside the parent's tree, from a
/// child whose own `root` is elsewhere (its worktree). A read-only child runs in the parent's
/// tree by design (`root` inside it): nothing to refuse, it has no edit tools.
pub fn command_cwd_denial(root: &Path, cwd: &Path) -> Option<String> {
    let tree = parent_tree_from_env()?;
    if inside(&tree, root) || !inside(&tree, cwd) {
        return None;
    }
    log(
        Level::Warn,
        "worktree guard: command in the parent tree refused",
        json!({"cwd": cwd.display().to_string(), "parent_tree": tree.display().to_string()}),
    );
    Some(tagged(&format!(
        "{BLOCKED_PARENT_TREE} cwd {} is in the parent agent's working tree ({}). Run commands in your own worktree (your cwd); report to the parent what you could not do.",
        cwd.display(),
        tree.display()
    )))
}

/// The refusal a child's edit tool returns for `path` inside its parent's tree, or `None`.
/// A path inside the child's own `root` is always allowed (a worktree nested in the parent tree).
pub fn parent_tree_denial(root: &Path, path: &Path) -> Option<String> {
    let tree = parent_tree_from_env()?;
    if !inside(&tree, path) || inside(root, path) {
        return None;
    }
    log(
        Level::Warn,
        "worktree guard: write into the parent tree refused",
        json!({"path": path.display().to_string(), "parent_tree": tree.display().to_string()}),
    );
    Some(tagged(&format!(
        "{BLOCKED_PARENT_TREE} {} is in the parent agent's working tree ({}). Edit only in your own worktree (your cwd); report to the parent what you could not do.",
        path.display(),
        tree.display()
    )))
}
