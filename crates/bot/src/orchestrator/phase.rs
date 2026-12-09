//! The orchestrator thread's task phase (ROADMAP M7 7c, §State machines; docs/orchestrator.md#phase).
//! The bot owns it because the design gate is bot-side.
//!
//! One source: `<session dir>/orchestrator/turn.json` ([`common::orchestrator_turn`]), which the
//! harness reads into the Notebook `task`. Moves: the owner's message starts a task (`idle` →
//! `intake`); a turn that opens a design gate (kind [`DESIGN_GATE_KIND`]) → `design`; the owner's approve
//! → `implementing` with `base_sha` = `HEAD`; any other answer stays in `design`. O.M7d: after
//! the turn, the harness's `orchestrator/handover.json` (`notebook handover`) moves the task to
//! `handover` and closes it ([`on_turn_end`]): the task files go to `orchestrator/history/`, the
//! phase back to `idle`, so the owner's next message starts a fresh task.

use std::path::Path;

use common::orchestrator_turn::Task;

/// `[orchestrator] main_only_repos` marks `repo` main-only (docs/designs/main-only-repos.md D1),
/// the ONE resolver: `bot::harness::orchestrator_env` passes the answer to the harness and the raw
/// entries for `add_repo`. Matching rule: `common::repo_identity::main_only_entry`. INFO
/// `op=orchestrator.main_only`.
pub fn main_only(repo: &Path, settings: &common::config::Settings) -> bool {
    let entries = settings.list(common::config::keys::ORCHESTRATOR_MAIN_ONLY_REPOS);
    let matched = common::repo_identity::main_only_entry(
        repo,
        &entries,
        &common::repo_identity::SystemGit::default(),
    );
    tracing::info!(
        op = "orchestrator.main_only",
        repo = %repo.display(),
        matched = matched.as_deref().unwrap_or("none"),
        "orchestrator: main-only resolved"
    );
    matched.is_some()
}

/// `gates.kind` of the orchestrator's design-approval gate.
pub const DESIGN_GATE_KIND: &str = "orchestrator_design";
/// `gates.kind` of the `merge_main` card (`harness::tools::merge::MERGE_GATE_KIND`).
pub const MERGE_GATE_KIND: &str = "orchestrator_merge";

/// Where an orchestrator thread's task stands. Storage name = [`Phase::as_str`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    Intake,
    Design,
    Implementing,
    Handover,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Intake => "intake",
            Phase::Design => "design",
            Phase::Implementing => "implementing",
            Phase::Handover => "handover",
        }
    }

    /// A stored name; `""` reads `idle`; `None` = unknown.
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim() {
            "" | "idle" => Some(Phase::Idle),
            "intake" => Some(Phase::Intake),
            "design" => Some(Phase::Design),
            "implementing" => Some(Phase::Implementing),
            "handover" => Some(Phase::Handover),
            _ => None,
        }
    }
}

/// A gate kind the design rule answers.
pub fn is_design_kind(kind: &str) -> bool {
    kind == DESIGN_GATE_KIND
}

/// Title cap (chars) of a task opened from the owner's message.
const TITLE_CHARS: usize = 120;

/// The task's in-place drift base (`turn.json` field `base_tree`, design thread-settings P3): the
/// tree snapshot taken at intake, owner's uncommitted edits included; "" = none (worktree task).
pub fn base_tree(session_dir: &Path) -> String {
    std::fs::read_to_string(common::orchestrator_turn::path(session_dir))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["base_tree"].as_str().map(str::to_owned))
        .unwrap_or_default() // silent-ok: no file or no field = no base tree; `state` logs a corrupt file
}

/// `task` plus `base_tree` into `turn.json`, atomically (temp + rename).
// ponytail: `common::orchestrator_turn::Task` has no `base_tree` field yet (outside the bot);
// the bot carries it in the JSON itself. Move it into `Task` when common gains the field.
fn write_task(session_dir: &Path, task: &Task, base_tree: &str) -> std::io::Result<()> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = common::orchestrator_turn::path(session_dir);
    let mut value = serde_json::to_value(task).map_err(std::io::Error::other)?;
    if !base_tree.is_empty() {
        value["base_tree"] = base_tree.into();
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!(
        "json.tmp-bot-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let text = serde_json::to_vec_pretty(&value).map_err(std::io::Error::other)?;
    let written = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp); // silent-ok: best-effort temp cleanup; the write error is returned
    }
    written
}

/// Store `task`, logging the move (`from` → its phase). `false` = the write failed (logged). The
/// stored `base_tree` stays until the task goes back to `idle`.
fn store(session_dir: &Path, from: &str, task: &Task) -> bool {
    let keep = if phase_of(task) == Phase::Idle {
        String::new()
    } else {
        base_tree(session_dir)
    };
    store_tree(session_dir, from, task, &keep)
}

fn store_tree(session_dir: &Path, from: &str, task: &Task, base_tree: &str) -> bool {
    match write_task(session_dir, task, base_tree) {
        Ok(()) => {
            tracing::info!(op = "orchestrator.phase", dir = %session_dir.display(), from, to = %task.phase, design_doc = %task.design_doc, base_sha = %task.base_sha, base_tree, "orchestrator: phase changed");
            true
        }
        Err(error) => {
            tracing::error!(op = "orchestrator.phase", dir = %session_dir.display(), from, to = %task.phase, %error, next = "phase unchanged on disk", "orchestrator: phase not stored");
            false
        }
    }
}

