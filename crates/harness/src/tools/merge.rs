//! The orchestrator's integration tools (ROADMAP M7 7d, §Multi-agent safeguards `Integration`;
//! docs/orchestrator.md#merge-and-handover). `merge_branch {agent}` merges the branch of an
//! agent whose items are accepted into the orchestrator's work branch: a system action, so the
//! turn-end tree diff excuses what it brought in ([`crate::shell_guard::excuse`]). `add_repo
//! {path}` registers an owner-authorized extra checkout (`orchestrator/repos.json`, up to
//! `[orchestrator] extra_repos_max`) whose worktrees a child may work in (`agents.rs` judges such a `cwd` against that checkout with
//! [`super::worktree::check_child_cwd`]). Guard `merge`.

use std::path::{Path, PathBuf};

use common::llm::ToolDef;
use common::policy::{GUARD_MERGE, GUARD_WORKSPACE, guard_tag};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::terminal::error_message;
use super::worktree::{self, PROTECTED_BRANCHES};
use super::{Tool, ToolCtx, ToolError, invalid, log};
use crate::log::Level;

pub const MERGE_BRANCH: &str = "merge_branch";
pub const ADD_REPO: &str = "add_repo";

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    crate::shell_guard::git_out(dir, args)
}

fn text_arg(input: &Value, key: &str) -> Option<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// `authorized: [..]; next: ..` of merge refusal `kind` (a `guidebook::GUARD_ROUTES` kind) for
/// the orchestrator, the one role offered the merge tools.
fn merge_route(kind: &str) -> String {
    crate::policy_guard::guard_route(GUARD_MERGE, kind, Some(common::policy::Role::Orchestrator))
        .text()
}

/// `[BLOCKED] <tool>: <why> Nothing was merged. authorized: [..]; next: .. [guard: merge]`, WARN
/// `orchestrator: merge refused`.
fn merge_refused(agent: &str, kind: &str, why: String) -> Result<String, ToolError> {
    merge_refused_with(agent, kind, why, json!({}))
}

/// [`merge_refused`] with extra fields on its one WARN: `mode`, and the trees a `merge:empty`
/// refusal compared.
fn merge_refused_with(
    agent: &str,
    kind: &str,
    why: String,
    extra: Value,
) -> Result<String, ToolError> {
    let mut fields = json!({"op": MERGE_BRANCH, "agent": agent, "kind": kind, "reason": why, "next": "nothing merged"});
    if let (Some(map), Some(extra)) = (fields.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            map.insert(key.clone(), value.clone());
        }
    }
    log(Level::Warn, "orchestrator: merge refused", fields);
    Ok(error_message(format!(
        "[BLOCKED] {MERGE_BRANCH}: {why} Nothing was merged. {} {}",
        merge_route(kind),
        guard_tag(GUARD_MERGE)
    )))
}

/// `[orchestrator] extra_repos_max`, set by the bot; unset or unreadable = 3.
pub const EXTRA_REPOS_MAX_ENV: &str = "SAENGHARNESS_ORCH_EXTRA_REPOS_MAX";
const EXTRA_REPOS_DEFAULT: usize = 3;

fn extra_repos_max() -> usize {
    std::env::var(EXTRA_REPOS_MAX_ENV)
        .ok() // silent-ok: unset = the default
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| *n >= 1)
        .unwrap_or(EXTRA_REPOS_DEFAULT)
}

/// `orchestrator/repos.json` as an object: `extra` = the registered roots (a list; an older
/// file's single path reads as a list of one), `landed` = `merge_main {repo}` records by root.
/// No file = `{}`; a corrupt one is logged and reads `{}`.
fn read_repos(session_dir: &Path) -> Value {
    let path = common::orchestrator_turn::repos_path(session_dir);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return json!({}); // silent-ok: no file = no extra checkout
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(v) if v.is_object() => v,
        other => {
            let error = other
                .err()
                .map_or_else(|| "not a JSON object".to_owned(), |e| e.to_string());
            log(
                Level::Error,
                "orchestrator: repos file corrupt",
                json!({"op": ADD_REPO, "path": path.display().to_string(), "error": error, "next": "no extra checkout"}),
            );
            json!({})
        }
    }
}

fn write_repos(session_dir: &Path, repos: &Value) -> Result<(), String> {
    let file = common::orchestrator_turn::repos_path(session_dir);
    file.parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&file, repos.to_string()))
        .map_err(|e| format!("{}: {e}", file.display()))
}

fn listed(repos: &Value) -> Vec<PathBuf> {
    match &repos["extra"] {
        Value::String(one) => vec![PathBuf::from(one)],
        Value::Array(list) => list
            .iter()
            .filter_map(Value::as_str)
            .map(PathBuf::from)
            .collect(),
        _ => Vec::new(),
    }
}

/// The extra checkouts `add_repo` registered for this session, in order; empty = none.
pub fn extra_repos(session_dir: &Path) -> Vec<PathBuf> {
    listed(&read_repos(session_dir))
}

/// The registered extra checkout `child_cwd` is a work tree of; `None` otherwise.
pub fn extra_repo_of(session_dir: &Path, child_cwd: &Path) -> Option<PathBuf> {
    let c = worktree::facts(child_cwd)?;
    extra_repos(session_dir)
        .into_iter()
        .find(|e| worktree::facts(e).is_some_and(|f| f.common_dir == c.common_dir))
}

/// The branch `add_repo` recorded for registered checkout `root` (`repos.json` `branch` map);
/// `None` = not recorded (a file from before the map, or a detached HEAD at registration).
fn recorded_branch(session_dir: &Path, root: &Path) -> Option<String> {
    read_repos(session_dir)["branch"][root.display().to_string().as_str()]
        .as_str()
        .map(str::to_owned)
}

/// `Err` = the refusal reason when extra checkout `root` is on `now`, not the branch `add_repo`
/// recorded (docs/designs/cpp-feedback-guards.md D4). No record = allowed, WARN logged.
fn check_recorded(session_dir: &Path, root: &Path, now: &str, op: &str) -> Result<(), String> {
    match recorded_branch(session_dir, root) {
        Some(b) if b != now => Err(format!(
            "{} is on `{now}`, not `{b}` that add_repo recorded; switch {} back to `{b}` or call add_repo again.",
            root.display(),
            root.display()
        )),
        Some(_) => Ok(()),
        None => {
            log(
                Level::Warn,
                "orchestrator: merge target_unchecked",
                json!({"op": op, "check": "target_unchecked", "repo": root.display().to_string(), "branch": now, "reason": "add_repo recorded no branch", "next": "merge into the current branch"}),
            );
            Ok(())
        }
    }
}

/// The registered extra checkout whose root is `raw`'s root; `None` = not registered.
fn registered(session_dir: &Path, raw: &str) -> Option<PathBuf> {
    let want = worktree::facts(Path::new(raw))?.toplevel;
    extra_repos(session_dir)
        .into_iter()
        .find(|e| worktree::facts(e).is_some_and(|f| f.toplevel == want))
}

/// One handover line per registered extra checkout: `<root> landed (<branch>)`,
/// `<root> branch_pushed: open a PR: <branch>`, `<root> failed (<branch>)`, or `<root> left`.
pub fn repo_lines(session_dir: &Path) -> Vec<String> {
    let repos = read_repos(session_dir);
    listed(&repos)
        .iter()
        .map(|root| {
            let key = root.display().to_string();
            let rec = &repos["landed"][key.as_str()];
            let branch = rec["branch"].as_str().unwrap_or_default(); // silent-ok: shown only
            match rec["outcome"].as_str() {
                Some("branch_pushed") => format!("{key} branch_pushed: open a PR: {branch}"),
                Some(outcome) => format!("{key} {outcome} ({branch})"),
                None => format!("{key} left"),
            }
        })
        .collect()
}

/// The other agents of this session that run now (this process's background registry) with
/// their working dir (`agents/<name>/agent.json` `cwd`, else the parent's cwd) inside `tree`.
/// A merge under such a child makes its turn-end tree diff blame it for the merged files
/// (docs/designs/worktree-lifecycle.md, merge-under-running-child).
pub(super) fn running_in(ctx: &ToolCtx, tree: &Path, except: &str) -> Vec<String> {
    running_cwds(ctx, except)
        .into_iter()
        .filter(|(_, cwd)| worktree::inside(tree, cwd))
        .map(|(name, _)| name)
        .collect()
}

/// The running agents of this session (see [`running_in`]) with their working dir.
pub(super) fn running_cwds(ctx: &ToolCtx, except: &str) -> Vec<(String, PathBuf)> {
    let agents = super::agents::agents_dir(&ctx.session_dir);
    super::background::global()
        .running_agents()
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| name != except)
        .filter_map(|name| {
            let text = std::fs::read_to_string(agents.join(&name).join("agent.json")).ok()?; // silent-ok: no meta here = another session's child
            let cwd = serde_json::from_str::<super::agents::Meta>(&text)
                .ok() // silent-ok: an unreadable meta reads as the parent's cwd
                .and_then(|m| m.cwd)
                .map_or_else(|| ctx.cwd.clone(), PathBuf::from);
            Some((name, cwd))
        })
        .collect()
}

/// `merge_branch {agent}`.
pub struct MergeBranch;

