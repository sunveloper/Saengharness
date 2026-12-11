//! The git calls `!work` makes in `AZDO_REPO_PATH`: fixed argv, 120 s timeout. The auto loop
//! commits, pushes the card branch, merges it into the base branch and pushes that. The diff
//! reads untracked files through a throwaway index so the real one stays untouched.

use common::process::GitOpts;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const GIT_TIMEOUT: Duration = Duration::from_secs(120);

/// `git <args>` in `dir`: trimmed-right stdout on exit 0, else Err with stderr.
fn git(dir: &str, args: &[&str], env: &[(&str, &Path)]) -> Result<String, String> {
    let env: Vec<(&str, std::borrow::Cow<str>)> =
        env.iter().map(|(k, v)| (*k, v.to_string_lossy())).collect();
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_ref())).collect();
    let opts = GitOpts {
        timeout: Some(GIT_TIMEOUT),
        env: &env,
        ..GitOpts::default()
    };
    let run = common::process::git(Path::new(dir), args, &opts)
        .map_err(|e| format!("git {}: {e}", args.join(" ")))?;
    match run.exit_code {
        Some(0) => Ok(run.stdout.trim_end().to_owned()),
        None => Err(format!(
            "git {} timed out after {}s",
            args.join(" "),
            GIT_TIMEOUT.as_secs()
        )),
        Some(_) => {
            let why = run.stderr.trim();
            Err(format!(
                "git {} failed: {}",
                args.join(" "),
                if why.is_empty() { "no output" } else { why }
            ))
        }
    }
}

/// No tracked change and no untracked file.
pub fn is_clean(dir: &str) -> Result<bool, String> {
    Ok(git(dir, &["status", "--porcelain"], &[])?.trim().is_empty())
}

/// A local or `origin` branch of that name exists.
pub fn branch_exists(dir: &str, name: &str) -> bool {
    [
        format!("refs/heads/{name}"),
        format!("refs/remotes/origin/{name}"),
    ]
    .iter()
    .any(|r| git(dir, &["rev-parse", "--verify", "--quiet", r], &[]).is_ok())
}

/// W18 batch: drops one parent's uncommitted edits and keeps the earlier parents' commits —
/// back on `name` (a turn may have left it), tree forced to its tip, untracked files removed.
pub fn discard_uncommitted(dir: &str, name: &str) -> Result<(), String> {
    git(dir, &["switch", "-f", name], &[])?;
    git(dir, &["reset", "--hard", "HEAD"], &[])?;
    git(dir, &["clean", "-fd"], &[])?;
    Ok(())
}

/// Fetches `origin/<base>`, creates and checks out `name` from it; returns the short sha.
pub fn create_branch(dir: &str, base: &str, name: &str) -> Result<String, String> {
    git(dir, &["fetch", "origin", base], &[])?;
    git(
        dir,
        &["switch", "--create", name, &format!("origin/{base}")],
        &[],
    )?;
    git(dir, &["rev-parse", "--short", "HEAD"], &[])
}

/// `git add --all` then one commit of the whole tree; the short sha.
pub fn commit_all(dir: &str, subject: &str, body: &str) -> Result<String, String> {
    git(dir, &["add", "--all"], &[])?;
    git(dir, &["commit", "-m", subject, "-m", body], &[])?;
    git(dir, &["rev-parse", "--short", "HEAD"], &[])
}

/// docs/designs/work-wrapper-commit.md: `git add -- paths` then one commit of exactly those paths
/// (a file already staged by someone else stays out); the short sha. Never `add --all`.
pub fn commit_paths(
    dir: &str,
    paths: &[String],
    subject: &str,
    body: &str,
) -> Result<String, String> {
    let mut add = vec!["add", "--"];
    add.extend(paths.iter().map(String::as_str));
    git(dir, &add, &[])?;
    let mut commit = vec!["commit", "-m", subject, "-m", body, "--"];
    commit.extend(paths.iter().map(String::as_str));
    git(dir, &commit, &[])?;
    git(dir, &["rev-parse", "--short", "HEAD"], &[])
}