fn phase_of(task: &Task) -> Phase {
    // silent-ok: an unknown stored name reads idle; the next owner message starts a task over it
    Phase::parse(&task.phase).unwrap_or_default()
}

/// The thread's task (the ONE resolver); `None` = no task file.
pub fn state(session_dir: &Path) -> Option<Task> {
    common::orchestrator_turn::read(session_dir)
}

/// No open task (no file, or phase `idle`): a workspace switch is allowed (thread-settings P10).
pub fn is_idle(session_dir: &Path) -> bool {
    state(session_dir).is_none_or(|t| phase_of(&t) == Phase::Idle)
}

/// The owner's message on an orchestrator thread: an `idle` (or absent) task becomes `intake`
/// titled with the message's first line. `Some` = the phase moved.
pub fn on_owner_turn(session_dir: &Path, prompt: &str) -> Option<Phase> {
    on_owner_turn_in(session_dir, prompt, None)
}

/// [`on_owner_turn`] for a thread bound to `repo`: when the repo is a git work tree on
/// `main`/`master`, the task gets its own integration worktree and branch (D1,
/// docs/orchestrator.md#phase) under `common::worktree_gc::wt_root(<main worktree>)`. An open
/// task whose `work_dir` is gone or was dropped at a turn end ([`on_turn_end`]) gets a fresh one
/// (phase unchanged, returns `None`).
pub fn on_owner_turn_in(session_dir: &Path, prompt: &str, repo: Option<&Path>) -> Option<Phase> {
    on_owner_turn_at(
        session_dir,
        prompt,
        repo,
        crate::thread_settings::Workspace::Worktree,
    )
}