impl MergeBranch {
    fn merge(&self, ctx: &ToolCtx, agent: &str) -> Result<String, ToolError> {
        let session = ctx.session_dir.as_path();
        // In-place workspace (design thread-settings P6): nothing to merge; accepted items read
        // merged so the handover gate passes.
        if crate::shell_guard::in_place() {
            let merged = super::notebook::merge_in_place(session, agent);
            log(
                Level::Info,
                "orchestrator: merge_branch in place",
                json!({"op": MERGE_BRANCH, "agent": agent, "workspace": "in_place", "merged": merged}),
            );
            return Ok(error_message(format!(
                "[BLOCKED] {MERGE_BRANCH}: in-place: the child's changes are already in the tree; accept the item, nothing to merge. Items now merged: {}. {}",
                if merged.is_empty() {
                    "none".to_owned()
                } else {
                    merged.join(", ")
                },
                guard_tag(GUARD_WORKSPACE)
            )));
        }
        let mut plan = match super::notebook::merge_check(session, agent) {
            Ok(plan) => plan,
            Err(why) => return merge_refused(agent, "merge:not_accepted", why),
        };
        let child = worktree::facts(Path::new(&plan.worktree));
        // The child renamed its branch after spawn: merge (and later remove) the current one.
        if let Some(now) = child.as_ref().and_then(|c| c.branch.clone())
            && now != plan.branch
        {
            log(
                Level::Info,
                "orchestrator: merge_branch renamed",
                json!({"op": MERGE_BRANCH, "check": "renamed", "agent": agent, "old": plan.branch, "new": now, "worktree": plan.worktree}),
            );
            plan.branch = now;
        }
        // The extra checkout when the child's worktree belongs to it, else this turn's tree.
        let target_dir =
            extra_repo_of(session, Path::new(&plan.worktree)).unwrap_or_else(|| ctx.cwd.clone());
        let own_tree = target_dir == ctx.cwd;
        let Some(target) = worktree::facts(&target_dir) else {
            return merge_refused(
                agent,
                "merge:target",
                format!("{} is not a git work tree.", target_dir.display()),
            );
        };
        let Some(into) = target.branch.clone() else {
            return merge_refused(
                agent,
                "merge:target",
                format!(
                    "{} has a detached HEAD; merge into a named work branch.",
                    target_dir.display()
                ),
            );
        };
        if PROTECTED_BRANCHES.contains(&into.as_str()) {
            return merge_refused(
                agent,
                "merge:target",
                format!(
                    "{} is on `{into}`; the owner merges into `{into}`. Work on your own branch and name it in your handover.",
                    target_dir.display()
                ),
            );
        }
        if own_tree {
            let nb = super::notebook::load(session);
            let live = common::orchestrator_turn::live_work_branch(&nb.task);
            let want = [live, nb.into_branch].into_iter().find(|b| !b.is_empty());
            match want {
                Some(want) if want != into => {
                    return merge_refused(
                        agent,
                        "merge:target",
                        format!(
                            "{} is on `{into}`, not the task's integration branch `{want}`; switch it back to `{want}`, then merge.",
                            target_dir.display()
                        ),
                    );
                }
                Some(_) => {}
                None => log(
                    Level::Warn,
                    "orchestrator: merge target_unchecked",
                    json!({"op": MERGE_BRANCH, "check": "target_unchecked", "agent": agent, "into": into, "reason": "no work_branch and no into_branch in the notebook", "next": "merge into the current branch"}),
                ),
            }
        } else if let Err(why) = check_recorded(session, &target_dir, &into, MERGE_BRANCH) {
            return merge_refused(agent, "merge:target", why);
        }
        if plan.branch == into {
            return merge_refused(
                agent,
                "merge:target",
                format!("`{into}` is the branch you work on, not {agent}'s own."),
            );
        }
        let Some(child) = child else {
            return merge_refused(
                agent,
                "merge:target",
                format!("{agent}'s worktree {} is gone.", plan.worktree),
            );
        };
        // Design main-only-repos D2: the child keeps every change uncommitted (it may not
        // commit), and the integration tree accumulates the merged ones, so neither tree has to
        // be clean here: the patch mode below judges the child's diff against its `base_tree`.
        let main_only = crate::shell_guard::main_only();
        if !main_only {
            let left = git(
                &child.toplevel,
                &["status", "--porcelain", "--untracked-files=normal"],
            )
            .unwrap_or_default(); // silent-ok: unreadable status = merge what is committed
            if !left.is_empty() {
                let first: Vec<&str> = left.lines().take(5).collect();
                return merge_refused(
                    agent,
                    "merge:child_uncommitted",
                    format!(
                        "{agent} left uncommitted changes in {} ({}); send it a revision to commit them on `{}`.",
                        plan.worktree,
                        first.join(", "),
                        plan.branch
                    ),
                );
            }
            let dirty = git(
                &target.toplevel,
                &["status", "--porcelain", "--untracked-files=no"],
            )
            .unwrap_or_default(); // silent-ok: unreadable status = git merge judges it
            if !dirty.is_empty() {
                return merge_refused(
                    agent,
                    "merge:target",
                    format!(
                        "your tree has uncommitted changes to tracked files ({}); commit them first.",
                        dirty.lines().take(5).collect::<Vec<_>>().join(", ")
                    ),
                );
            }
        }
        let busy = running_in(ctx, &target.toplevel, agent);
        if !busy.is_empty() {
            log(
                Level::Warn,
                "orchestrator: merge refused",
                json!({"op": MERGE_BRANCH, "agent": agent, "reason": "children run in the target tree", "running": busy, "tree": target.toplevel.display().to_string(), "next": "nothing merged"}),
            );
            return Ok(error_message(format!(
                "{MERGE_BRANCH} refused: {} still run in {}; wait for them with task_output, then merge. Nothing was merged. {}",
                busy.join(", "),
                target.toplevel.display(),
                guard_tag(GUARD_MERGE)
            )));
        }
        if main_only {
            return main_only_merge(
                ctx,
                agent,
                &plan,
                &child.toplevel,
                &target.toplevel,
                own_tree,
                &into,
            );
        }
        let pre = git(&target.toplevel, &["rev-parse", "HEAD"]).unwrap_or_default(); // silent-ok: unborn HEAD = no excused paths
        let message = format!("Merge {} ({})", plan.branch, plan.items.join(", "));
        match git(
            &target.toplevel,
            &[
                "merge",
                "--no-ff",
                "--no-edit",
                "-m",
                &message,
                &plan.branch,
            ],
        ) {
            Ok(_) => {
                let head = git(&target.toplevel, &["rev-parse", "HEAD"]).unwrap_or_default(); // silent-ok: shown only
                let files: Vec<String> =
                    git(&target.toplevel, &["diff", "--name-only", &pre, &head])
                        .unwrap_or_default() // silent-ok: no list = nothing excused, the turn-end check may restore
                        .lines()
                        .map(str::to_owned)
                        .collect();
                if own_tree {
                    crate::shell_guard::excuse(&target.toplevel, &files);
                }
                super::notebook::on_merge(session, agent, &plan, None);
                let row = super::notebook::load(session)
                    .agents
                    .into_iter()
                    .find(|a| a.name == agent)
                    .unwrap_or_default(); // silent-ok: merge_check found the row; a vanished one cleans up nothing
                let cleanup = super::notebook::cleanup_agent(ctx, &row, &target.toplevel);
                log(
                    Level::Info,
                    "orchestrator: merge",
                    json!({"op": MERGE_BRANCH, "agent": agent, "branch": plan.branch, "into": into, "items": plan.items, "head": head, "files": files.len(), "outcome": "merged", "cleanup": cleanup}),
                );
                Ok(json!({"merged": true, "branch": plan.branch, "into": into, "head": head, "items": plan.items, "files": files, "cleanup": cleanup}).to_string())
            }
            Err(error) => {
                let conflicts: Vec<String> = git(
                    &target.toplevel,
                    &["diff", "--name-only", "--diff-filter=U"],
                )
                .unwrap_or_default() // silent-ok: no list = not a conflict
                .lines()
                .map(str::to_owned)
                .collect();
                let aborted = git(&target.toplevel, &["merge", "--abort"]);
                log(
                    Level::Warn,
                    "orchestrator: merge",
                    json!({"op": MERGE_BRANCH, "agent": agent, "branch": plan.branch, "into": into, "items": plan.items, "outcome": if conflicts.is_empty() { "failed" } else { "conflict" },
                           "conflicts": conflicts, "error": error, "abort_error": aborted.err(), "next": "nothing merged"}),
                );
                if conflicts.is_empty() {
                    return merge_refused(
                        agent,
                        "merge:target",
                        format!("git merge failed: {error}."),
                    );
                }
                super::notebook::on_merge(session, agent, &plan, Some(&conflicts));
                Ok(error_message(format!(
                    "{MERGE_BRANCH}: {} conflicts with `{into}` in {}; the merge was aborted and nothing changed. The items read `conflict`: send {agent} a revision (send_message, kind \"revision\") to run `git merge {into}` in its worktree, resolve {}, and commit; then re-review and merge again. {} {}",
                    plan.branch,
                    conflicts.join(", "),
                    conflicts.join(", "),
                    merge_route("merge:conflict"),
                    guard_tag(GUARD_MERGE)
                )))
            }
        }
    }
}

/// `merge_branch` in a main-only repo (design main-only-repos D6). The child never commits, so
/// the change to land is its worktree snapshot against the `base_tree` in its Notebook row: the
/// patch applies into `target` as uncommitted changes (no commit, no ref, no hook), and a conflict
/// or a failed apply restores the integration worktree to its `pre` snapshot exactly.
fn main_only_merge(
    ctx: &ToolCtx,
    agent: &str,
    plan: &super::notebook::MergePlan,
    child: &Path,
    target: &Path,
    own_tree: bool,
    into: &str,
) -> Result<String, ToolError> {
    let session = ctx.session_dir.as_path();
    let mut base = super::notebook::agent_base_tree(session, agent).unwrap_or_default(); // silent-ok: no base tree falls back to the child's HEAD tree below
    if base.is_empty() {
        // silent-ok: a row recorded outside main-only mode has no base tree; its HEAD tree is it
        base = git(child, &["rev-parse", "HEAD^{tree}"]).unwrap_or_default();
    }
    if base.is_empty() {
        return merge_refused(
            agent,
            "merge:target",
            format!(
                "cannot read the base tree of {agent}'s worktree {} (no `base_tree` in its Notebook row and no HEAD); spawn it again in this main-only repo.",
                plan.worktree
            ),
        );
    }
    let child_tree = match common::process::snapshot_tree(child) {
        Ok(tree) => tree,
        Err(e) => {
            return merge_refused(
                agent,
                "merge:target",
                format!("cannot snapshot {}: {e}", plan.worktree),
            );
        }
    };
    if child_tree == base {
        let shown = base.get(..8).unwrap_or(&base);
        return merge_refused_with(
            agent,
            "merge:empty",
            format!(
                "{agent} left no change against its base tree {shown} in {} (merge:empty); send it a revision that writes at least one file, then merge again.",
                plan.worktree
            ),
            json!({"mode": "patch", "base_tree": base, "child_tree": child_tree}),
        );
    }
    let pre = match common::process::snapshot_tree(target) {
        Ok(tree) => tree,
        Err(e) => {
            return merge_refused(
                agent,
                "merge:target",
                format!("cannot snapshot {}: {e}", target.display()),
            );
        }
    };
    let touched = diff_names(child, &base, &child_tree);
    let patch = match write_patch(child, &base, &child_tree) {
        Ok(path) => path.to_string_lossy().into_owned(),
        Err(e) => {
            return merge_refused(
                agent,
                "merge:target",
                format!("cannot build the patch: {e}"),
            );
        }
    };
    let applied = common::process::git_text(
        target,
        &["apply", "--3way", "--whitespace=nowarn", &patch],
        &git_opts(),
    );
    let _ = std::fs::remove_file(&patch); // silent-ok: best-effort temp patch cleanup
    let after = match applied.and_then(|_stdout| {
        common::process::snapshot_tree(target).map_err(|e| format!("snapshot after apply: {e}"))
    }) {
        Ok(tree) => tree,
        Err(error) => {
            let restored =
                restore_tree(target, &pre, &touched).and_then(|()| unstage(target, &touched));
            log(
                Level::Error,
                "orchestrator: merge",
                json!({"op": MERGE_BRANCH, "mode": "patch", "agent": agent, "into": into, "base_tree": base, "child_tree": child_tree, "pre_tree": pre, "files": touched, "error": error,
                       "restore_error": restored.as_ref().err(), "next": if restored.is_ok() { "integration tree restored, items conflict" } else { "the integration tree needs the owner" }}),
            );
            let Err(restore_error) = restored else {
                // The next revision diffs from the integration snapshot it has to catch up with.
                super::notebook::set_base_tree(session, agent, &pre);
                super::notebook::on_merge(session, agent, plan, Some(&touched));
                return Ok(error_message(format!(
                    "{MERGE_BRANCH}: {agent}'s change conflicts with `{into}` in {}; the integration tree was restored and nothing changed. The items read `conflict`: send {agent} a revision (send_message, kind \"revision\"); revision: in your worktree run `git diff --binary {base} {pre} | git apply --3way`, resolve {}, leave every change uncommitted; then re-review and merge again. {} {}",
                    target.display(),
                    touched.join(", "),
                    merge_route("merge:conflict"),
                    guard_tag(GUARD_MERGE)
                )));
            };
            return merge_refused(
                agent,
                "merge:target",
                format!(
                    "the patch did not apply ({error}) and restoring {} failed ({restore_error}); the integration tree needs the owner.",
                    target.display()
                ),
            );
        }
    };
    let files = diff_names(target, &pre, &after);
    // Nothing stays staged: `--3way` stages what it merged, the worktree keeps the change. Only the
    // patch's own paths are unstaged (D6 step 3), so a change staged before the merge stays staged.
    if let Err(e) = unstage(target, &touched) {
        log(
            Level::Error,
            "orchestrator: merge reset failed",
            json!({"op": MERGE_BRANCH, "mode": "patch", "agent": agent, "tree": target.display().to_string(), "paths": touched.len(), "error": e, "next": "the merged paths may stay staged"}),
        );
    }
    if own_tree {
        crate::shell_guard::excuse(target, &files);
    }
    super::notebook::on_merge(session, agent, plan, None);
    let row = super::notebook::load(session)
        .agents
        .into_iter()
        .find(|a| a.name == agent)
        .unwrap_or_default(); // silent-ok: merge_check found the row; a vanished one cleans up nothing
    let cleanup = super::notebook::cleanup_agent(ctx, &row, target);
    log(
        Level::Info,
        "orchestrator: merge",
        json!({"op": MERGE_BRANCH, "mode": "patch", "agent": agent, "branch": plan.branch, "into": into, "items": plan.items, "base_tree": base, "child_tree": child_tree, "pre_tree": pre, "tree": after, "files": files.len(), "outcome": "merged", "cleanup": cleanup}),
    );
    Ok(json!({"merged": true, "mode": "patch", "branch": plan.branch, "into": into, "files": files, "items": plan.items, "tree": after, "cleanup": cleanup}).to_string())
}