/// `git pull --rebase --autostash` on the current branch (the wrapper's uncommitted files ride along).
pub fn pull_rebase(dir: &str) -> Result<(), String> {
    git(dir, &["pull", "--rebase", "--autostash"], &[]).map(drop)
}

/// Plain `git push` of the current branch.
pub fn push_current(dir: &str) -> Result<(), String> {
    git(dir, &["push"], &[]).map(drop)
}

/// `git status --porcelain` text (untracked files listed one by one).
pub fn status_porcelain(dir: &str) -> Result<String, String> {
    git(
        dir,
        &["status", "--porcelain", "--untracked-files=all"],
        &[],
    )
}

/// Pushes the current branch to `origin` and tracks it.
pub fn push(dir: &str, name: &str) -> Result<(), String> {
    git(dir, &["push", "--set-upstream", "origin", name], &[]).map(drop)
}

/// Why [`merge_into_base`] / [`rebase_continue`] stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeError {
    /// The rebase of the card branch onto `origin/<base>` stopped on these files and is still in
    /// progress: resolve then [`rebase_continue`], or [`rebase_abort`].
    Conflict {
        files: Vec<String>,
    },
    Other(String),
}

impl std::fmt::Display for MergeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict { files } => write!(f, "merge conflict: {}", files.join(", ")),
            Self::Other(e) => f.write_str(e),
        }
    }
}

impl From<String> for MergeError {
    fn from(e: String) -> Self {
        Self::Other(e)
    }
}

/// Files git lists as unmerged (a rebase or merge stopped on them).
pub fn conflicted_files(dir: &str) -> Result<Vec<String>, String> {
    let out = git(dir, &["diff", "--name-only", "--diff-filter=U"], &[])?;
    Ok(out
        .lines()
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty())
        .collect())
}