/// [`on_owner_turn_in`] with the thread's resolved workspace. In place (thread-settings P3/P9):
/// no integration worktree ever; a new task stores `base_tree` = a snapshot of the repo's tree
/// (uncommitted edits included) as its drift base.
pub fn on_owner_turn_at(
    session_dir: &Path,
    prompt: &str,
    repo: Option<&Path>,
    workspace: crate::thread_settings::Workspace,
) -> Option<Phase> {
    let in_place = workspace == crate::thread_settings::Workspace::InPlace;
    let task = state(session_dir).unwrap_or_default(); // silent-ok: no file = idle
    if phase_of(&task) != Phase::Idle {
        if !in_place {
            ensure_integration(session_dir, &task, repo);
        }
        return None;
    }
    let (work_dir, work_branch) = if in_place {
        (String::new(), String::new())
    } else {
        repo.and_then(integration_worktree).unwrap_or_default() // silent-ok: integration_worktree logs; none = the thread's repo
    };
    let tree = match repo.filter(|_| in_place) {
        Some(repo) if !is_git_work_tree(repo) => {
            tracing::info!(op = "orchestrator.workspace", in_place, repo = %repo.display(), reason = "not a git repo", next = "no base_tree", "orchestrator: in-place tree snapshot skipped");
            String::new()
        }
        Some(repo) => {
            let tree = common::process::snapshot_tree(repo);
            let branch = git_in(repo, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default(); // silent-ok: branch is a log field only
            match &tree {
                Ok(sha) => {
                    tracing::info!(op = "orchestrator.workspace", in_place, repo = %repo.display(), base_tree = %sha, branch = %branch, "orchestrator: in-place task, tree snapshot stored");
                }
                Err(error) => {
                    tracing::error!(op = "orchestrator.workspace", in_place, repo = %repo.display(), branch = %branch, %error, next = "no base_tree; drift falls back to the branch base", "orchestrator: in-place tree snapshot failed");
                }
            }
            tree.unwrap_or_default() // silent-ok: ERROR logged above
        }
        None => String::new(),
    };
    let title = prompt
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default() // silent-ok: an empty prompt opens an untitled task
        .chars()
        .take(TITLE_CHARS)
        .collect();
    let next = Task {
        title,
        phase: Phase::Intake.as_str().into(),
        work_dir,
        work_branch,
        ..Task::default()
    };
    if store_tree(session_dir, &task.phase, &next, &tree) {
        return Some(Phase::Intake);
    }
    // The task was not stored: nothing would ever remove the fresh worktree and branch.
    if let Some(main) = repo.filter(|_| !next.work_dir.is_empty()) {
        // unlink_links logs its own ERROR; Err keeps the worktree (never --force over a link).
        // Read before the worktree goes: a removed tree falls back to the recorded name.
        let branch = common::orchestrator_turn::live_work_branch(&next);
        let removed = common::worktree_include::unlink_links(main, Path::new(&next.work_dir))
            .and_then(|_| git_in(main, &["worktree", "remove", "--force", &next.work_dir]))
            .and_then(|_| git_in(main, &["branch", "-D", &branch]));
        if let Err(error) = removed {
            tracing::error!(op = "orchestrator.worktree", dir = %next.work_dir, %branch, %error, next = "worktree and branch left for the owner", "orchestrator: integration worktree not cleaned after a failed task store");
        }
    }
    None
}

/// True when `dir` is inside a git work tree (false for a plain folder).
fn is_git_work_tree(dir: &Path) -> bool {
    git_in(dir, &["rev-parse", "--is-inside-work-tree"]).is_ok_and(|s| s.trim() == "true")
}

pub(crate) fn git_in(dir: &Path, args: &[&str]) -> Result<String, String> {
    let opts = common::process::GitOpts {
        scrub_env: true,
        timeout: Some(std::time::Duration::from_secs(60)),
        ..Default::default()
    };
    common::process::git_text(dir, args, &opts)
}

/// An open task with no live `work_dir` on a repo on main gets a fresh integration worktree,
/// stored in `turn.json` (phase unchanged).
fn ensure_integration(session_dir: &Path, task: &Task, repo: Option<&Path>) {
    if !task.work_dir.is_empty() && Path::new(&task.work_dir).is_dir() {
        return;
    }
    let Some((work_dir, work_branch)) = repo.and_then(integration_worktree) else {
        return; // silent-ok: integration_worktree logs; none = the turn runs in the repo
    };
    let next = Task {
        work_dir,
        work_branch,
        ..task.clone()
    };
    if store(session_dir, &task.phase, &next) {
        tracing::info!(op = "orchestrator.worktree", dir = %session_dir.display(), phase = %task.phase, old = %task.work_dir, work_dir = %next.work_dir, "orchestrator: integration worktree ensured");
        return;
    }
    // Not stored: nothing would ever remove the fresh (clean, commit-free) worktree.
    remove_empty_integration(session_dir, &next);
}

/// The worktree root of `repo`: `wt_root` of its MAIN worktree. `repo` itself when it is the
/// main one (keeps its path form); a linked worktree resolves to the main one, never
/// `<repo>-wt/<repo>-wt`.
fn root_of(repo: &Path) -> std::path::PathBuf {
    let dir = git_in(repo, &["rev-parse", "--git-dir"]);
    let common_dir = git_in(repo, &["rev-parse", "--git-common-dir"]);
    let main = match (dir, common_dir) {
        (Ok(d), Ok(c)) if d != c => {
            common::worktree_gc::main_worktree(repo).unwrap_or_else(|| repo.to_path_buf())
        } // silent-ok: list failure falls back to the repo itself
        _ => repo.to_path_buf(),
    };
    common::worktree_gc::wt_root(&main)
}

/// D1: `repo` on `main`/`master` gets `git worktree add <root>/<branch> -b <branch> HEAD`;
/// returns `(work_dir, work_branch)`. `None` = repo not a git tree or on a work branch (nothing
/// to do), or the add failed (ERROR logged; the turn then runs in the repo).
fn integration_worktree(repo: &Path) -> Option<(String, String)> {
    let current = git_in(repo, &["rev-parse", "--abbrev-ref", "HEAD"]).ok()?; // silent-ok: not a git tree = no worktree
    if current != "main" && current != "master" {
        return None;
    }
    let branch = chrono::Local::now().format("%Y-%m-%d-%H%M%S").to_string();
    let dir_s = root_of(repo).join(&branch).to_string_lossy().into_owned();
    match git_in(repo, &["worktree", "add", &dir_s, "-b", &branch, "HEAD"]) {
        Ok(_) => {
            tracing::info!(op = "orchestrator.worktree", repo = %repo.display(), branch = %branch, dir = %dir_s, "orchestrator: integration worktree created");
            match common::worktree_include::copy_includes(repo, Path::new(&dir_s)) {
                Ok(copied) => {
                    tracing::info!(op = "worktree.include", dir = %dir_s, copied = copied.len(), files = ?copied, "orchestrator: worktree includes copied");
                }
                Err(error) => {
                    tracing::error!(op = "worktree.include", repo = %repo.display(), dir = %dir_s, %error, next = "turn continues without the includes", "orchestrator: worktree includes not copied");
                }
            }
            Some((dir_s, branch))
        }
        Err(error) => {
            tracing::error!(op = "orchestrator.worktree", repo = %repo.display(), branch = %branch, dir = %dir_s, %error, next = "turn runs in the repo, merge_branch stays refused", "orchestrator: integration worktree not created");
            None
        }
    }
}

/// `[orchestrator] worktree_cleanup` for the bot's own removals; set at boot
/// (`lifecycle::Bot::assemble_with`). The harness gets it as env `SAENGHARNESS_WORKTREE_CLEANUP`.
static CLEANUP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_cleanup(on: bool) {
    CLEANUP.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// [`common::worktree_gc::try_remove`] behind the bot's cleanup switch; live references of the
/// other sessions (beside `session_dir`) keep a tree.
fn try_remove(
    session_dir: &Path,
    main_dir: &Path,
    wt: &Path,
    branch: &str,
    into: &str,
) -> common::worktree_gc::Outcome {
    if !CLEANUP.load(std::sync::atomic::Ordering::Relaxed) {
        tracing::info!(op = "worktree.remove", dir = %wt.display(), branch, "worktree: kept, cleanup off");
        return common::worktree_gc::Outcome::Kept("cleanup off".into());
    }
    let live = session_dir
        .parent()
        .map(|root| common::worktree_gc::live_refs(root, Some(session_dir)))
        .unwrap_or_default(); // silent-ok: a session dir with no parent has no siblings
    common::worktree_gc::try_remove(main_dir, wt, branch, into, &live, None)
}

/// The task's integration worktree goes through [`try_remove`] into the main worktree's branch:
/// removed only when clean and commit-free. `None` = no worktree or not checkable (WARN);
/// `Some(Kept)` names why it stayed.
fn remove_empty_integration(
    session_dir: &Path,
    task: &Task,
) -> Option<common::worktree_gc::Outcome> {
    if task.work_dir.is_empty() || task.work_branch.is_empty() {
        return None;
    }
    let branch = common::orchestrator_turn::live_work_branch(task);
    let dir = Path::new(&task.work_dir);
    let found = common::worktree_gc::main_worktree(dir)
        .ok_or_else(|| "no main worktree".to_owned())
        .and_then(|main| {
            let branch = git_in(&main, &["rev-parse", "--abbrev-ref", "HEAD"])?;
            Ok((main, branch))
        });
    let (main_dir, main_branch) = match found {
        Ok(m) => m,
        Err(error) => {
            tracing::warn!(op = "orchestrator.worktree", dir = %task.work_dir, %branch, %error, next = "integration branch kept", "orchestrator: integration branch not checked");
            return None;
        }
    };
    let outcome = try_remove(session_dir, &main_dir, dir, &branch, &main_branch);
    tracing::info!(op = "orchestrator.worktree", dir = %task.work_dir, %branch, into = %main_branch, outcome = ?outcome, "orchestrator: integration worktree checked");
    Some(outcome)
}

/// Items in `orchestrator/notebook.json`; missing file = 0; unreadable or corrupt = `None`
/// (WARN; the caller keeps the worktree).
fn notebook_items(session_dir: &Path) -> Option<usize> {
    let path = common::orchestrator_turn::notebook_path(session_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(0),
        Err(error) => {
            tracing::warn!(op = "orchestrator.worktree", path = %path.display(), %error, next = "integration worktree kept", "orchestrator: notebook unreadable");
            return None;
        }
    };
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(v) => Some(v["items"].as_array().map_or(0, Vec::len)),
        Err(error) => {
            tracing::warn!(op = "orchestrator.worktree", path = %path.display(), %error, next = "integration worktree kept", "orchestrator: notebook corrupt");
            None
        }
    }
}

/// Turn end without a handover (D-W3): a task with no Notebook item drops its empty integration
/// worktree and clears `work_dir`/`work_branch` (phase unchanged); the next owner turn ensures a
/// fresh one.
fn drop_unused_integration(session_dir: &Path) {
    let Some(task) = state(session_dir) else {
        return;
    };
    if task.work_dir.is_empty() || notebook_items(session_dir) != Some(0) {
        return;
    }
    if remove_empty_integration(session_dir, &task) == Some(common::worktree_gc::Outcome::Removed) {
        let next = Task {
            work_dir: String::new(),
            work_branch: String::new(),
            ..task.clone()
        };
        store(session_dir, &task.phase, &next);
    }
}

/// The cwd of an orchestrator turn (D1): the task's integration worktree when it has one on disk;
/// `None` = the thread's repo. In place never uses it, even when an open task still records one
/// from before a switch (the task is kept, only the cwd moves).
pub fn work_cwd(
    session_dir: &Path,
    workspace: crate::thread_settings::Workspace,
) -> Option<String> {
    if workspace == crate::thread_settings::Workspace::InPlace {
        return None;
    }
    state(session_dir)
        .map(|t| t.work_dir)
        .filter(|w| !w.is_empty() && Path::new(w).is_dir())
}

/// Workspace switch worktree -> in-place (design workspace-switch D3): the task's integration
/// worktree is removed (and `work_dir`/`work_branch` cleared) when clean and commit-free. `Ok` =
/// none existed or it was removed; `Err((dir, branch))` = it holds work or could not be checked,
/// so it stays (the switch hands it to the LLM).
pub fn release_integration(session_dir: &Path) -> Result<(), (String, String)> {
    let Some(task) = state(session_dir) else {
        return Ok(());
    };
    if task.work_dir.is_empty() {
        return Ok(());
    }
    match remove_empty_integration(session_dir, &task) {
        Some(common::worktree_gc::Outcome::Removed) => {
            let next = Task {
                work_dir: String::new(),
                work_branch: String::new(),
                ..task.clone()
            };
            store(session_dir, &task.phase, &next);
            Ok(())
        }
        _ => Err((task.work_dir, task.work_branch)),
    }
}

/// Archive the task files (handover, Notebook, repos, turn, merge files) under
/// `orchestrator/history/`.
fn archive_task(session_dir: &Path) {
    let mut files = common::orchestrator_turn::task_files(session_dir).to_vec();
    files.push((common::orchestrator_turn::path(session_dir), "turn"));
    // `harness::tools::merge::MERGE_FILES` (the bot does not link the harness crate).
    for name in [
        "merge_request.json",
        "merge_done.json",
        "merge_failed.json",
        "merge_declined.json",
    ] {
        files.push((session_dir.join("orchestrator").join(name), "merge"));
    }
    for (file, label) in files {
        if let Err(error) = common::orchestrator_turn::archive(session_dir, &file, label) {
            tracing::error!(op = "orchestrator.handover", dir = %session_dir.display(), file = %file.display(), %error, next = "left in place; the next task overwrites it", "orchestrator: task file not archived");
        }
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b, // silent-ok: a missing path compares as written
    }
}

/// The thread is gone (`Event::ThreadDelete`, or a catch-up read answering 404 `Unknown
/// Channel`): an open task is closed. Each Notebook child worktree goes through `try_remove`
/// into the integration branch, then the integration worktree into main; the task files are
/// archived and the phase reads `idle`. Returns the kept `<dir> <branch>: <reason>` lines;
/// `None` = no open task (nothing done, so a repeated 404 is a no-op).
pub fn on_thread_gone(session_dir: &Path) -> Option<Vec<String>> {
    let task = state(session_dir)?;
    if phase_of(&task) == Phase::Idle {
        return None;
    }
    let mut kept = Vec::new();
    let integration = Path::new(&task.work_dir);
    let work_branch = common::orchestrator_turn::live_work_branch(&task);
    for row in common::worktree_gc::notebook_rows(session_dir) {
        let wt = Path::new(&row.cwd);
        if row.cwd.is_empty()
            || row.branch.is_empty()
            || !wt.is_dir()
            || (!task.work_dir.is_empty() && same_dir(wt, integration))
        {
            continue;
        }
        let Some(main_dir) = common::worktree_gc::main_worktree(wt) else {
            kept.push(format!("{} {}: not a git tree", row.cwd, row.branch));
            continue;
        };
        if same_dir(&main_dir, wt) {
            continue;
        }
        let into = if work_branch.is_empty() {
            git_in(&main_dir, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default() // silent-ok: an unknown branch keeps the tree (unmerged)
        } else {
            work_branch.clone()
        };
        if let common::worktree_gc::Outcome::Kept(reason) =
            try_remove(session_dir, &main_dir, wt, &row.branch, &into)
        {
            kept.push(format!("{} {}: {reason}", row.cwd, row.branch));
        }
    }
    if let Some(common::worktree_gc::Outcome::Kept(reason)) =
        remove_empty_integration(session_dir, &task)
    {
        kept.push(format!("{} {}: {reason}", task.work_dir, work_branch));
    }
    archive_task(session_dir);
    set_merge_approval(session_dir, None);
    let idle = Task {
        phase: Phase::Idle.as_str().into(),
        ..Task::default()
    };
    store(session_dir, &task.phase, &idle);
    if kept.is_empty() {
        tracing::info!(op = "orchestrator.thread_gone", dir = %session_dir.display(), title = %task.title, phase = %task.phase, "orchestrator: task closed, thread gone");
    } else {
        tracing::error!(op = "orchestrator.thread_gone", dir = %session_dir.display(), title = %task.title, phase = %task.phase, kept = ?kept, next = "left for the owner", "orchestrator: task closed, thread gone");
    }
    Some(kept)
}

/// The turn opened a design gate: the task moves to `design` with the doc the question names.
pub fn on_design_gate(session_dir: &Path, question: &str) -> Option<Phase> {
    let task = state(session_dir).unwrap_or_default(); // silent-ok: a gate on a thread with no task opens one
    let next = Task {
        phase: Phase::Design.as_str().into(),
        design_doc: design_doc_in(question).unwrap_or_else(|| task.design_doc.clone()),
        base_sha: String::new(),
        ..task.clone()
    };
    store(session_dir, &task.phase, &next).then_some(Phase::Design)
}

/// The owner answered a design gate. Returns the phase after the answer; `None` = no task or
/// not in `design` (ignored).
pub fn answer_design_gate(
    session_dir: &Path,
    question: &str,
    options: &[String],
    answer: &str,
    repo: Option<&Path>,
) -> Option<Phase> {
    let task = state(session_dir)?;
    if phase_of(&task) != Phase::Design {
        tracing::info!(op = "orchestrator.design_gate", dir = %session_dir.display(), phase = %task.phase, "orchestrator: design gate answer ignored, not in design");
        return None;
    }
    let approved = is_approve(options, answer);
    let doc = design_doc_in(question);
    tracing::info!(op = "orchestrator.design_gate", dir = %session_dir.display(), approved, answer, doc = doc.as_deref().unwrap_or(""), "orchestrator: design gate answered");
    if !approved {
        return Some(Phase::Design);
    }
    let next = Task {
        phase: Phase::Implementing.as_str().into(),
        design_doc: doc.unwrap_or_else(|| task.design_doc.clone()),
        base_sha: repo.and_then(head_sha).unwrap_or_default(), // silent-ok: head_sha logs; no repo = no drift base
        ..task.clone()
    };
    if store(session_dir, &task.phase, &next) {
        Some(Phase::Implementing)
    } else {
        Some(Phase::Design)
    }
}

/// Route resolved design-gate answers ([`is_design_kind`]) of a thread with a task file to
/// [`answer_design_gate`]; `base_sha` = HEAD of the thread's repo. Button and typed reply both
/// land here through `GateStore::resolve`.
pub fn attach(
    gates: &crate::gate::GateStore,
    sessions: std::sync::Arc<crate::session::SessionStore>,
) {
    gates.set_answer_hook(std::sync::Arc::new(move |gate: &crate::gate::Gate| {
        if gate.kind == MERGE_GATE_KIND {
            let dir = sessions.dir(gate.channel_id);
            answer_merge_gate(&dir, &gate.options, gate.answer.as_deref().unwrap_or("")); // silent-ok: a resolved gate always has an answer
            return;
        }
        if !is_design_kind(&gate.kind) {
            return;
        }
        let dir = sessions.dir(gate.channel_id);
        if state(&dir).is_none() {
            return;
        }
        let repo = sessions
            .load_pending_repo(gate.channel_id)
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_dir());
        let after = answer_design_gate(
            &dir,
            &gate.question,
            &gate.options,
            gate.answer.as_deref().unwrap_or(""), // silent-ok: a resolved gate always has an answer; "" stays in design
            repo.as_deref(),
        );
        tracing::info!(op = "orchestrator.design_gate", channel = gate.channel_id, gate = %gate.id, kind = %gate.kind, phase = after.map_or("", Phase::as_str), "orchestrator: design gate hook done");
    }));
}

/// Owner merge approvals (`<branch>@<head>`) by session dir. Bot memory only: the agent cannot
/// write it (a session file could be forged through a shell). The bot passes it to each Anvil turn
/// as env `SAENGHARNESS_ORCH_MERGE_APPROVED`. ponytail: lost on bot restart = merge_main asks again.
static MERGE_APPROVALS: std::sync::Mutex<Vec<(std::path::PathBuf, String)>> =
    std::sync::Mutex::new(Vec::new());

/// The approval of this session (`<branch>@<head>`), `None` = none given.
pub fn merge_approval(session_dir: &Path) -> Option<String> {
    let all = MERGE_APPROVALS.lock().unwrap_or_else(|e| e.into_inner());
    all.iter()
        .find(|(d, _)| d == session_dir)
        .map(|(_, v)| v.clone())
}

pub fn set_merge_approval(session_dir: &Path, value: Option<String>) {
    let mut all = MERGE_APPROVALS.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|(d, _)| d != session_dir);
    if let Some(v) = value {
        all.push((session_dir.to_path_buf(), v));
    }
}