/// Keeps two temp patch/index files of one process apart (parallel merges).
static PATCH_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// git runs of the patch mode: env scrubbed, 120 s deadline (a big diff, apply or checkout).
fn git_opts() -> common::process::GitOpts<'static> {
    common::process::GitOpts {
        scrub_env: true,
        timeout: Some(std::time::Duration::from_secs(120)),
        env: &[],
    }
}

/// `git diff --name-only -z <a> <b>` in `dir`: NUL separated, so a space or a quote in a path
/// survives. `--no-renames`: a rename is a delete plus an add, so BOTH paths are listed (a rename
/// names only its new path), and both are then unstaged, excused and restored.
fn diff_names(dir: &Path, a: &str, b: &str) -> Vec<String> {
    git(dir, &["diff", "--name-only", "--no-renames", "-z", a, b])
        .unwrap_or_default() // silent-ok: no list = no path listed or restored from it
        .split('\0')
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Unstage `paths` only (`git reset -q -- <paths>`); empty = nothing to do. A whole-index reset
/// would unstage a path the tree had staged before the merge.
fn unstage(dir: &Path, paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut args: Vec<&str> = vec!["reset", "-q", "--"];
    args.extend(paths.iter().map(String::as_str));
    git(dir, &args).map(|_| ())
}

/// `git diff --binary --no-renames <base> <child>` of `dir` written to a temp file (git's own
/// `--output`, so no byte of it is re-encoded); `Err` = the failing git call. `--no-renames` keeps
/// the patch's paths equal to [`diff_names`]: a rename lands as a delete plus an add.
fn write_patch(dir: &Path, base: &str, child: &str) -> Result<PathBuf, String> {
    let path = std::env::temp_dir().join(format!(
        "saengharness-merge-{}-{}.patch",
        std::process::id(),
        PATCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let out = format!("--output={}", path.display());
    let run = common::process::git(
        dir,
        &["diff", "--binary", "--no-renames", &out, base, child],
        &git_opts(),
    )
    .map_err(|e| format!("git diff --binary in {}: {e}", dir.display()))?;
    match run.exit_code {
        Some(0) => Ok(path),
        _ => {
            let _ = std::fs::remove_file(&path); // silent-ok: best-effort temp patch cleanup
            Err(format!(
                "git diff --binary {base} {child} in {}: {}",
                dir.display(),
                run.stderr.trim()
            ))
        }
    }
}

/// Put the worktree at `dir` back to tree `pre` for `paths`, its own index and refs untouched: a
/// temp index reads `pre` and checks it out, then a `paths` entry absent from `pre` is a file the
/// failed patch added and is deleted. `Err` = the failing step and git's message.
fn restore_tree(dir: &Path, pre: &str, paths: &[String]) -> Result<(), String> {
    let result = restore_with_index(dir, pre, paths);
    if let Err(e) = &result {
        log(
            Level::Error,
            "git: restore failed",
            json!({"op": "merge.restore", "dir": dir.display().to_string(), "tree": pre, "paths": paths.len(), "error": e, "next": "the integration tree needs the owner"}),
        );
    }
    result
}

fn restore_with_index(dir: &Path, pre: &str, paths: &[String]) -> Result<(), String> {
    let git_dir = common::process::git_text(dir, &["rev-parse", "--absolute-git-dir"], &git_opts())
        .map_err(|e| format!("git rev-parse --absolute-git-dir in {}: {e}", dir.display()))?;
    let index = Path::new(git_dir.trim()).join(format!(
        "saengharness-restore-{}-{}.index",
        std::process::id(),
        PATCH_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let index_text = index.to_string_lossy().into_owned();
    let env = [("GIT_INDEX_FILE", index_text.as_str())];
    let indexed = common::process::GitOpts {
        env: &env,
        ..git_opts()
    };
    let result: Result<(), String> = (|| {
        common::process::git_text(dir, &["read-tree", pre], &indexed)
            .map_err(|e| format!("git read-tree {pre} in {}: {e}", dir.display()))?;
        common::process::git_text(dir, &["checkout-index", "-a", "-f"], &indexed)
            .map_err(|e| format!("git checkout-index -a -f in {}: {e}", dir.display()))?;
        for path in paths {
            let in_pre = common::process::git(
                dir,
                &["cat-file", "-e", &format!("{pre}:{path}")],
                &git_opts(),
            )
            .is_ok_and(|run| run.exit_code == Some(0));
            if in_pre {
                continue;
            }
            let file = dir.join(path);
            if let Err(e) = std::fs::remove_file(&file)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(format!("remove {}: {e}", file.display()));
            }
        }
        Ok(())
    })();
    let _ = std::fs::remove_file(&index); // silent-ok: best-effort temp index cleanup, also on error
    result
}

impl Tool for MergeBranch {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: MERGE_BRANCH.into(),
            description: Some(
                "Merge a sub-agent's branch into your work branch (git merge --no-ff), once every work item it owns is accepted (notebook verdict accept). Never into main/master; your tree and its worktree need no uncommitted changes. In a main-only repo it applies the child's uncommitted diff (against its base tree) into your tree as uncommitted changes instead, and neither tree has to be clean. A conflict is aborted: the items read `conflict` and the result names the files to send back to the same agent. In an in-place workspace there is nothing to merge: it marks the agent's accepted items merged and says so.".into(),
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "agent": {"type": "string", "description": "the sub-agent whose branch to merge (its Notebook name, e.g. coder-1)"}
                },
                "required": ["agent"],
                "additionalProperties": false
            }),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            let Some(agent) = text_arg(&input, "agent") else {
                return Err(invalid(
                    MERGE_BRANCH,
                    &[(
                        "agent".into(),
                        "Invalid input: expected a non-empty string".into(),
                    )],
                    None,
                ));
            };
            // Synchronous git, as `agents.rs` runs its worktree checks (a few short calls).
            self.merge(ctx, &agent)
        })
    }
}

pub const MERGE_MAIN: &str = "merge_main";
/// `[orchestrator] merge_main` (`ask|auto|never`), set by the bot; unreadable = `ask`.
pub const MERGE_MAIN_ENV: &str = "SAENGHARNESS_ORCH_MERGE_MAIN";
/// `1` = this repo is main-only (`[orchestrator] main_only_repos` matched it; set by the bot,
/// design main-only-repos D1): [`main_only`].
pub const MAIN_ONLY_ENV: &str = "SAENGHARNESS_ORCH_MAIN_ONLY";
/// The raw `[orchestrator] main_only_repos` entries, newline-joined, so `add_repo` can refuse a
/// main-only extra checkout (the harness cannot read the config; D1).
pub const MAIN_ONLY_REPOS_ENV: &str = "SAENGHARNESS_ORCH_MAIN_ONLY_REPOS";

/// This repo is main-only (`[orchestrator] main_only_repos`, design main-only-repos D1): env
/// `SAENGHARNESS_ORCH_MAIN_ONLY=1`, set by the bot for the thread's repo.
pub fn main_only() -> bool {
    std::env::var(MAIN_ONLY_ENV).is_ok_and(|value| value.trim() == "1")
}

/// The `[orchestrator] main_only_repos` entry `root` matches (D1), `None` = not main-only. One
/// matching rule for the bot resolver and `add_repo`: `common::repo_identity::main_only_entry`.
fn main_only_entry_of(root: &Path) -> Option<String> {
    // silent-ok: unset = no repo is main-only
    let raw = std::env::var(MAIN_ONLY_REPOS_ENV).unwrap_or_default();
    let entries: Vec<String> = raw.split('\n').map(str::to_owned).collect();
    common::repo_identity::main_only_entry(
        root,
        &entries,
        &common::repo_identity::SystemGit::default(),
    )
}

/// Gate kind of the owner's merge question (the bot opens it from the request file).
pub const MERGE_GATE_KIND: &str = "orchestrator_merge";
const REQUEST_FILE: &str = "merge_request.json";
/// The owner's `merge` answer as `<branch>@<head>`, set by the bot from state the agent cannot
/// write (never a session file: the orchestrator could forge it through a shell). Read from this
/// process's own env only; a shell child cannot change it.
pub const MERGE_APPROVED_ENV: &str = "SAENGHARNESS_ORCH_MERGE_APPROVED";
const DONE_FILE: &str = "merge_done.json";
const FAILED_FILE: &str = "merge_failed.json";
/// The bot writes `{branch, head, at}` here on the owner's `keep branch` answer.
const DECLINED_FILE: &str = "merge_declined.json";
/// Lines of command output the ERROR log and the result keep.
const TAIL_LINES: usize = 20;