/// A conflict marker line (`<<<<<<< ` / `>>>>>>> `) is left in one of `files` (relative to `dir`).
pub fn has_markers(dir: &str, files: &[String]) -> Result<bool, String> {
    for f in files {
        let text = std::fs::read_to_string(Path::new(dir).join(f))
            .map_err(|e| format!("read {f}: {e}"))?;
        if text
            .lines()
            .any(|l| l.starts_with("<<<<<<< ") || l.starts_with(">>>>>>> "))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `git rebase --continue` without an editor (the repo's hooks run on each replayed commit). A
/// stop on a later commit = `Conflict`; a hook rejection or other failure = `Other`.
pub fn rebase_continue(dir: &str) -> Result<(), MergeError> {
    match git(
        dir,
        &["rebase", "--continue"],
        &[("GIT_EDITOR", Path::new("true"))],
    ) {
        Ok(_) => Ok(()),
        Err(e) => match conflicted_files(dir) {
            Ok(files) if !files.is_empty() => Err(MergeError::Conflict { files }),
            _ => Err(MergeError::Other(e)),
        },
    }
}

/// Aborts a stopped rebase (the branch is back at its pushed tip) and returns the clone to `<base>`.
pub fn rebase_abort(dir: &str, base: &str) -> Result<(), String> {
    git(dir, &["rebase", "--abort"], &[])?;
    git(
        dir,
        &["switch", "-f", "-C", base, &format!("origin/{base}")],
        &[],
    )
    .map(drop)
}

/// Force-pushes the card branch, leased on the sha last pushed (`origin/<name>`): a branch
/// someone else pushed to is never overwritten.
pub fn push_force_with_lease(dir: &str, name: &str) -> Result<(), String> {
    let pushed = git(dir, &["rev-parse", &format!("origin/{name}")], &[])?;
    git(
        dir,
        &[
            "push",
            &format!("--force-with-lease={name}:{pushed}"),
            "origin",
            name,
        ],
        &[],
    )
    .map(drop)
}

/// Replays `<name>` on `origin/<base>` (fetched) and force-pushes it when that rewrote it. A
/// conflict leaves the rebase in progress (`Conflict`).
fn rebase_onto_base(dir: &str, base: &str, name: &str) -> Result<(), MergeError> {
    git(dir, &["fetch", "origin", base], &[])?;
    // A rebase already stopped and continued by the caller leaves a clean tree on `name`.
    if !is_clean(dir)? {
        return Err(MergeError::Other("working tree is not clean".to_owned()));
    }
    git(dir, &["switch", name], &[])?;
    if let Err(e) = git(dir, &["rebase", &format!("origin/{base}")], &[]) {
        let files = conflicted_files(dir).unwrap_or_else(|e2| {
            tracing::warn!(branch = name, error = %e2, "work: conflicted files not read");
            Vec::new()
        });
        if !files.is_empty() {
            return Err(MergeError::Conflict { files });
        }
        if let Err(e2) = git(dir, &["rebase", "--abort"], &[]) {
            tracing::warn!(branch = name, error = %e2, "work: rebase abort failed");
        }
        return Err(MergeError::Other(e));
    }
    let head = git(dir, &["rev-parse", "HEAD"], &[])?;
    if head != git(dir, &["rev-parse", &format!("origin/{name}")], &[])? {
        // Best effort: the remote card branch is only refreshed; a target-repo hook may reject
        // the force-push, and the base merge does not need it.
        match push_force_with_lease(dir, name) {
            Ok(()) => tracing::info!(branch = name, base, "work: branch rebased"),
            Err(error) => tracing::warn!(
                branch = name,
                error,
                next = "remote card branch keeps its pre-rebase commits; base merge continues",
                "work: rebased branch push rejected"
            ),
        }
    }
    Ok(())
}

/// `<name>` is rebased on `origin/<base>` (docs/designs/work-merge-conflict.md), then merged
/// with `--no-ff` and pushed to `<base>`; the clone is left on `<base>`. A rebase conflict
/// returns `Conflict` with the rebase still in progress. A rejected push (base moved again)
/// retries once. A non-empty `trailer` goes after a blank line in the merge message
/// (docs/designs/work-parent-link.md). Returns the full merge sha.
pub fn merge_into_base(
    dir: &str,
    base: &str,
    name: &str,
    trailer: &str,
) -> Result<String, MergeError> {
    let message = if trailer.is_empty() {
        format!("Merge branch '{name}'")
    } else {
        format!("Merge branch '{name}'\n\n{trailer}")
    };
    for attempt in 0..2 {
        rebase_onto_base(dir, base, name)?;
        git(dir, &["switch", "-C", base, &format!("origin/{base}")], &[])?;
        if let Err(e) = git(dir, &["merge", "--no-ff", "-m", &message, name], &[]) {
            let aborted = git(dir, &["merge", "--abort"], &[]);
            return Err(MergeError::Other(match aborted {
                Ok(_) => format!("{e} (merge aborted)"),
                Err(e2) => format!("{e} (merge abort failed: {e2})"),
            }));
        }
        match git(dir, &["push", "origin", base], &[]) {
            Ok(_) => return Ok(git(dir, &["rev-parse", "HEAD"], &[])?),
            Err(e) if attempt == 0 => {
                tracing::warn!(branch = name, base, error = %e, "work: base push rejected, rebasing again");
            }
            Err(e) => return Err(MergeError::Other(e)),
        }
    }
    Err(MergeError::Other("merge retry exhausted".to_owned()))
}

/// Drops a gated turn's partial work: back to `<base>`, working tree forced clean, the local
/// branch deleted (best effort — it was never pushed). Used when a turn stopped with a
/// `SAENGHARNESS_GATE` line, so the resumed turn starts from the base commit again.
pub fn discard_to(dir: &str, base: &str, name: &str) -> Result<(), String> {
    git(dir, &["switch", "-f", base], &[])?;
    git(dir, &["reset", "--hard", &format!("origin/{base}")], &[])?;
    git(dir, &["clean", "-fd"], &[])?;
    if let Err(e) = git(dir, &["branch", "-D", name], &[]) {
        tracing::warn!(branch = name, error = %e, "work: gated branch not deleted");
    }
    Ok(())
}

/// An "already fixed" claim (docs/designs/work-card-scope-and-already-fixed.md B): `sha` names a
/// commit that is an ancestor of `origin/<base>` (fetched first). `(full sha, subject)`.
pub fn verify_on_base(dir: &str, sha: &str, base: &str) -> Result<(String, String), String> {
    if sha.is_empty() || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("not a commit hash: {sha}"));
    }
    git(dir, &["fetch", "origin", base], &[])?;
    let full = git(
        dir,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{sha}^{{commit}}"),
        ],
        &[],
    )
    .map_err(|_| format!("commit {sha} not found"))?;
    git(
        dir,
        &[
            "merge-base",
            "--is-ancestor",
            &full,
            &format!("origin/{base}"),
        ],
        &[],
    )
    .map_err(|_| format!("commit {sha} is not on origin/{base}"))?;
    let subject = git(dir, &["log", "-1", "--format=%s", &full], &[])?;
    Ok((full.trim().to_owned(), subject.trim().to_owned()))
}