/// What the merge card shows of `orchestrator/merge_request.json`: `branch`, `head`, and — in a
/// main-only repo — `main_only` with the `diffstat` of the one commit it lands (design
/// main-only-repos D7 step 6).
struct MergeRequest {
    branch: String,
    head: String,
    main_only: bool,
    diffstat: String,
}

/// `orchestrator/merge_request.json` of the thread; `None` = no request, or an unreadable /
/// incomplete one (ERROR logged).
fn merge_request(session_dir: &Path) -> Option<MergeRequest> {
    let path = session_dir.join("orchestrator").join("merge_request.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            tracing::error!(op = "orchestrator.merge_gate", path = %path.display(), %error, next = "no merge card opened", "orchestrator: merge request unreadable");
            return None;
        }
    };
    let v = serde_json::from_str::<serde_json::Value>(&text).map_err(|e| e.to_string());
    let pick = |v: &serde_json::Value, k: &str| {
        v[k].as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    match v {
        Ok(v) => match (pick(&v, "branch"), pick(&v, "head")) {
            (Some(branch), Some(head)) => Some(MergeRequest {
                branch,
                head,
                main_only: v["main_only"] == true,
                diffstat: pick(&v, "diffstat").unwrap_or_default(),
            }),
            _ => {
                tracing::error!(op = "orchestrator.merge_gate", path = %path.display(), error = "no branch/head", next = "no merge card opened", "orchestrator: merge request unreadable");
                None
            }
        },
        Err(error) => {
            tracing::error!(op = "orchestrator.merge_gate", path = %path.display(), %error, next = "no merge card opened", "orchestrator: merge request unreadable");
            None
        }
    }
}