fn orch_file(session: &Path, name: &str) -> PathBuf {
    session.join("orchestrator").join(name)
}

/// The files `merge_main` leaves in `orchestrator/`; the bot archives them when the task closes.
pub const MERGE_FILES: [&str; 4] = [REQUEST_FILE, DONE_FILE, FAILED_FILE, DECLINED_FILE];

/// `merge_main` landed this task's branch in main (`merge_done.json`): the handover reads
/// `main = merged` from it (`notebook::main_outcome`).
pub fn merge_done(session: &Path) -> Option<Value> {
    read_json(&orch_file(session, DONE_FILE))
}

/// The step-3 merge failed (`merge_failed.json`): the handover reads `main = failed`; a later
/// `merge_done.json` wins (`notebook::main_outcome`).
pub fn merge_failed(session: &Path) -> Option<Value> {
    read_json(&orch_file(session, FAILED_FILE))
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok() // silent-ok: no or corrupt file = no request or approval
}

fn write_orch(session: &Path, name: &str, value: &Value) -> Result<(), String> {
    let path = orch_file(session, name);
    path.parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&path, value.to_string()))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// `merge_main` outcome `name` (`DONE_FILE` / `FAILED_FILE`): the task's own file, or the extra
/// checkout's `landed` entry in `repos.json`.
fn record_outcome(
    session: &Path,
    repo: Option<&Path>,
    name: &str,
    value: &Value,
) -> Result<(), String> {
    let Some(root) = repo else {
        return write_orch(session, name, value);
    };
    let mut repos = read_repos(session);
    repos["landed"][root.display().to_string()] = value.clone();
    write_repos(session, &repos)
}

fn main_refused(kind: &str, why: String) -> Result<String, ToolError> {
    log(
        Level::Warn,
        "orchestrator: merge_main refused",
        json!({"op": MERGE_MAIN, "kind": kind, "reason": why, "next": "main untouched"}),
    );
    Ok(error_message(format!(
        "[BLOCKED] {MERGE_MAIN}: {why} {} {}",
        merge_route(kind),
        guard_tag(GUARD_MERGE)
    )))
}

/// The main worktree of the repo `dir` belongs to (first `git worktree list` entry).
fn main_checkout(dir: &Path) -> Result<PathBuf, String> {
    git(dir, &["worktree", "list", "--porcelain"])?
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("worktree "))
        .map(PathBuf::from)
        .ok_or_else(|| "no main worktree in `git worktree list`".into())
}

/// `git <args>` in `dir` with the env scrub and a deadline (merge 60 s, push 120 s); `Err` = the
/// last [`TAIL_LINES`] lines of the error text.
fn git_timed(dir: &Path, args: &[&str], secs: u64) -> Result<String, String> {
    let opts = common::process::GitOpts {
        scrub_env: true,
        timeout: Some(std::time::Duration::from_secs(secs)),
        ..Default::default()
    };
    common::process::git_text(dir, args, &opts).map_err(|e| {
        let lines: Vec<&str> = e.lines().filter(|l| !l.trim().is_empty()).collect();
        lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n")
    })
}

/// What steps 0-1 of `merge_main` established for step 3.
struct Ready {
    task: super::notebook::TaskInfo,
    /// The integration tree and branch: the task's, or the extra checkout's (`repo`).
    work_dir: PathBuf,
    branch: String,
    /// `Some` = `merge_main {repo}` on this registered extra checkout.
    repo: Option<PathBuf>,
    /// `rule_hook::not_solo_reasons`; non-empty = push the branch, never merge or push main.
    not_solo: Vec<String>,
    /// Empty when `not_solo` is non-empty (never read).
    main_dir: PathBuf,
    main_branch: String,
    head: String,
    mode: String,
}

/// `merge_main` with the mode given (the tool reads it from the env): `ask` records the request
/// and returns (the bot posts the card after the turn, [`approved_merge`] lands it at the next
/// turn's start), `auto` lands at once, `never` refuses (in `prepare`).
pub fn merge_main(ctx: &ToolCtx, mode: &str, repo: Option<&str>) -> Result<String, ToolError> {
    let ready = match prepare(ctx, mode, repo) {
        Ok(r) => r,
        Err(out) => return out,
    };
    if ready.mode == "ask" {
        return ask(ctx, &ready);
    }
    land(ctx, &ready)
}

/// `orchestrator/merge_request.json` exists: the owner has not answered the merge card yet.
pub fn merge_pending(session: &Path) -> bool {
    orch_file(session, REQUEST_FILE).is_file()
}

fn tool_text(out: Result<String, ToolError>) -> String {
    match out {
        Ok(text) | Err(ToolError::Invalid(text) | ToolError::Crash(text)) => text,
    }
}

/// Turn start of an orchestrator turn (`run.rs`): the owner's `merge` answer
/// ([`MERGE_APPROVED_ENV`]) for the pending request runs the whole merge before the first LLM
/// step. `Some(block)` = the `<system>` text to prepend to the prompt; `None` = nothing to say
/// (no approval in the env, or an approval with no request: WARN). The request is deleted after
/// every outcome. A branch that moved since the ask (head differs) is stale: no git write.
/// `merge_declined.json` (the owner chose `keep branch`) wins over the env: no merge, a
/// `[merge_main declined]` block once, the file deleted (the handover reads `main = owner` from
/// the missing `merge_done.json`, not from it).
pub fn approved_merge(ctx: &ToolCtx) -> Option<String> {
    if let Some(block) = declined_block(ctx.session_dir.as_path()) {
        return Some(block);
    }
    let approved = std::env::var(MERGE_APPROVED_ENV).ok()?; // silent-ok: unset = no approval
    let approved = approved.trim();
    if approved.is_empty() {
        return None;
    }
    let session = ctx.session_dir.as_path();
    let Some(request) = read_json(&orch_file(session, REQUEST_FILE)) else {
        log(
            Level::Warn,
            "orchestrator: merge approval without a request",
            json!({"op": MERGE_MAIN, "approved": approved, "next": "nothing merged, no block"}),
        );
        return None;
    };
    let branch = request["branch"].as_str().unwrap_or_default().to_owned(); // silent-ok: a request without it reads stale
    let head = request["head"].as_str().unwrap_or_default().to_owned(); // silent-ok: a request without it reads stale
    let asked_at = request["asked_at"].as_i64().unwrap_or_default(); // silent-ok: shown only
    let repo = request["repo"].as_str().map(str::to_owned);
    let task = super::notebook::load(session).task;
    let (now_branch, work_dir) = match &repo {
        None => (
            common::orchestrator_turn::live_work_branch(&task),
            task.work_dir.clone(),
        ),
        Some(r) => (
            worktree::facts(Path::new(r))
                .and_then(|f| f.branch)
                .unwrap_or_default(), // silent-ok: no branch = stale
            r.clone(),
        ),
    };
    // Read before any git write: a commit since the ask makes the approval stale.
    let now_head = if work_dir.is_empty() {
        String::new()
    } else {
        git(Path::new(&work_dir), &["rev-parse", "HEAD"]).unwrap_or_default() // silent-ok: unreadable = stale
    };
    let fresh = !branch.is_empty()
        && !head.is_empty()
        && approved == format!("{branch}@{head}")
        && now_branch == branch
        && now_head == head;
    let (outcome, block) = if fresh {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let asked = chrono::DateTime::from_timestamp_millis(asked_at).map_or_else(
            || asked_at.to_string(),
            |t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        );
        let waited = (now_ms - asked_at).max(0) / 1000;
        let text = match prepare(ctx, "auto", repo.as_deref()) {
            Ok(ready) => tool_text(land(ctx, &ready)),
            Err(out) => tool_text(out),
        };
        let result: Value = serde_json::from_str(&text).unwrap_or_default(); // silent-ok: a failure text is not JSON
        let outcome = if result["merged"] == true {
            "merged"
        } else if result["merged_unpushed"] == true {
            "merged_unpushed"
        } else if result["branch_pushed"] == true {
            "branch_pushed"
        } else {
            "failed"
        };
        (
            outcome,
            format!(
                "[merge_main ran on the owner's approval] approved by owner, asked {asked}, waited {waited}s, branch {branch}, approved head {head}\n{text}"
            ),
        )
    } else {
        log(
            Level::Warn,
            "orchestrator: merge approval stale",
            json!({"op": MERGE_MAIN, "approved": approved, "repo": repo, "request_branch": branch, "request_head": head, "now_branch": now_branch, "now_head": now_head, "next": "nothing merged, request deleted"}),
        );
        (
            "stale",
            format!(
                "[merge_main not run] the approval was for {approved}, the branch is now at {now_head}: call merge_main again (a new card)"
            ),
        )
    };
    let path = orch_file(session, REQUEST_FILE);
    if let Err(e) = std::fs::remove_file(&path) {
        log(
            Level::Error,
            "orchestrator: merge request not deleted",
            json!({"op": MERGE_MAIN, "path": path.display().to_string(), "error": e.to_string(), "next": "the handover stays blocked until it is removed"}),
        );
    }
    log(
        Level::Info,
        "orchestrator: merge_main on approval",
        json!({"op": MERGE_MAIN, "repo": repo, "branch": branch, "head": head, "tip": now_head, "outcome": outcome}),
    );
    Some(format!("<system>{block}</system>"))
}

/// The `keep branch` block for the turn that follows the owner's answer; deletes the record so it
/// shows once (ERROR when that fails: it would show every turn).
fn declined_block(session: &Path) -> Option<String> {
    let path = orch_file(session, DECLINED_FILE);
    let declined = read_json(&path)?;
    let branch = declined["branch"].as_str().unwrap_or_default(); // silent-ok: shown only
    let head = declined["head"].as_str().unwrap_or_default(); // silent-ok: shown only
    let head8 = head.get(..8).unwrap_or(head);
    let at = declined["at"].as_i64().unwrap_or_default(); // silent-ok: shown only
    let at = chrono::DateTime::from_timestamp_millis(at).map_or_else(
        || at.to_string(),
        |t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    );
    if let Err(e) = std::fs::remove_file(&path) {
        log(
            Level::Error,
            "orchestrator: merge declined not cleared",
            json!({"op": MERGE_MAIN, "path": path.display().to_string(), "error": e.to_string(), "next": "the block shows again next turn"}),
        );
    }
    log(
        Level::Info,
        "orchestrator: merge declined shown",
        json!({"op": MERGE_MAIN, "branch": branch, "head": head}),
    );
    Some(format!(
        "<system>[merge_main declined] the owner chose keep branch for {branch}@{head8} at {at}: main is untouched; hand over and name the branch for the owner.</system>"
    ))
}