/// `git fetch origin` (the deploy gate runs it once when a build's commit is unknown locally).
pub fn fetch_origin(dir: &str) -> Result<(), String> {
    git(dir, &["fetch", "origin"], &[]).map(drop)
}

/// Deploy gate (docs/designs/work-deploy-gate.md): `sha` is an ancestor of (or equal to) `of`.
/// Err = git could not answer (a commit unknown locally: [`fetch_origin`] and ask again).
pub fn is_ancestor(dir: &str, sha: &str, of: &str) -> Result<bool, String> {
    let hex = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_hexdigit());
    if !hex(sha) || !hex(of) {
        return Err(format!("not a commit hash: {sha} / {of}"));
    }
    let args = ["merge-base", "--is-ancestor", sha, of];
    let opts = GitOpts {
        timeout: Some(GIT_TIMEOUT),
        ..GitOpts::default()
    };
    let run = common::process::git(Path::new(dir), &args, &opts)
        .map_err(|e| format!("git {}: {e}", args.join(" ")))?;
    // Exit 1 = not an ancestor (the answer itself); anything else is a failure.
    match run.exit_code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        Some(code) => Err(format!(
            "git {} failed (exit {code}): {}",
            args.join(" "),
            run.stderr.trim()
        )),
        None => Err(format!(
            "git {} timed out after {}s",
            args.join(" "),
            GIT_TIMEOUT.as_secs()
        )),
    }
}

/// One repo's share of [`sync_workspace`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncReport {
    /// The repo dir as given (`root`, `repo_path`) or `<root>/<name>`.
    pub dir: String,
    /// `git fetch --prune origin` exited 0.
    pub fetched: bool,
    /// `git pull --ff-only` exited 0.
    pub pulled: bool,
    /// Why no pull: `dirty`, `no upstream`, or the failing git call's error; empty when pulled.
    pub note: String,
}

impl SyncReport {
    /// The thread line's cell: `<name> ✓ pull`, `<name> ⚠ dirty (fetch only)`, `<name> ❌ <error>`.
    pub fn cell(&self) -> String {
        let name = Path::new(&self.dir)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.dir.clone());
        match (self.fetched, self.pulled) {
            (_, true) => format!("{name} ✓ pull"),
            (true, false) => format!("{name} ⚠ {} (fetch only)", self.note),
            (false, false) => format!("{name} ❌ {}", self.note),
        }
    }
}