/// The bot opens the durable `orchestrator_merge` card itself at an orchestrator turn end:
/// `orchestrator/merge_request.json` exists and the thread has no open gate of that kind yet
/// (docs/gate.md). No timeout; the row survives a restart. `None` = nothing to open.
pub fn open_merge_gate(
    gates: &crate::gate::GateStore,
    repo_key: &str,
    channel: u64,
    session_dir: &Path,
) -> Option<crate::gate::Gate> {
    let request = merge_request(session_dir)?;
    let (branch, head) = (&request.branch, &request.head);
    if gates
        .open_gates(repo_key)
        .iter()
        .any(|g| g.channel_id == channel && g.kind == MERGE_GATE_KIND)
    {
        return None;
    }
    let short: String = head.chars().take(8).collect();
    // D7 step 6: a main-only repo lands the whole task as one commit on main; the card says so and
    // shows the diffstat of that commit.
    let stat = request.diffstat.trim();
    let stat = if stat.is_empty() {
        String::new()
    } else {
        format!(" {stat}")
    };
    let question = if request.main_only {
        crate::t!(
            th: format!("รวม {branch} ({short}) เข้า main เป็น commit เดียว (main-only repo)?{stat}"),
            en: format!("merge {branch} ({short}) as one commit on main (main-only repo)?{stat}")
        )
    } else {
        crate::t!(
            th: format!("รวม {branch} ({short}) เข้า main?"),
            en: format!("merge {branch} ({short}) into main?")
        )
    };
    let opened = gates.open(
        repo_key,
        channel,
        &question,
        &["merge".to_owned(), "keep branch".to_owned()],
        "merge runs the merge before your next step; keep branch hands it to the owner",
        MERGE_GATE_KIND,
    );
    match opened {
        Ok(gate) => {
            tracing::info!(op = "orchestrator.merge_gate", channel, branch = %branch, head = %head, main_only = request.main_only, gate = %gate.id, "orchestrator.merge_gate: card opened");
            Some(gate)
        }
        Err(error) => {
            tracing::error!(op = "orchestrator.merge_gate", channel, branch = %branch, head = %head, %error, next = "no merge card; the request stays for the next turn end", "orchestrator: merge card not opened");
            None
        }
    }
}