/// Steps 0-1: preconditions, mode, catch-up. `repo` = a registered extra checkout's root: its
/// current (non-protected) branch is the integration branch `merge_branch` merged into, read now.
/// `Err` = the tool result.
fn prepare(
    ctx: &ToolCtx,
    mode: &str,
    repo: Option<&str>,
) -> Result<Ready, Result<String, ToolError>> {
    let session = ctx.session_dir.as_path();
    let nb = super::notebook::load(session);
    let task = &nb.task;
    let (work_dir, branch, repo) = match repo {
        None => {
            if task.work_dir.is_empty() || task.work_branch.is_empty() {
                return Err(main_refused("merge:target", 
                    "this task has no integration branch (it runs in the thread's repo); name the branch to merge in your handover.".into(),
                ));
            }
            (
                PathBuf::from(&task.work_dir),
                common::orchestrator_turn::live_work_branch(task),
                None,
            )
        }
        Some(raw) => {
            let Some(root) = registered(session, raw) else {
                let known: Vec<String> = extra_repos(session)
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect();
                return Err(main_refused(
                    "merge:target",
                    format!(
                        "`{raw}` is not a registered extra checkout (registered: {}); register it with add_repo first.",
                        if known.is_empty() {
                            "none".to_owned()
                        } else {
                            known.join(", ")
                        }
                    ),
                ));
            };
            let Some(b) = worktree::facts(&root)
                .and_then(|f| f.branch)
                .filter(|b| !PROTECTED_BRANCHES.contains(&b.as_str()))
            else {
                return Err(main_refused(
                    "merge:target",
                    format!(
                        "{} is not on a work branch (detached or main/master), so it holds no integration branch to land.",
                        root.display()
                    ),
                ));
            };
            if let Err(why) = check_recorded(session, &root, &b, MERGE_MAIN) {
                return Err(main_refused("merge:target", why));
            }
            (root.clone(), b, Some(root))
        }
    };
    let blockers: Vec<String> = nb
        .items
        .iter()
        .filter_map(super::notebook::handover_blocker)
        .collect();
    if !blockers.is_empty() {
        return Err(main_refused(
            "merge:target",
            format!(
                "every item must be merged or closed first: {}.",
                blockers.join("; ")
            ),
        ));
    }
    let base_tree = super::notebook::task_base_tree(&ctx.session_dir);
    if let Err(why) = super::notebook::drift_verdict(&nb, None, base_tree.as_deref()) {
        return Err(main_refused("merge:target", why));
    }
    let (work, branch) = (work_dir.as_path(), branch.as_str());
    if worktree::facts(work).and_then(|f| f.branch).as_deref() != Some(branch) {
        return Err(main_refused(
            "merge:target",
            format!("{} is not a work tree on `{branch}`.", work.display()),
        ));
    }
    // Design main-only-repos D7: the integration tree's changes ARE the payload (nothing is
    // committed on its branch), so only a non-main-only repo needs it clean here.
    let main_only = crate::shell_guard::main_only();
    if !main_only {
        match git(work, &["status", "--porcelain"]) {
            Ok(s) if s.is_empty() => {}
            Ok(s) => {
                return Err(main_refused(
                    "merge:target",
                    format!(
                        "your integration tree has uncommitted changes ({}); commit them first.",
                        s.lines().take(5).collect::<Vec<_>>().join(", ")
                    ),
                ));
            }
            Err(e) => {
                return Err(main_refused(
                    "merge:target",
                    format!("cannot read the status of {}: {e}", work.display()),
                ));
            }
        }
    }
    // D7 step 2, before the mode switch: an integration tree with no change is refused in every
    // mode, so `ask` never posts a card for a land that would commit nothing.
    if main_only && let Err(why) = land_trees(work) {
        return Err(main_refused("merge:target", why));
    }
    let mode = match mode.trim().to_lowercase().as_str() {
        m @ ("auto" | "never") => m.to_owned(),
        _ => "ask".to_owned(),
    };
    // D4: a non-solo repo never gets main merged or pushed; land pushes the branch instead.
    // A repo with no remote at all cannot push anything: its missing origin does not make it
    // shared, so main merges locally as before (two authors still count).
    let not_solo =
        common::rule_hook::push_not_solo_reasons(work, &common::rule_hook::env_owner_emails());
    // A main-only repo lands its patch locally either way (D7 step 5): only the push differs, so
    // the main checkout is resolved below and `land_patch` decides.
    if !not_solo.is_empty() && !main_only {
        if mode == "never" {
            return Err(main_refused(
                "merge:main_owner",
                format!(
                    "`[orchestrator] merge_main = never`: name `{branch}` in your handover; the owner merges it."
                ),
            ));
        }
        let head = git(work, &["rev-parse", "HEAD"]).unwrap_or_default(); // silent-ok: shown and compared only
        return Ok(Ready {
            task: task.clone(),
            work_dir: work_dir.clone(),
            branch: branch.to_owned(),
            repo,
            not_solo,
            main_dir: PathBuf::new(),
            main_branch: String::new(),
            head,
            mode,
        });
    }
    let main_dir = match main_checkout(work) {
        Ok(d) => d,
        Err(e) => {
            return Err(main_refused(
                "merge:target",
                format!("cannot find the main checkout: {e}."),
            ));
        }
    };
    let Some(main_branch) = worktree::facts(&main_dir)
        .and_then(|f| f.branch)
        .filter(|b| PROTECTED_BRANCHES.contains(&b.as_str()))
    else {
        return Err(main_refused(
            "merge:target",
            format!(
                "the main checkout {} is not on main/master.",
                main_dir.display()
            ),
        ));
    };
    match git(
        &main_dir,
        &["status", "--porcelain", "--untracked-files=no"],
    ) {
        Ok(s) if s.is_empty() => {}
        Ok(s) => {
            return Err(main_refused(
                "merge:main_owner",
                format!(
                    "the main checkout {} has uncommitted changes to tracked files ({}); the owner commits or stashes them first.",
                    main_dir.display(),
                    s.lines().take(5).collect::<Vec<_>>().join(", ")
                ),
            ));
        }
        Err(e) => {
            return Err(main_refused(
                "merge:target",
                format!("cannot read the status of {}: {e}", main_dir.display()),
            ));
        }
    }
    if mode == "never" {
        return Err(main_refused(
            "merge:main_owner",
            format!(
                "`[orchestrator] merge_main = never`: name `{branch}` in your handover; the owner merges it."
            ),
        ));
    }
    // Step 1: catch the integration branch up with main. A main-only integration branch has no
    // commits at all, so there is nothing to catch up: its patch is applied 3-way in `land_patch`.
    if !main_only && let Err(error) = git(work, &["merge", "--no-ff", "--no-edit", &main_branch]) {
        let conflicts: Vec<String> = git(work, &["diff", "--name-only", "--diff-filter=U"])
            .unwrap_or_default() // silent-ok: no list = not a conflict
            .lines()
            .map(str::to_owned)
            .collect();
        let aborted = git(work, &["merge", "--abort"]);
        log(
            Level::Warn,
            "orchestrator: merge_main catch-up failed",
            json!({"op": MERGE_MAIN, "branch": branch, "main": main_branch, "conflicts": conflicts, "error": error, "abort_error": aborted.err(), "next": "aborted, nothing merged"}),
        );
        return Err(main_refused(
            if conflicts.is_empty() {
                "merge:target"
            } else {
                "merge:conflict"
            },
            if conflicts.is_empty() {
                format!("catching up with `{main_branch}` failed: {error}.")
            } else {
                format!(
                    "`{main_branch}` moved and conflicts with `{branch}` in {}; the catch-up merge was aborted. Brief a coder (a new item, worktree cut from `{branch}`) to run `git merge {main_branch}`, resolve those files and commit; merge it with merge_branch, then call merge_main again.",
                    conflicts.join(", ")
                )
            },
        ));
    }
    let head = git(work, &["rev-parse", "HEAD"]).unwrap_or_default(); // silent-ok: shown and compared only
    Ok(Ready {
        task: task.clone(),
        work_dir: work_dir.clone(),
        branch: branch.to_owned(),
        repo,
        not_solo,
        main_dir,
        main_branch,
        head,
        mode,
    })
}

/// Step 2, `ask`: record the request; the bot posts the card after the turn.
fn ask(ctx: &ToolCtx, ready: &Ready) -> Result<String, ToolError> {
    let session = ctx.session_dir.as_path();
    let (branch, head) = (ready.branch.as_str(), ready.head.as_str());
    let asked_at = chrono::Utc::now().timestamp_millis();
    let mut request = json!({"branch": branch, "head": head, "asked_at": asked_at});
    if let Some(repo) = &ready.repo {
        request["repo"] = json!(repo);
    }
    // D7 step 6: the card says what lands as one commit on main, with its diffstat.
    if crate::shell_guard::main_only() {
        request["main_only"] = json!(true);
        request["diffstat"] = json!(patch_diffstat(&ready.work_dir));
    }
    if let Err(e) = write_orch(session, REQUEST_FILE, &request) {
        log(
            Level::Error,
            "orchestrator: merge_main request not written",
            json!({"op": MERGE_MAIN, "branch": branch, "head": head, "error": e, "next": "nothing asked"}),
        );
        return main_refused(
            "merge:target",
            format!("cannot record the merge request: {e}"),
        );
    }
    log(
        Level::Info,
        "orchestrator: merge_main asks",
        json!({"op": MERGE_MAIN, "repo": ready.work_dir.display().to_string(), "branch": branch, "head": head, "asked_at": asked_at, "outcome": "asked"}),
    );
    Ok(format!(
        "{MERGE_MAIN}: {branch} is ready ({}); the bot posts the owner's merge card after this turn. End your turn now with a short status: no SAENGHARNESS_GATE line, no notebook handover. When the owner clicks merge, your next turn starts with the merge result.",
        head.chars().take(8).collect::<String>()
    ))
}

/// What `check_main` found: `check` is `ok` (main still `main_head`), `restored` (main was moved back
/// to an ancestor and is set to `main_head` again) or `moved` (anything else, left alone).
struct MainCheck {
    check: &'static str,
    /// `moved` after the CAS could have run: the owner command that restores main.
    fix: Option<String>,
    /// `restored` but the second push failed.
    push_error: Option<String>,
}

/// Reads local main after the push; a moved-back main is put forward again and pushed again when
/// `push_to` is a remote.
fn check_main(
    main_dir: &Path,
    main_branch: &str,
    main_head: &str,
    branch: &str,
    push_to: Option<&str>,
) -> MainCheck {
    let done = |check, fix, push_error| MainCheck {
        check,
        fix,
        push_error,
    };
    let main_ref = format!("refs/heads/{main_branch}");
    let found = match git(main_dir, &["rev-parse", "--verify", "-q", &main_ref]) {
        Ok(f) if f == main_head => return done("ok", None, None),
        Ok(f) => f,
        Err(e) => {
            let error = format!("rev-parse {main_ref}: {e}");
            moved_error(branch, main_head, "", &error, None);
            return done("moved", None, None);
        }
    };
    let fix = format!("git update-ref {main_ref} {main_head} {found}");
    // Only a guard's `update-ref` restore leaves the index at the merged tree; anything else is not ours to fix.
    let cas = git(
        main_dir,
        &["merge-base", "--is-ancestor", &found, main_head],
    )
    .map_err(|_| format!("`{found}` is not an ancestor of main_head"))
    .and_then(|_| {
        git(main_dir, &["diff-index", "--cached", "--quiet", main_head])
            .map_err(|_| "the main checkout's index differs from main_head".to_owned())
    })
    .and_then(|_| git(main_dir, &["update-ref", &main_ref, main_head, &found]));
    if let Err(e) = cas {
        moved_error(branch, main_head, &found, &e, Some(&fix));
        return done("moved", Some(fix), None);
    }
    let push_error =
        push_to.and_then(|remote| git_timed(main_dir, &["push", remote, main_branch], 120).err());
    log(
        Level::Warn,
        "orchestrator: merge_main main moved back",
        json!({"op": MERGE_MAIN, "branch": branch, "main_head": main_head, "found": found, "main_push_error": push_error, "next": "restored"}),
    );
    done("restored", None, push_error)
}