/// The repos a card's workspace is made of: `root` itself when it is a git repo, every depth-1
/// dir of `root` holding `.git`, and `repo_path`; the same dir once. Order: root, children
/// (sorted), repo.
pub fn workspace_repos(root: &str, repo_path: &str) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    let mut push = |dir: String| {
        let norm = |d: &str| d.replace('\\', "/").trim_end_matches('/').to_lowercase();
        if !dir.is_empty() && !dirs.iter().any(|d| norm(d) == norm(&dir)) {
            dirs.push(dir);
        }
    };
    let root = root.trim();
    if !root.is_empty() {
        let root_path = Path::new(root);
        if root_path.join(".git").exists() {
            push(root.to_owned());
        }
        let mut children: Vec<String> = match std::fs::read_dir(root_path) {
            Ok(rd) => rd
                .filter_map(|entry| match entry {
                    Ok(e) => Some(e.path()),
                    Err(error) => {
                        tracing::warn!(root, %error, "work: workspace entry unreadable");
                        None
                    }
                })
                .filter(|p| p.is_dir() && p.join(".git").exists())
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .collect(),
            Err(error) => {
                // a missing or unreadable wrapper dir: the code repo is still synced below
                tracing::warn!(root, %error, "work: workspace dir unreadable");
                Vec::new()
            }
        };
        children.sort();
        for child in children {
            push(child);
        }
    }
    push(repo_path.trim().to_owned());
    dirs
}

/// ROADMAP3 M4: brings every repo of the workspace up to date before a card. Per repo: `git fetch
/// --prune origin`; then, with a clean tree and an upstream, `git pull --ff-only`. Never `reset`,
/// `stash` or `checkout`: a dirty tree or a branch without upstream is fetched only and named in
/// the report. Each failure logs one WARN with the dir and reason; the card goes on regardless.
pub fn sync_workspace(root: &str, repo_path: &str) -> Vec<SyncReport> {
    workspace_repos(root, repo_path)
        .into_iter()
        .map(|dir| {
            let mut report = SyncReport {
                dir: dir.clone(),
                fetched: false,
                pulled: false,
                note: String::new(),
            };
            let step: Result<(), String> = (|| {
                git(&dir, &["fetch", "--prune", "origin"], &[])?;
                report.fetched = true;
                if !is_clean(&dir)? {
                    return Err("dirty".to_owned());
                }
                if git(&dir, &["rev-parse", "--abbrev-ref", "@{u}"], &[]).is_err() {
                    return Err("no upstream".to_owned());
                }
                git(&dir, &["pull", "--ff-only"], &[])?;
                report.pulled = true;
                Ok(())
            })();
            if let Err(reason) = step {
                report.note = reason;
                tracing::warn!(
                    dir = %dir,
                    fetched = report.fetched,
                    reason = %report.note,
                    "work: workspace repo not pulled"
                );
            }
            report
        })
        .collect()
}

pub fn current_branch(dir: &str) -> Result<String, String> {
    Ok(git(dir, &["branch", "--show-current"], &[])?
        .trim()
        .to_owned())
}

/// Deletes the temp index on drop.
struct TempIndex(PathBuf);

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0); // silent-ok: best-effort temp index cleanup
    }
}

/// `(stat, full diff)` against HEAD, untracked files included as additions. The intent-to-add
/// marks land in a copy of the index (`GIT_INDEX_FILE`), never in the repo's own.
pub fn diff_report(dir: &str) -> Result<(String, String), String> {
    let index = git(dir, &["rev-parse", "--git-path", "index"], &[])?;
    let index = Path::new(dir).join(index.trim());
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default(); // silent-ok: clock before epoch, 0 only feeds a temp file name
    let temp = TempIndex(std::env::temp_dir().join(format!(
        "saengharness-work-index-{}-{nanos}",
        std::process::id()
    )));
    if index.exists() {
        std::fs::copy(&index, &temp.0).map_err(|e| format!("copy git index: {e}"))?;
    }
    let env = [("GIT_INDEX_FILE", temp.0.as_path())];
    git(dir, &["add", "-N", "--all"], &env)?;
    let stat = git(dir, &["diff", "HEAD", "--stat"], &env)?;
    let full = git(dir, &["diff", "HEAD"], &env)?;
    Ok((stat, full))
}