/// The owner answered the `merge_main` card: the first option (`merge`, its letter `A`, or a typed
/// word starting with `merge`) stores `<branch>@<head>` of the request `merge_main` wrote in bot
/// memory ([`merge_approval`]); `merge_main` merges only when it equals the branch HEAD. Any other
/// answer (`keep branch`) stores nothing, writes `merge_declined.json {branch, head, at}` and
/// deletes the request: the owner merges. `true` = approved.
pub fn answer_merge_gate(session_dir: &Path, options: &[String], answer: &str) -> bool {
    let word = answer.trim().to_lowercase();
    let first = options.first().map_or("merge", String::as_str);
    let approved = word == "a"
        || word == first.trim().to_lowercase()
        || (word.starts_with("merge") && !word.contains("keep"));
    let dir = session_dir.join("orchestrator");
    let request = std::fs::read_to_string(dir.join("merge_request.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
    let Some(request) = request else {
        tracing::warn!(op = "orchestrator.merge_gate", dir = %session_dir.display(), answer, approved, next = "no approval written", "orchestrator: merge answer without a request");
        return false;
    };
    if !approved {
        set_merge_approval(session_dir, None);
        let declined = serde_json::json!({
            "branch": request["branch"],
            "head": request["head"],
            "at": chrono::Utc::now().timestamp_millis(),
        });
        let path = dir.join("merge_declined.json");
        if let Err(error) = std::fs::write(&path, declined.to_string()) {
            tracing::error!(op = "orchestrator.merge_gate", path = %path.display(), %error, next = "request kept", "orchestrator: merge_declined.json not written");
            return false;
        }
        let req = dir.join("merge_request.json");
        if let Err(error) = std::fs::remove_file(&req) {
            tracing::error!(op = "orchestrator.merge_gate", path = %req.display(), %error, next = "request left on disk", "orchestrator: merge request not deleted");
        }
        tracing::info!(op = "orchestrator.merge_gate", dir = %session_dir.display(), answer, branch = %request["branch"], "orchestrator: merge declined, the owner merges");
        return false;
    }
    let (Some(branch), Some(head)) = (request["branch"].as_str(), request["head"].as_str()) else {
        tracing::error!(op = "orchestrator.merge_gate", dir = %session_dir.display(), next = "merge_main asks again", "orchestrator: merge request has no branch/head");
        return false;
    };
    set_merge_approval(session_dir, Some(format!("{branch}@{head}")));
    tracing::info!(op = "orchestrator.merge_gate", dir = %session_dir.display(), branch, head, "orchestrator: merge approved");
    true
}

/// After an orchestrator turn: a `handover.json` the harness wrote closes the task. The phase
/// moves to `handover`, then the handover, Notebook and repos files are archived under
/// `orchestrator/history/` and the phase reads `idle` (the archived `turn.json` keeps
/// `handover`). Returns the closed handover; `None` = no handover this turn, and then a task
/// with no Notebook item drops its empty integration worktree (`work_dir` cleared).
pub fn on_turn_end(session_dir: &Path) -> Option<common::orchestrator_turn::Handover> {
    // The harness deletes the request after the approved merge ran: no request = approval spent.
    if !session_dir
        .join("orchestrator")
        .join("merge_request.json")
        .exists()
    {
        set_merge_approval(session_dir, None);
    }
    let Some(handover) = common::orchestrator_turn::read_handover(session_dir) else {
        drop_unused_integration(session_dir);
        return None;
    };
    let task = state(session_dir).unwrap_or_default(); // silent-ok: a handover with no task file still closes
    let closing = Task {
        phase: Phase::Handover.as_str().into(),
        ..task.clone()
    };
    if !store(session_dir, &task.phase, &closing) {
        return None;
    }
    archive_task(session_dir);
    set_merge_approval(session_dir, None);
    remove_empty_integration(session_dir, &task);
    let idle = Task {
        phase: Phase::Idle.as_str().into(),
        ..Task::default()
    };
    store(session_dir, Phase::Handover.as_str(), &idle);
    tracing::info!(op = "orchestrator.handover", dir = %session_dir.display(), title = %handover.title, items = handover.items.len(), drift = %handover.drift, overrides = handover.overrides.len(), head = %handover.head, "orchestrator: task closed");
    Some(handover)
}

/// P9: the close notice of an in-place task: where the changes are and whether everything is
/// committed (`git status --porcelain` empty; unreadable = no).
pub fn in_place_notice(checkout: &Path) -> String {
    if !is_git_work_tree(checkout) {
        let dir = checkout.display();
        tracing::info!(op = "orchestrator.handover", checkout = %dir, reason = "not a git repo", next = "notice says not a git repo", "orchestrator: in-place status skipped");
        return crate::t!(
            th: format!("\n\n📍 งานอยู่ใน `{dir}` (ไม่ใช่ git repo, ไม่มีอะไรให้ commit)"),
            en: format!("\n\n📍 Changes are in `{dir}` (not a git repo, nothing to commit)")
        );
    }
    let branch = git_in(checkout, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let status = git_in(checkout, &["status", "--porcelain"]);
    if let Err(error) = branch.as_ref().and(status.as_ref()) {
        tracing::error!(op = "orchestrator.handover", checkout = %checkout.display(), %error, next = "notice says committed: no", "orchestrator: in-place status not read");
    }
    let branch = branch.unwrap_or_else(|_| "?".to_owned()); // silent-ok: ERROR logged above
    let committed = status.is_ok_and(|s| s.trim().is_empty());
    let dir = checkout.display();
    if committed {
        crate::t!(
            th: format!("\n\n📍 งานอยู่ใน `{dir}` บน branch `{branch}`, commit แล้ว: ใช่"),
            en: format!("\n\n📍 Changes are in `{dir}` on branch `{branch}`, committed: yes")
        )
    } else {
        crate::t!(
            th: format!("\n\n📍 งานอยู่ใน `{dir}` บน branch `{branch}`, commit แล้ว: ไม่"),
            en: format!("\n\n📍 Changes are in `{dir}` on branch `{branch}`, committed: no")
        )
    }
}

/// D4: the owner notice a closed task appends when its work did not reach main (names the
/// branch), plus one line per worktree a cleanup kept (`h.leftovers`); `None` = nothing to add.
pub fn branch_notice(h: &common::orchestrator_turn::Handover) -> Option<String> {
    let main = main_notice(h);
    if h.leftovers.is_empty() {
        return main;
    }
    let mut text = main.unwrap_or_default(); // silent-ok: no main notice, the leftovers alone
    text.push_str(crate::t!(
        th: "\n\n🧹 worktree ที่เก็บไว้ (ลบอัตโนมัติไม่ได้):",
        en: "\n\n🧹 Worktrees kept (not removed automatically):"
    ));
    for line in &h.leftovers {
        text.push_str(&format!("\n- kept: `{line}`"));
    }
    Some(text)
}

fn main_notice(h: &common::orchestrator_turn::Handover) -> Option<String> {
    if h.main == "merged_unpushed" {
        return Some(crate::t!(
            th: format!("\n\n⚠️ merge เข้า main ในเครื่องแล้ว แต่ push ไม่สำเร็จ: push main เอง (branch `{}`)", h.branch),
            en: format!("\n\n⚠️ Merged into local main but the push failed: push main by hand (branch `{}`)", h.branch)
        ));
    }
    if h.main == "failed" {
        return Some(crate::t!(
            th: format!("\n\n❌ merge เข้า main ไม่สำเร็จ: branch `{}` ยังอยู่ ให้ merge เอง", h.branch),
            en: format!("\n\n❌ Merging into main failed: branch `{}` is kept, merge it by hand", h.branch)
        ));
    }
    (!h.branch.is_empty() && h.main != "merged").then(|| {
        crate::t!(
            th: format!("\n\n🌿 งานอยู่บน branch `{}` (ยังไม่ merge เข้า main)", h.branch),
            en: format!("\n\n🌿 The work is on branch `{}` (not merged into main)", h.branch)
        )
    })
}

/// `HEAD` of `repo`; None when git fails or the repo has no commit.
pub fn head_sha(repo: &Path) -> Option<String> {
    let sha = crate::sloppy_guard::run_git(repo, &["rev-parse", "HEAD"])
        .trim()
        .to_owned();
    if sha.is_empty() {
        tracing::warn!(repo = %repo.display(), reason = "git rev-parse HEAD empty", "orchestrator: base sha unknown");
        return None;
    }
    Some(sha)
}

/// The design gate's one "approve" rule, shared by the card button and a typed reply: the
/// answer is the option that starts with `approve` (button = full option text), its bare letter
/// (`A`), or a typed word starting with `approve` (`approve`, `approved`, `Approve it`).
pub fn is_approve(options: &[String], answer: &str) -> bool {
    let word = answer.trim();
    let option_approves = |i: usize, o: &str| {
        crate::gate::option_text(i, o)
            .trim()
            .to_lowercase()
            .starts_with("approve")
    };
    if let Some((i, o)) = options.iter().enumerate().find(|(_, o)| o.trim() == word) {
        return option_approves(i, o);
    }
    let mut chars = word.chars();
    if let (Some(c), None) = (chars.next(), chars.next())
        && c.is_ascii_alphabetic()
    {
        let i = (c.to_ascii_uppercase() as u8 - b'A') as usize;
        return options.get(i).is_some_and(|o| option_approves(i, o));
    }
    word.to_lowercase().starts_with("approve")
}

/// The doc path in `approve design <path>?` (the gate question); None = no path.
pub fn design_doc_in(question: &str) -> Option<String> {
    let rest = question.trim().strip_prefix("approve design ")?;
    let path = rest
        .trim_end_matches('?')
        .trim()
        .trim_matches('`')
        .to_owned();
    (!path.is_empty()).then_some(path)
}