fn moved_error(branch: &str, main_head: &str, found: &str, error: &str, fix: Option<&str>) {
    log(
        Level::Error,
        "orchestrator: merge_main main moved",
        json!({"op": MERGE_MAIN, "branch": branch, "main_head": main_head, "found": found, "error": error, "fix": fix, "next": "owner"}),
    );
}

/// Step 3, non-solo repo (D4): main is never merged or pushed; `git push -u origin <branch>`
/// and record `branch_pushed` for the owner's PR.
fn push_branch(ctx: &ToolCtx, ready: &Ready) -> Result<String, ToolError> {
    let session = ctx.session_dir.as_path();
    let (work, branch, head) = (&ready.work_dir, ready.branch.as_str(), ready.head.as_str());
    let repo_shown = work.display().to_string();
    if let Err(tail) = git_timed(work, &["push", "-u", "origin", branch], 120) {
        log(
            Level::Error,
            "orchestrator: merge_main branch push failed",
            json!({"op": MERGE_MAIN, "repo": repo_shown, "branch": branch, "head": head, "not_solo": ready.not_solo, "tail": tail, "next": "main untouched; handover names the branch for the owner"}),
        );
        let record = json!({"branch": branch, "head": head, "tail": tail, "outcome": "failed"});
        if let Err(e) = record_outcome(session, ready.repo.as_deref(), FAILED_FILE, &record) {
            log(
                Level::Error,
                "orchestrator: merge_main failure not recorded",
                json!({"op": MERGE_MAIN, "repo": repo_shown, "branch": branch, "error": e, "next": "the handover may read owner"}),
            );
        }
        return Ok(error_message(format!(
            "{MERGE_MAIN}: non-solo repo {repo_shown} ({}): main is never merged or pushed here, and `git push -u origin {branch}` failed; hand over with branch `{branch}` for the owner. Last output:\n{tail}\n{}",
            ready.not_solo.join(", "),
            guard_tag(GUARD_MERGE)
        )));
    }
    let pr = format!("open a PR: {branch}");
    let record = json!({"branch": branch, "head": head, "outcome": "branch_pushed", "pr": pr});
    if let Err(e) = record_outcome(session, ready.repo.as_deref(), DONE_FILE, &record) {
        log(
            Level::Error,
            "orchestrator: merge_main not recorded",
            json!({"op": MERGE_MAIN, "repo": repo_shown, "branch": branch, "head": head, "error": e, "next": "branch is pushed; the handover may read owner"}),
        );
    }
    log(
        Level::Info,
        "orchestrator: merge_main",
        json!({"op": MERGE_MAIN, "repo": repo_shown, "branch": branch, "head": head, "not_solo": ready.not_solo, "outcome": "branch_pushed"}),
    );
    Ok(json!({"branch_pushed": true, "repo": repo_shown, "branch": branch, "head": head, "not_solo": ready.not_solo,
              "next": format!("non-solo repo: main untouched, `{branch}` pushed to origin; name it for the owner ({pr}) in your handover")})
    .to_string())
}

/// The one-line diffstat of what a main-only `merge_main` lands: the integration tree's
/// uncommitted change against its HEAD tree (`git diff --shortstat`); "" = nothing to show.
fn patch_diffstat(work: &Path) -> String {
    let Ok((tree, base)) = land_trees(work) else {
        return String::new(); // silent-ok: an unreadable or empty tree = no diffstat on the card
    };
    git(work, &["diff", "--shortstat", &base, &tree]).unwrap_or_default() // silent-ok: no diffstat on the card
}

/// What a main-only `merge_main` lands: `(integration tree, the tree of its HEAD)`. `Err` = the
/// refusal reason: a snapshot or HEAD read failed, or the tree holds no change at all (D7 step 2).
fn land_trees(work: &Path) -> Result<(String, String), String> {
    let tree = common::process::snapshot_tree(work)
        .map_err(|e| format!("cannot snapshot {}: {e}.", work.display()))?;
    let base = git(work, &["rev-parse", "HEAD^{tree}"])
        .map_err(|e| format!("cannot read the HEAD tree of {}: {e}.", work.display()))?;
    if tree == base {
        return Err(format!(
            "nothing to land: {} holds no change against its HEAD tree, so main would get an empty commit.",
            work.display()
        ));
    }
    Ok((tree, base))
}

/// Step 3 in a main-only repo (design main-only-repos D7): the integration tree's uncommitted
/// changes land as ONE commit on main in the main checkout, so the repo's own hooks run on the
/// branch they expect. No commit is made on any other branch and no hook is bypassed. A conflict or
/// a hook rejection restores the main checkout exactly and refuses; the change stays uncommitted in
/// the integration tree for a coder revision.
fn land_patch(ctx: &ToolCtx, ready: &Ready) -> Result<String, ToolError> {
    let session = ctx.session_dir.as_path();
    let task = &ready.task;
    let (main_dir, main_branch) = (&ready.main_dir, ready.main_branch.as_str());
    let (work, branch, head) = (&ready.work_dir, ready.branch.as_str(), ready.head.as_str());
    let repo_shown = work.display().to_string();
    let (tree, base) = match land_trees(work) {
        Ok(trees) => trees,
        Err(why) => return main_refused("merge:target", why),
    };
    let pre = match common::process::snapshot_tree(main_dir) {
        Ok(pre) => pre,
        Err(e) => {
            return main_refused(
                "merge:target",
                format!("cannot snapshot {}: {e}.", main_dir.display()),
            );
        }
    };
    let touched = diff_names(work, &base, &tree);
    let patch = match write_patch(work, &base, &tree) {
        Ok(path) => path.to_string_lossy().into_owned(),
        Err(e) => {
            return main_refused("merge:target", format!("cannot build the patch: {e}."));
        }
    };
    let applied = common::process::git_text(
        main_dir,
        &["apply", "--3way", "--whitespace=nowarn", &patch],
        &git_opts(),
    );
    let _ = std::fs::remove_file(&patch); // silent-ok: best-effort temp patch cleanup
    // Back to `pre` for the main checkout, index included: a failed apply or a rejected commit
    // must leave main exactly as the owner had it. Only the patch's paths are unstaged, so a path
    // staged before the merge keeps its entry.
    let restore = |pre: &str, paths: &[String]| {
        restore_tree(main_dir, pre, paths).and_then(|()| unstage(main_dir, paths))
    };
    if let Err(error) = applied {
        let conflicts: Vec<String> = git(main_dir, &["diff", "--name-only", "--diff-filter=U"])
            .unwrap_or_default() // silent-ok: no list = not a conflict
            .lines()
            .map(str::to_owned)
            .collect();
        let restored = restore(&pre, &touched);
        log(
            Level::Error,
            "orchestrator: merge_main patch failed",
            json!({"op": MERGE_MAIN, "mode": "patch", "branch": branch, "main": main_branch, "base_tree": base, "tree": tree, "pre_tree": pre, "files": touched, "conflicts": conflicts, "error": error,
                   "restore_error": restored.as_ref().err(), "next": if restored.is_ok() { "main restored, nothing committed" } else { "the main checkout needs the owner" }}),
        );
        if let Err(restore_error) = restored {
            return main_refused(
                "merge:target",
                format!(
                    "the patch did not apply ({error}) and restoring {} failed ({restore_error}); the main checkout needs the owner.",
                    main_dir.display()
                ),
            );
        }
        if conflicts.is_empty() {
            return main_refused(
                "merge:target",
                format!(
                    "the patch did not apply into {} ({error}); nothing was committed and main is restored.",
                    main_dir.display()
                ),
            );
        }
        let files = conflicts.join(", ");
        return main_refused(
            "merge:conflict",
            format!(
                "conflict on {files}: the patch from `{branch}` does not apply to `{main_branch}`. Nothing was committed and the main checkout was restored. Brief a coder (a new item, its worktree cut from current `{main_branch}`) to run `git diff --binary {base} {tree} | git apply --3way`, resolve {files}, leave every change uncommitted; merge it with merge_branch, then call merge_main again."
            ),
        );
    }
    // Stage exactly what the patch touched, then ONE commit on main with the repo's hooks ON: no
    // `--no-verify`, no `-c` override (D7 step 4). Those paths go back to HEAD first: `git add`
    // refuses a path `--3way` already staged as deleted (a rename's old name), while the worktree
    // holds the applied result either way.
    let mut paths: Vec<&str> = vec!["--"];
    paths.extend(touched.iter().map(String::as_str));
    let mut reset: Vec<&str> = vec!["reset", "-q"];
    reset.extend_from_slice(&paths);
    let mut add: Vec<&str> = vec!["add"];
    add.extend_from_slice(&paths);
    if let Err(e) = git(main_dir, &reset).and_then(|_| git(main_dir, &add)) {
        let restored = restore(&pre, &touched);
        log(
            Level::Error,
            "orchestrator: merge_main staging failed",
            json!({"op": MERGE_MAIN, "mode": "patch", "branch": branch, "main": main_branch, "tree": tree, "pre_tree": pre, "files": touched, "error": e, "restore_error": restored.as_ref().err(), "next": "main untouched"}),
        );
        return main_refused(
            "merge:target",
            format!(
                "staging the landed paths in {} failed ({e}); nothing was committed and main is restored.",
                main_dir.display()
            ),
        );
    }
    let title = match task.title.trim() {
        "" => branch.to_owned(),
        title => title.to_owned(),
    };
    if let Err(tail) = git_timed(main_dir, &["commit", "-m", &title], 120) {
        let restored = restore(&pre, &touched);
        log(
            Level::Error,
            "orchestrator: merge_main commit rejected",
            json!({"op": MERGE_MAIN, "mode": "patch", "branch": branch, "main": main_branch, "tree": tree, "pre_tree": pre, "files": touched, "title": title, "tail": tail,
                   "restore_error": restored.as_ref().err(), "next": if restored.is_ok() { "main restored; a coder fixes what the hook names" } else { "the main checkout needs the owner" }}),
        );
        if let Err(restore_error) = restored {
            return main_refused(
                "merge:target",
                format!(
                    "the commit was rejected ({tail}) and restoring {} failed ({restore_error}); the main checkout needs the owner.",
                    main_dir.display()
                ),
            );
        }
        return main_refused(
            "merge:hook_rejected",
            format!(
                "`git commit` on `{main_branch}` was rejected by the repo's hook; nothing was committed and the main checkout was restored to its state before the merge, while the change stays uncommitted in {}. Read the hook output, brief a coder (a new item) to fix what it names, merge it with merge_branch, then call merge_main again. Last output:\n{tail}",
                work.display()
            ),
        );
    }
    let main_head = git(main_dir, &["rev-parse", "HEAD"]).unwrap_or_default(); // silent-ok: shown only
    // D7 step 5: a solo repo pushes main; a non-solo one leaves the commit local for the owner.
    // Push only when main tracks a remote, as the branch path does (a repo with no origin has
    // nothing to push and is not a failed push).
    let mut pushed = if ready.not_solo.is_empty() {
        "no upstream".to_owned()
    } else {
        "owner".to_owned()
    };
    let mut push_error = None;
    let remote = git(
        main_dir,
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            &format!("{main_branch}@{{u}}"),
        ],
    )
    .ok() // silent-ok: no upstream = nothing to push
    .map(|_| {
        git(
            main_dir,
            &["config", "--get", &format!("branch.{main_branch}.remote")],
        )
        .unwrap_or_else(|_| "origin".into()) // silent-ok: tracking without the key reads origin
    });
    if let Some(remote) = remote.as_deref().filter(|_| ready.not_solo.is_empty()) {
        match git_timed(main_dir, &["push", remote, main_branch], 120) {
            Ok(_) => pushed = "yes".into(),
            Err(tail) => {
                log(
                    Level::Error,
                    "orchestrator: merge_main push failed",
                    json!({"op": MERGE_MAIN, "mode": "patch", "branch": branch, "main": main_branch, "remote": remote, "main_head": main_head, "tail": tail, "next": "main keeps the commit; handover merged_unpushed, owner pushes by hand"}),
                );
                pushed = "failed".into();
                push_error = Some(tail);
            }
        }
    }
    // D7 step 7: the integration worktree and its never-committed branch go; the owner's main
    // checkout stays. Its change now lives on main, so the tree goes back to its HEAD tree first
    // (`git worktree remove` refuses a dirty tree).
    let mut cleanup = Vec::new();
    if ready.repo.is_none() {
        match restore_tree(work, &base, &touched).and_then(|()| unstage(work, &touched)) {
            Ok(()) => {}
            Err(e) => {
                log(
                    Level::Error,
                    "orchestrator: merge_main integration tree not cleared",
                    json!({"op": MERGE_MAIN, "mode": "patch", "branch": branch, "dir": task.work_dir, "tree": base, "files": touched, "error": e, "next": "worktree and branch left for the owner"}),
                );
                cleanup.push(format!("worktree kept: tree not cleared: {e}"));
            }
        }
    }
    if ready.repo.is_none() && cleanup.is_empty() {
        match common::worktree_include::unlink_links(main_dir, Path::new(&task.work_dir)) {
            Ok(unlinked) if !unlinked.is_empty() => log(
                Level::Info,
                "orchestrator: merge_main unlinked include links",
                json!({"op": MERGE_MAIN, "mode": "patch", "dir": task.work_dir, "unlinked": unlinked}),
            ),
            Ok(_) => {}
            Err(e) => {
                log(
                    Level::Error,
                    "orchestrator: merge_main include link not removed",
                    json!({"op": MERGE_MAIN, "mode": "patch", "branch": branch, "dir": task.work_dir, "error": e, "next": "worktree and branch left for the owner"}),
                );
                cleanup.push(format!("worktree kept: link not removed: {e}"));
            }
        }
        if cleanup.is_empty() {
            for args in [
                vec!["worktree", "remove", task.work_dir.as_str()],
                vec!["branch", "-d", branch],
            ] {
                if let Err(e) = git_timed(main_dir, &args, 60) {
                    cleanup.push(format!("git {}: {e}", args.join(" ")));
                }
            }
        }
    }
    if !cleanup.is_empty() {
        log(
            Level::Warn,
            "orchestrator: merge_main cleanup incomplete",
            json!({"op": MERGE_MAIN, "mode": "patch", "branch": branch, "dir": task.work_dir, "errors": cleanup, "next": "worktree or branch left for the owner"}),
        );
    }
    let outcome = if push_error.is_some() {
        "merged_unpushed"
    } else {
        "landed"
    };
    let done = json!({"branch": branch, "head": head, "main_head": main_head, "tree": tree, "pushed": pushed, "mode": "patch", "outcome": outcome});
    let recorded =
        record_outcome(session, ready.repo.as_deref(), DONE_FILE, &done).and_then(|()| {
            if ready.repo.is_some() {
                return Ok(());
            }
            let mut cleared = task.clone();
            (cleared.work_dir, cleared.work_branch) = (String::new(), String::new());
            common::orchestrator_turn::write(session, &cleared).map_err(|e| e.to_string())
        });
    if let Err(e) = &recorded {
        log(
            Level::Error,
            "orchestrator: merge_main not recorded",
            json!({"op": MERGE_MAIN, "repo": repo_shown, "branch": branch, "main_head": main_head, "error": e, "next": "main has the commit; the handover may read owner"}),
        );
    }
    log(
        Level::Info,
        "orchestrator: merge_main",
        json!({"op": MERGE_MAIN, "mode": "patch", "repo": repo_shown, "branch": branch, "head": head, "main_head": main_head, "tree": tree, "files": touched.len(), "pushed": pushed, "cleanup": cleanup, "outcome": outcome}),
    );
    let next = if push_error.is_some() {
        format!(
            "main has the commit but the push failed; tell the owner to push `{main_branch}` by hand. Call notebook handover now."
        )
    } else if ready.not_solo.is_empty() {
        "call notebook handover now; the integration worktree may be gone, run no commands in it"
            .to_owned()
    } else {
        format!(
            "main committed locally, owner pushes (non-solo repo: {}); call notebook handover now",
            ready.not_solo.join(", ")
        )
    };
    if let Some(error) = push_error {
        return Ok(json!({"merged_unpushed": true, "mode": "patch", "branch": branch, "head": head, "main_head": main_head, "pushed": pushed, "push_error": error, "cleanup": cleanup, "next": next})
            .to_string());
    }
    Ok(json!({"merged": true, "mode": "patch", "branch": branch, "head": head, "main_head": main_head, "tree": tree, "files": touched, "pushed": pushed, "cleanup": cleanup, "next": next})
        .to_string())
}

/// Step 3: merge in the main checkout, push, clean up, record.
fn land(ctx: &ToolCtx, ready: &Ready) -> Result<String, ToolError> {
    if crate::shell_guard::main_only() {
        return land_patch(ctx, ready);
    }
    if !ready.not_solo.is_empty() {
        return push_branch(ctx, ready);
    }
    let session = ctx.session_dir.as_path();
    let task = &ready.task;
    let (main_dir, main_branch) = (&ready.main_dir, ready.main_branch.as_str());
    let (branch, head) = (ready.branch.as_str(), ready.head.as_str());
    let repo_shown = ready.work_dir.display().to_string();
    let failed = |tail: &str| -> Result<String, ToolError> {
        let mid = git(main_dir, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok();
        let aborted = mid.then(|| git(main_dir, &["merge", "--abort"]));
        log(
            Level::Error,
            "orchestrator: merge_main failed",
            json!({"op": MERGE_MAIN, "repo": repo_shown, "branch": branch, "head": head, "tail": tail,
                   "abort_error": aborted.and_then(Result::err), "next": "hand over with handed_to_owner"}),
        );
        let record = json!({"branch": branch, "head": head, "tail": tail, "outcome": "failed"});
        if let Err(e) = record_outcome(session, ready.repo.as_deref(), FAILED_FILE, &record) {
            log(
                Level::Error,
                "orchestrator: merge_main failure not recorded",
                json!({"op": MERGE_MAIN, "branch": branch, "head": head, "error": e, "next": "the handover may read owner"}),
            );
        }
        Ok(error_message(format!(
            "{MERGE_MAIN}: `git merge --no-ff {branch}` failed; hand over with branch `{branch}` for the owner. Last output:\n{tail}\n{}",
            guard_tag(GUARD_MERGE)
        )))
    };
    if let Err(tail) = git_timed(main_dir, &["merge", "--no-ff", "--no-edit", branch], 60) {
        return failed(&tail);
    }
    if git(main_dir, &["merge-base", "--is-ancestor", head, "HEAD"]).is_err() {
        return failed(&format!(
            "`{branch}` ({head}) is not in main after the merge"
        ));
    }
    let main_head = git(main_dir, &["rev-parse", "HEAD"]).unwrap_or_default(); // silent-ok: shown only
    // Push only when main tracks a remote; a failed push keeps the merge on local main.
    let upstream = git(
        main_dir,
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            &format!("{main_branch}@{{u}}"),
        ],
    )
    .ok(); // silent-ok: no upstream = nothing to push
    let remote = upstream.as_ref().map(|_| {
        git(
            main_dir,
            &["config", "--get", &format!("branch.{main_branch}.remote")],
        )
        .unwrap_or_else(|_| "origin".into()) // silent-ok: tracking without the key reads origin
    });
    let mut pushed = "no upstream".to_owned();
    let mut push_error = None;
    if let Some(remote) = &remote {
        match git_timed(main_dir, &["push", remote, main_branch], 120) {
            Ok(_) => pushed = "yes".into(),
            Err(tail) => {
                log(
                    Level::Error,
                    "orchestrator: merge_main push failed",
                    json!({"op": MERGE_MAIN, "branch": branch, "main": main_branch, "remote": remote, "main_head": main_head, "tail": tail, "next": "main keeps the merge; handover merged_unpushed, owner pushes by hand"}),
                );
                pushed = "failed".into();
                push_error = Some(tail);
            }
        }
    }
    // Another process (a guard's restore) may have moved local main during the push: put it back.
    let MainCheck {
        check: main_check,
        fix: owner_fix,
        push_error: main_push_error,
    } = check_main(
        main_dir,
        main_branch,
        &main_head,
        branch,
        remote.as_deref().filter(|_| push_error.is_none()),
    );
    let mut cleanup = Vec::new();
    // An extra checkout is the owner's registered tree: landed, it stays (no worktree or branch
    // removal); the task's own integration worktree goes.
    let mut steps: Vec<Vec<String>> = if ready.repo.is_some() {
        Vec::new()
    } else {
        vec![
            vec!["worktree".into(), "remove".into(), task.work_dir.clone()],
            vec!["branch".into(), "-d".into(), branch.into()],
        ]
    };
    if let Some(remote) = remote.filter(|r| {
        ready.repo.is_none()
            && git(
                main_dir,
                &[
                    "rev-parse",
                    "-q",
                    "--verify",
                    &format!("refs/remotes/{r}/{branch}"),
                ],
            )
            .is_ok()
    }) {
        steps.push(vec![
            "push".into(),
            remote,
            "--delete".into(),
            branch.into(),
        ]);
    }
    // D6: `git worktree remove` follows a `.worktreeinclude` dir link into main's tree, so the
    // links go first; one left = keep the worktree and its checked-out branch.
    if ready.repo.is_none() {
        match common::worktree_include::unlink_links(main_dir, Path::new(&task.work_dir)) {
            Ok(unlinked) if !unlinked.is_empty() => log(
                Level::Info,
                "orchestrator: merge_main unlinked include links",
                json!({"op": MERGE_MAIN, "dir": task.work_dir, "unlinked": unlinked}),
            ),
            Ok(_) => {}
            Err(e) => {
                log(
                    Level::Error,
                    "orchestrator: merge_main include link not removed",
                    json!({"op": MERGE_MAIN, "branch": branch, "dir": task.work_dir, "error": e, "next": "worktree and branch left for the owner"}),
                );
                steps.retain(|s| s[0] != "worktree" && s[0] != "branch");
                cleanup.push(format!("worktree kept: link not removed: {e}"));
            }
        }
    }
    for step in steps {
        let args: Vec<&str> = step.iter().map(String::as_str).collect();
        let secs = if args[0] == "push" { 120 } else { 60 };
        if let Err(e) = git_timed(main_dir, &args, secs) {
            cleanup.push(format!("git {}: {e}", args.join(" ")));
        }
    }
    if !cleanup.is_empty() {
        log(
            Level::Warn,
            "orchestrator: merge_main cleanup incomplete",
            json!({"op": MERGE_MAIN, "branch": branch, "dir": task.work_dir, "errors": cleanup, "next": "worktree or branch left for the owner"}),
        );
    }
    let outcome = if push_error.is_some() {
        "merged_unpushed"
    } else {
        "landed"
    };
    let done = json!({"branch": branch, "head": head, "main_head": main_head, "pushed": pushed, "main_check": main_check, "main_push_error": main_push_error, "outcome": outcome});
    let recorded =
        record_outcome(session, ready.repo.as_deref(), DONE_FILE, &done).and_then(|()| {
            if ready.repo.is_some() {
                return Ok(());
            }
            let mut cleared = task.clone();
            (cleared.work_dir, cleared.work_branch) = (String::new(), String::new());
            common::orchestrator_turn::write(session, &cleared).map_err(|e| e.to_string())
        });
    if let Err(e) = &recorded {
        log(
            Level::Error,
            "orchestrator: merge_main not recorded",
            json!({"op": MERGE_MAIN, "repo": repo_shown, "branch": branch, "main_head": main_head, "error": e, "next": "main is merged; the handover may read owner"}),
        );
    }
    log(
        Level::Info,
        "orchestrator: merge_main",
        json!({"op": MERGE_MAIN, "repo": repo_shown, "branch": branch, "head": head, "main_head": main_head, "pushed": pushed, "main_check": main_check, "main_push_error": main_push_error, "outcome": outcome}),
    );
    let mut next = String::from(if ready.repo.is_some() {
        "land every other registered repo (merge_main {repo}) or name it as left, then call notebook handover"
    } else {
        "call notebook handover now; the integration worktree may be gone, run no commands in it"
    });
    if let Some(fix) = owner_fix {
        next += &format!(
            ". Local `{main_branch}` was moved by another process and not restored; tell the owner to run `{fix}`"
        );
    }
    if main_push_error.is_some() {
        next += &format!(
            ". Local `{main_branch}` was moved back and restored, but the second push failed; tell the owner to compare `git rev-parse <remote>/{main_branch}` with main_head and push `{main_branch}` by hand if they differ"
        );
    }
    if let Some(error) = push_error {
        return Ok(json!({"merged_unpushed": true, "branch": branch, "head": head, "main_head": main_head, "push_error": error, "main_check": main_check, "main_push_error": main_push_error, "cleanup": cleanup,
                         "next": format!("main has the merge but the push failed; tell the owner to push `{main_branch}` by hand. {next}")})
        .to_string());
    }
    Ok(json!({"merged": true, "branch": branch, "head": head, "main_head": main_head, "pushed": pushed, "main_check": main_check, "main_push_error": main_push_error, "cleanup": cleanup, "next": next})
    .to_string())
}

/// `merge_main {repo?}`.
pub struct MergeMain;

impl Tool for MergeMain {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: MERGE_MAIN.into(),
            description: Some(
                "Bring your integration branch into main once every item is merged or closed and the drift review passed: catches the branch up with main, then (per [orchestrator] merge_main) records the request for the owner (ask: end your turn, the bot posts the merge card, your next turn starts with the merge result; no gate line, no handover yet), merges at once (auto) or refuses (never). Needs clean trees and the main checkout on main/master. repo: a registered extra checkout's root (lands its current branch); omit for the task's own branch. A non-solo repo never touches main: it pushes the branch for the owner's PR (branch_pushed). In a main-only repo the integration tree's uncommitted changes land as ONE commit on main in the main checkout (its hooks run there, never bypassed); a hook rejection or a conflict restores the main checkout and refuses. In an in-place workspace it is refused: commit at handover per the repo's rules.".into(),
            ),
            parameters: json!({"type": "object", "properties": {"repo": {"type": "string"}}, "additionalProperties": false}),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            if crate::shell_guard::in_place() {
                log(
                    Level::Info,
                    "orchestrator: merge_main refused in place",
                    json!({"op": MERGE_MAIN, "workspace": "in_place", "next": "commit at handover"}),
                );
                return Ok(error_message(format!(
                    "[BLOCKED] {MERGE_MAIN}: in-place: no integration branch; commit at handover per the repo's rules. {}",
                    guard_tag(GUARD_WORKSPACE)
                )));
            }
            let mode = std::env::var(MERGE_MAIN_ENV).unwrap_or_default(); // silent-ok: unset = ask
            merge_main(ctx, &mode, text_arg(&input, "repo").as_deref())
        })
    }
}

/// `add_repo {path}`.
pub struct AddRepo;

fn add_refused(path: &str, why: String) -> Result<String, ToolError> {
    log(
        Level::Warn,
        "orchestrator: repo not added",
        json!({"op": ADD_REPO, "path": path, "reason": why, "next": "no extra checkout"}),
    );
    Ok(error_message(format!("{ADD_REPO}: {why}")))
}

impl AddRepo {
    fn add(&self, ctx: &ToolCtx, raw: &str) -> Result<String, ToolError> {
        let path = Path::new(raw);
        if !path.is_absolute() {
            return add_refused(raw, "expected an absolute checkout root.".into());
        }
        let Some(repo) = worktree::facts(path) else {
            return add_refused(raw, "not a git checkout (or it does not exist).".into());
        };
        // silent-ok: an uncanonicalizable path is not the root; the refusal names the root
        if path.canonicalize().ok().as_deref() != Some(repo.toplevel.as_path()) {
            return add_refused(
                raw,
                format!(
                    "not a checkout root; its root is {}.",
                    repo.toplevel.display()
                ),
            );
        }
        if worktree::facts(&ctx.cwd).is_some_and(|own| own.common_dir == repo.common_dir) {
            return add_refused(
                raw,
                "this is the thread's own repo: its worktrees need no registration.".into(),
            );
        }
        // A main-only checkout takes no extra checkout in v1 (design main-only-repos D1); the
        // added checkout decides, not the thread's repo.
        if let Some(entry) = main_only_entry_of(&repo.toplevel) {
            return add_refused(
                raw,
                format!(
                    "{} is main-only; not supported for an extra checkout in v1 (entry `{entry}`) {}",
                    repo.toplevel.display(),
                    guard_tag(GUARD_MERGE)
                ),
            );
        }
        let session = ctx.session_dir.as_path();
        let mut repos = read_repos(session);
        let mut list = listed(&repos);
        let key = repo.toplevel.display().to_string();
        // The branch merge_branch and merge_main {repo} later require (D4); null = detached.
        repos["branch"][key.as_str()] = json!(repo.branch);
        // The same root again: only its recorded branch is updated.
        if list.contains(&repo.toplevel) {
            if let Err(e) = write_repos(session, &repos) {
                log(
                    Level::Error,
                    "orchestrator: repos file not written",
                    json!({"op": ADD_REPO, "repo": key, "branch": repo.branch, "error": e, "next": "recorded branch unchanged"}),
                );
                return add_refused(raw, format!("cannot record it: {e}."));
            }
            log(
                Level::Info,
                "orchestrator: repo branch recorded",
                json!({"op": ADD_REPO, "repo": key, "branch": repo.branch, "outcome": "updated"}),
            );
            return Ok(json!({"repo": "extra", "path": repo.toplevel, "branch": repo.branch, "updated": true}).to_string());
        }
        // A duplicate (same repo, another of its work trees) is refused; the tool result names it.
        if let Some(dup) = list
            .iter()
            .find(|e| worktree::facts(e).is_some_and(|f| f.common_dir == repo.common_dir))
        {
            return add_refused(raw, format!("already registered: {}.", dup.display()));
        }
        let max = extra_repos_max();
        if list.len() >= max {
            return add_refused(
                raw,
                format!(
                    "at most {max} extra checkouts per task (`[orchestrator] extra_repos_max`); registered: {}.",
                    list.iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            );
        }
        list.push(repo.toplevel.clone());
        repos["extra"] = json!(list);
        if let Err(e) = write_repos(session, &repos) {
            log(
                Level::Error,
                "orchestrator: repos file not written",
                json!({"op": ADD_REPO, "repo": repo.toplevel.display().to_string(), "error": e, "next": "no extra checkout"}),
            );
            return add_refused(raw, format!("cannot record it: {e}."));
        }
        log(
            Level::Info,
            "orchestrator: repo added",
            json!({"op": ADD_REPO, "repo": repo.toplevel.display().to_string(), "branch": repo.branch, "count": list.len(), "max": max}),
        );
        Ok(json!({
            "repo": "extra",
            "path": repo.toplevel,
            "branch": repo.branch,
            "next": "give a child a worktree of it (git -C <path> worktree add <dir> -b <branch> HEAD), then agent {cwd: \"<dir>\", brief}; merge_branch merges into that checkout's current branch; merge_main {repo: <path>} lands it."
        })
        .to_string())
    }
}

impl Tool for AddRepo {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: ADD_REPO.into(),
            description: Some(
                "Register one more git checkout the owner approved for this task (absolute root path), so a sub-agent may work in a worktree of it. Up to [orchestrator] extra_repos_max per task (default 3), no duplicates; cleared at handover.".into(),
            ),
            parameters: json!({
                "type": "object",
                "properties": {"path": {"type": "string", "description": "absolute path of the checkout root the owner approved"}},
                "required": ["path"],
                "additionalProperties": false
            }),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            let Some(path) = text_arg(&input, "path") else {
                return Err(invalid(
                    ADD_REPO,
                    &[(
                        "path".into(),
                        "Invalid input: expected a non-empty string".into(),
                    )],
                    None,
                ));
            };
            self.add(ctx, &path)
        })
    }
}
