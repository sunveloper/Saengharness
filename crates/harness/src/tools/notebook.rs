//! Orchestrator Notebook (ROADMAP §Orchestrator Notebook and session registry, TODO.md O.M5):
//! `<session dir>/orchestrator/notebook.json`, written only by the orchestrator's harness process
//! (atomic temp + rename). System updates come from `agent`/`send_message` ([`on_spawn`],
//! [`on_message`]) and the background registry ([`on_start`], [`on_exit`]); the model edits it
//! through the one `notebook {action}` tool ([`NotebookTool`]). The digest ([`digest_note`],
//! [`turn_prompt`]) follows each compaction and heads each orchestrator turn.
//! docs/orchestrator.md#notebook.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use common::llm::ToolDef;
use common::policy::{Role, Scope};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::terminal::error_message;
use super::{Tool, ToolCtx, ToolError, invalid, log};
use crate::log::Level;

/// Env: `[orchestrator] digest_chars`, set by the bot (`bot::harness::orchestrator_env`).
pub const DIGEST_CHARS_ENV: &str = "SAENGHARNESS_NOTEBOOK_DIGEST_CHARS";
/// [`DIGEST_CHARS_ENV`] unset, blank or not a positive number.
pub const DEFAULT_DIGEST_CHARS: usize = 2000;
/// First line of every digest (ROADMAP: after a compaction it overrides older context).
pub const DIGEST_HEADER: &str =
    "Notebook digest (authoritative, replaces anything older in this conversation)";
/// `events[]` keeps the newest this many.
pub const EVENTS_RING: usize = 200;
/// `notebook {action: "note"}` text cap, chars.
pub const NOTE_CHARS: usize = 500;
pub const NOTEBOOK: &str = "notebook";
const DIR: &str = "orchestrator";
/// Item statuses that hold no scope lease (ROADMAP §Multi-agent safeguards).
const LEASE_FREE: [&str; 6] = [
    "accepted",
    "merged",
    "handed_to_owner",
    "merged_main",
    "cancelled",
    "rejected",
];
/// Item statuses the digest no longer lists.
const DONE_ITEMS: [&str; 6] = [
    "accepted",
    "merged",
    "handed_to_owner",
    "merged_main",
    "cancelled",
    "rejected",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notebook {
    pub version: u32,
    pub task: TaskInfo,
    pub items: Vec<Item>,
    pub agents: Vec<AgentRow>,
    pub events: Vec<NbEvent>,
    pub limits: Limits,
    /// The branch `merge_branch` merges into when the task has no `work_branch`: the turn cwd's
    /// work branch at the task's first `plan` (docs/designs/cpp-feedback-guards.md D4); "" = none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub into_branch: String,
}

impl Default for Notebook {
    fn default() -> Self {
        Notebook {
            version: 1,
            task: TaskInfo::default(),
            items: Vec::new(),
            agents: Vec::new(),
            events: Vec::new(),
            limits: Limits::default(),
            into_branch: String::new(),
        }
    }
}

/// Bot-owned: [`load`] fills it from `orchestrator/turn.json` (O.M7c); read-only here.
pub type TaskInfo = common::orchestrator_turn::Task;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub status: String,
    pub owner_agent: String,
    pub reviewer_agent: String,
    pub scope: ItemScope,
    pub revisions: u32,
    pub review_fails: u32,
    /// Runs of the item's agent that died without a report (`resume` briefs), cap [`MAX_DEATHS`].
    pub deaths: u32,
    pub defect_fps: Vec<String>,
    pub branch: String,
    pub worktree: String,
    /// Set when a stuck or capped item got its one re-planned cycle (a fresh owner, M6).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub replanned: bool,
    /// The owner's latest report as attested by the system (M6).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_report: Option<Report>,
    /// The reviewer's latest report as attested by the system (M6); `accept` reads it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_review: Option<Report>,
    /// The verified evidence ids of the reviewer's latest report; `accept` notes them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub review_evidence: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub acceptance: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<Note>,
    /// Set by an `accept` that had no reviewer pass; shown at handover.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub override_reason: String,
    /// Set by the one extra revision past the cap (W5): its `reason`; shown at handover.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub extra_revision_reason: String,
    /// A drift review item (a `drift` brief, O.M7d): `handover` reads its reviewer pass.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub drift: bool,
}

impl Default for Item {
    fn default() -> Self {
        Item {
            id: String::new(),
            title: String::new(),
            status: "planned".into(),
            owner_agent: String::new(),
            reviewer_agent: String::new(),
            scope: ItemScope::default(),
            revisions: 0,
            review_fails: 0,
            deaths: 0,
            defect_fps: Vec::new(),
            branch: String::new(),
            worktree: String::new(),
            replanned: false,
            last_report: None,
            last_review: None,
            review_evidence: Vec::new(),
            acceptance: Vec::new(),
            notes: Vec::new(),
            override_reason: String::new(),
            extra_revision_reason: String::new(),
            drift: false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemScope {
    pub write: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Report {
    pub id: String,
    pub status: String,
    pub mismatches: u32,
    pub verified_evidence: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Note {
    pub ts: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentRow {
    pub name: String,
    pub role: String,
    pub session: String,
    pub profile: String,
    pub model: String,
    pub cwd: String,
    pub branch: String,
    /// `spawned` | `working` | `idle` | `interrupted` | `violated` | `closed`.
    pub status: String,
    pub items: Vec<String>,
    pub strikes: u32,
    pub spawned_at: String,
    pub last_report_at: String,
    /// main-only repo (design main-only-repos D4): the integration snapshot the worktree was
    /// seeded from, so the child diffs from it. Empty outside main-only mode (and in older rows).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_tree: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NbEvent {
    pub ts: String,
    pub kind: String,
    pub item: String,
    pub agent: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    pub max_revisions: u32,
    pub max_review_fails: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_revisions: 3,
            max_review_fails: 3,
        }
    }
}

/// Infra deaths an item takes before `resume` is refused (design resume-and-evidence-table D1).
const MAX_DEATHS: u32 = 3;

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// `<session dir>/orchestrator/notebook.json`.
pub fn file(session_dir: &Path) -> PathBuf {
    common::orchestrator_turn::notebook_path(session_dir)
}

/// A `drift` brief (O.M7d, ROADMAP §State machines `handover`) gets the EGM `codebase_details`
/// persona when it names none, and the approved design and its base in its context.
pub fn drift_brief(session_dir: &Path, brief: &mut crate::brief::Brief) {
    if brief.kind != "drift" {
        return;
    }
    brief
        .persona
        .get_or_insert_with(|| DRIFT_PERSONA.to_string());
    let task = load(session_dir).task;
    let mut add = |line: String| {
        if !brief.context.contains(&line) {
            brief.context.push(line);
        }
    };
    if !task.design_doc.is_empty() {
        add(format!("Design doc (approved): {}", task.design_doc));
    }
    // In place (design thread-settings P3): the intake snapshot is the base, the work tree the head.
    if let Some(tree) = task_base_tree(session_dir) {
        add(format!(
            "Diff to review: `git diff {tree}` (the tree snapshot taken at intake against this working tree; untracked files: `git status --porcelain`); report each place the code and the design disagree as a defect."
        ));
        add(format!(
            "Start with `git diff --stat {tree}` to list the touched files; read the design doc first."
        ));
        add("Run the unit tests of the touched packages (`cargo test -p <pkg> <filter>`, the repo done criterion) and, if the design doc has a Verification section, its commands.".into());
        return;
    }
    if !task.base_sha.is_empty() {
        add(format!(
            "Diff to review: `git diff {}..HEAD` (every change since the design was approved); report each place the code and the design disagree as a defect.",
            task.base_sha
        ));
        add(format!(
            "Start with `git diff --stat {}..HEAD` to list the touched files; read the design doc first.",
            task.base_sha
        ));
        add("Run the unit tests of the touched packages (`cargo test -p <pkg> <filter>`, the repo done criterion) and, if the design doc has a Verification section, its commands.".into());
    }
}

/// The bot's `base_tree` (a git tree sha) in `orchestrator/turn.json` (design thread-settings P3,
/// written at intake of an in-place task); `None` = unset. Read raw: the field is the bot's.
pub fn task_base_tree(session_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(common::orchestrator_turn::path(session_dir)).ok()?; // silent-ok: no turn file = no base tree; `orchestrator_turn::read` logs a bad file
    let v: Value = serde_json::from_str(&text).ok()?; // silent-ok: a corrupt file is logged by `orchestrator_turn::read`
    v.get("base_tree")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
}

/// A `review`/`re_review` brief runs in the worktree of the coder that owns `brief.work_item`
/// (the Notebook item's owner, else the coder with the highest-`seq` record for the item). Adds
/// the `Run every command with cwd = ..` and `Diff to review: ..` context lines and returns that
/// worktree. `None` = not a review brief, or no owner coder with a cwd: brief unchanged.
pub fn review_brief(
    session_dir: &Path,
    parent_cwd: &Path,
    brief: &mut crate::brief::Brief,
) -> Option<PathBuf> {
    if brief.kind != "review" && brief.kind != "re_review" {
        return None;
    }
    let item = brief.work_item.clone();
    let agents = super::agents::agents_dir(session_dir);
    let owned = |name: &str| {
        let dir = agents.join(name);
        crate::brief::read_record(&dir)
            .filter(|r| r.role == "coder" && r.brief.work_item == item)
            .map(|r| (r, dir))
    };
    let from_item = load(session_dir)
        .items
        .iter()
        .find(|i| i.id == item && !i.owner_agent.is_empty())
        .and_then(|i| owned(&i.owner_agent));
    let found = from_item.or_else(|| {
        std::fs::read_dir(&agents)
            .ok()? // silent-ok: no agents dir = no coder yet
            .filter_map(|e| e.ok()) // silent-ok: an unreadable entry is not an owner
            .filter_map(|e| owned(&e.file_name().to_string_lossy()))
            .max_by_key(|(r, _)| r.seq)
    });
    // In place (design thread-settings P3) the coder edited the parent's tree.
    let in_place = crate::shell_guard::in_place();
    let cwd = found.as_ref().and_then(|(_, dir)| {
        if in_place {
            return Some(parent_cwd.to_string_lossy().into_owned());
        }
        super::agents::read_meta(dir)
            .and_then(|m| m.cwd)
            .filter(|c| !c.is_empty())
    });
    let (Some((record, coder_dir)), Some(cwd)) = (found, cwd) else {
        log(
            Level::Info,
            "notebook: review brief has no owner coder",
            json!({"op": "brief", "outcome": "review_no_owner", "work_item": item, "kind": brief.kind}),
        );
        return None;
    };
    // After a revision `record.base` is the previous report_head: the item's first base is the
    // merge-base of the parent tree and the coder worktree. Main-only repos keep the seeded snapshot.
    // In place the base is the coder's spawn snapshot (a tree sha diffs against the work tree).
    let spawn_tree = in_place
        .then(|| {
            coder_dir
                .file_name()
                .and_then(|n| agent_base_tree(session_dir, &n.to_string_lossy()))
                .or_else(|| (!record.base.is_empty()).then(|| record.base.clone()))
        })
        .flatten();
    let merge_base = (!crate::shell_guard::main_only() && !in_place)
        .then(|| merge_base(parent_cwd, Path::new(&cwd)))
        .flatten();
    let (base, source) = match (spawn_tree, merge_base) {
        (Some(t), _) => (t, "spawn_tree"),
        (None, Some(b)) => (b, "merge_base"),
        (None, None) => (record.base.clone(), "record"),
    };
    log(
        Level::Info,
        "notebook: review brief base",
        json!({"op": "brief", "work_item": item, "base": base, "base_source": source, "cwd": cwd}),
    );
    let mut add = |line: String| {
        if !brief.context.contains(&line) {
            brief.context.push(line);
        }
    };
    add(format!("Run every command with cwd = {cwd}"));
    if in_place && source == "spawn_tree" {
        add(format!(
            "Diff to review: `git diff {base}` (the coder's spawn snapshot of this shared tree against its working tree; untracked files: `git status --porcelain`)"
        ));
    } else if !base.is_empty() {
        add(format!("Diff to review: `git diff {base}..HEAD`"));
    }
    Some(PathBuf::from(cwd))
}

/// `git merge-base <parent HEAD> HEAD` run in the coder worktree `wt`; `None` on any failure.
fn merge_base(parent_cwd: &Path, wt: &Path) -> Option<String> {
    let git = |dir: &Path, args: &[&str]| match crate::shell_guard::git_out(dir, args) {
        Ok(s) if !s.is_empty() => Some(s),
        other => {
            let error = other.err().unwrap_or_else(|| "empty output".into());
            log(
                Level::Warn,
                "notebook: review merge-base failed",
                json!({"op": "brief", "git": args, "dir": dir.display().to_string(), "error": error, "next": "base = the coder record's base"}),
            );
            None
        }
    };
    let parent_head = git(parent_cwd, &["rev-parse", "HEAD"])?;
    git(wt, &["merge-base", &parent_head, "HEAD"])
}

/// The EGM persona a drift review runs with (`assets/egm/agents/codebase_details.md`).
pub const DRIFT_PERSONA: &str = "codebase_details";

/// Serializes read-modify-write within this process (the only writer).
static LOCK: Mutex<()> = Mutex::new(());
/// A notebook whose save failed: served by [`load`] and saved again at the next update.
static PENDING: Mutex<Option<HashMap<PathBuf, Notebook>>> = Mutex::new(None);
/// `(session dir, agent)` this process marked `working`; any other `working` row is a previous
/// process's child, dead with its turn (D5).
static LIVE: Mutex<Option<HashSet<(PathBuf, String)>>> = Mutex::new(None);

fn live(session_dir: &Path, name: &str, on: bool) {
    let mut set = LIVE.lock().unwrap_or_else(|p| p.into_inner());
    let set = set.get_or_insert_with(HashSet::new);
    let key = (session_dir.to_path_buf(), name.to_string());
    if on {
        set.insert(key);
    } else {
        set.remove(&key);
    }
}

fn is_live(session_dir: &Path, name: &str) -> bool {
    LIVE.lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .is_some_and(|s| s.contains(&(session_dir.to_path_buf(), name.to_string())))
}

fn pending(session_dir: &Path) -> Option<Notebook> {
    PENDING
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        .and_then(|m| m.get(session_dir).cloned())
}

fn set_pending(session_dir: &Path, nb: Option<&Notebook>) {
    let mut map = PENDING.lock().unwrap_or_else(|p| p.into_inner());
    let map = map.get_or_insert_with(HashMap::new);
    match nb {
        Some(nb) => map.insert(session_dir.to_path_buf(), nb.clone()),
        None => map.remove(session_dir),
    };
}

fn push_event(nb: &mut Notebook, kind: &str, item: &str, agent: &str, detail: &str) {
    nb.events.push(NbEvent {
        ts: now(),
        kind: kind.into(),
        item: item.into(),
        agent: agent.into(),
        detail: detail.into(),
    });
    let over = nb.events.len().saturating_sub(EVENTS_RING);
    nb.events.drain(..over);
}

/// The notebook as this process sees it: missing = empty; corrupt = moved to `.bad` (ERROR) and
/// empty; a `working` agent this process did not start reads `interrupted`; `task` = the bot's
/// `orchestrator/turn.json` when it exists (O.M7c: the bot owns the phase).
pub fn load(session_dir: &Path) -> Notebook {
    let mut nb = pending(session_dir).unwrap_or_else(|| read(session_dir));
    if let Some(task) = common::orchestrator_turn::read(session_dir) {
        nb.task = task;
    }
    let stale: Vec<String> = nb
        .agents
        .iter()
        .filter(|a| a.status == "working" && !is_live(session_dir, &a.name))
        .map(|a| a.name.clone())
        .collect();
    for name in stale {
        interrupt(&mut nb, &name, "restart");
    }
    nb
}

fn read(session_dir: &Path) -> Notebook {
    let path = file(session_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Notebook::default(),
        Err(e) => {
            log(
                Level::Error,
                "notebook: read failed",
                json!({"op": "notebook_read", "path": path.display().to_string(), "error": e.to_string(), "next": "empty notebook"}),
            );
            return Notebook::default();
        }
    };
    match serde_json::from_str(&text) {
        Ok(nb) => nb,
        Err(e) => {
            let bad = path.with_extension("json.bad");
            let moved = std::fs::rename(&path, &bad);
            log(
                Level::Error,
                "notebook: unreadable, moved aside",
                json!({"op": "notebook_read", "path": path.display().to_string(), "error": e.to_string(),
                       "moved_to": bad.display().to_string(), "move_error": moved.err().map(|e| e.to_string()),
                       "next": "empty notebook"}),
            );
            Notebook::default()
        }
    }
}

/// Atomic save: `<file>.tmp-<pid>-<n>` then rename (the session file's pattern).
pub fn save(session_dir: &Path, nb: &Notebook) -> std::io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let path = file(session_dir);
    std::fs::create_dir_all(session_dir.join(DIR))?;
    let tmp = path.with_extension(format!(
        "json.tmp-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let text = serde_json::to_vec_pretty(nb).map_err(std::io::Error::other)?;
    let written = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp); // silent-ok: best-effort temp cleanup; the write error is returned
    }
    written
}

/// Load, apply `change`, save, log. `change` returns `false` = nothing changed, not saved.
fn update(
    session_dir: &Path,
    action: &str,
    item: &str,
    agent: &str,
    change: &mut dyn FnMut(&mut Notebook) -> bool,
) {
    let _guard = LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let mut nb = load(session_dir);
    if !change(&mut nb) {
        return;
    }
    store(session_dir, &nb);
    log(
        Level::Info,
        "notebook: updated",
        json!({"op": "notebook_update", "action": action, "item": item, "agent": agent}),
    );
}

fn store(session_dir: &Path, nb: &Notebook) {
    match save(session_dir, nb) {
        Ok(()) => set_pending(session_dir, None),
        Err(e) => {
            log(
                Level::Error,
                "notebook: write failed",
                json!({"op": "notebook_write", "path": file(session_dir).display().to_string(),
                       "error": e.to_string(), "next": "keep in memory, retry at next update"}),
            );
            set_pending(session_dir, Some(nb));
        }
    }
}

fn is_orchestrator(agent_id: &str) -> bool {
    Role::of(agent_id) == Some(Role::Orchestrator)
}

/// The session dir an orchestrator's child task reports to ([`super::background::AgentTask`]);
/// `None` for any other parent (base3 keeps no notebook).
pub fn dir_for(session_dir: &Path, parent_id: &str) -> Option<PathBuf> {
    is_orchestrator(parent_id).then(|| session_dir.to_path_buf())
}

/// What `agent` knows about a new child.
#[derive(Debug, Clone, Default)]
pub struct Spawn {
    pub name: String,
    pub role: String,
    pub profile: String,
    pub model: String,
    pub cwd: String,
    pub branch: String,
}

fn row<'a>(nb: &'a mut Notebook, name: &str) -> &'a mut AgentRow {
    if let Some(i) = nb.agents.iter().position(|a| a.name == name) {
        return &mut nb.agents[i];
    }
    nb.agents.push(AgentRow {
        name: name.into(),
        session: format!("{}/{name}", super::agents::AGENTS_DIR),
        ..AgentRow::default()
    });
    nb.agents.last_mut().expect("just pushed")
}

/// `agent` started a child of an orchestrator: its row, status `spawned`.
pub fn on_spawn(session_dir: &Path, parent_id: &str, spawn: &Spawn) {
    if !is_orchestrator(parent_id) {
        return;
    }
    update(session_dir, "spawn", "", &spawn.name, &mut |nb| {
        let r = row(nb, &spawn.name);
        r.role = spawn.role.clone();
        r.profile = spawn.profile.clone();
        r.model = spawn.model.clone();
        r.cwd = spawn.cwd.clone();
        r.branch = spawn.branch.clone();
        r.status = "spawned".into();
        r.spawned_at = now();
        push_event(nb, "spawn", "", &spawn.name, &spawn.role);
        true
    });
}

/// A row's base tree (see [`AgentRow::base_tree`]); `None` = none recorded.
pub fn agent_base_tree(session_dir: &Path, name: &str) -> Option<String> {
    load(session_dir)
        .agents
        .into_iter()
        .find(|a| a.name == name)
        .map(|a| a.base_tree)
        .filter(|t| !t.is_empty())
}

/// Record `tree` as the seed of agent `name` (main-only spawn, D4).
pub fn set_base_tree(session_dir: &Path, name: &str, tree: &str) {
    update(session_dir, "base_tree", "", name, &mut |nb| {
        let r = row(nb, name);
        if r.base_tree == tree {
            return false;
        }
        r.base_tree = tree.to_owned();
        true
    });
}

/// The base tree of the row that works in `tree` (main-only review: a reviewer reads a coder's
/// uncommitted worktree and needs the snapshot it was seeded from); `None` = no such row.
pub fn base_tree_of_cwd(session_dir: &Path, tree: &Path) -> Option<String> {
    let key = |p: &Path| {
        let posix = crate::tools::paths::posix(&crate::tools::paths::normalize(p));
        if cfg!(windows) {
            posix.to_lowercase()
        } else {
            posix
        }
    };
    let want = key(tree);
    load(session_dir)
        .agents
        .into_iter()
        .find(|a| !a.base_tree.is_empty() && !a.cwd.is_empty() && key(Path::new(&a.cwd)) == want)
        .map(|a| a.base_tree)
}

/// `send_message` resumed a child of an orchestrator: `working`.
pub fn on_message(session_dir: &Path, parent_id: &str, name: &str) {
    if !is_orchestrator(parent_id) {
        return;
    }
    live(session_dir, name, true);
    update(session_dir, "brief", "", name, &mut |nb| {
        row(nb, name).status = "working".into();
        push_event(nb, "brief", "", name, "send_message");
        true
    });
}

/// The background registry started the child's task: `working`.
pub fn on_start(session_dir: &Path, name: &str) {
    live(session_dir, name, true);
    update(session_dir, "start", "", name, &mut |nb| {
        row(nb, name).status = "working".into();
        true
    });
}

/// The child's task ended: `idle` (exited, report in) or `interrupted` (killed: by
/// `task_output stop`, a violation or the turn's end).
pub fn on_exit(session_dir: &Path, name: &str, killed: bool) {
    let action = if killed { "interrupt" } else { "report" };
    update(session_dir, action, "", name, &mut |nb| {
        if killed {
            interrupt(nb, name, "killed");
        } else {
            let r = row(nb, name);
            r.status = "idle".into();
            r.last_report_at = now();
            push_event(nb, "report", "", name, "exited");
        }
        true
    });
    // After the update: while it loads, the row is still this process's own `working` one.
    live(session_dir, name, false);
}

/// `name` and the items it was working on read `interrupted`.
fn interrupt(nb: &mut Notebook, name: &str, why: &str) {
    row(nb, name).status = "interrupted".into();
    for item in nb
        .items
        .iter_mut()
        .filter(|i| i.owner_agent == name && i.status == "working")
    {
        item.status = "interrupted".into();
    }
    push_event(nb, "interrupt", "", name, why);
}

/// `send_message` to an agent the orchestrator closed: the refusal tool result.
pub fn closed_refusal(session_dir: &Path, name: &str) -> Option<String> {
    let nb = load(session_dir);
    nb.agents
        .iter()
        .find(|a| a.name == name && a.status == "closed")?;
    log(
        Level::Warn,
        "notebook: action refused",
        json!({"op": "notebook_refuse", "action": "send_message", "agent": name, "reason": "agent closed"}),
    );
    Some(error_message(format!(
        "Agent \"{name}\" is closed in the Notebook: it takes no more send_message. New work goes to a new agent."
    )))
}

/// The brief side of an `agent`/`send_message` call: the reuse rules, caps, stuck detection and
/// the scope lease (ROADMAP §Session reuse rules, §Multi-agent safeguards; M6). `to` = the
/// `send_message` target (`None` = a new agent from `agent`); `Err` = the refusal reason.
pub fn brief_check(
    session_dir: &Path,
    to: Option<&str>,
    role: &str,
    brief: &crate::brief::Brief,
) -> Result<(), String> {
    let nb = load(session_dir);
    let verdict = if brief.kind == "resume" {
        resume_verdict(session_dir, &nb, to, brief)
    } else {
        reuse_verdict(&nb, to, role, brief)
    }
    .and_then(|()| lease_verdict(&nb, brief));
    if let Err((reason, _)) = &verdict {
        log(
            Level::Warn,
            "agent: brief refused",
            json!({"op": "brief", "reason": reason, "item": brief.work_item, "kind": brief.kind, "to": to, "role": role}),
        );
    }
    verdict.map_err(|(_, text)| text)
}

/// `Err((log reason, refusal text))`.
type Check = Result<(), (&'static str, String)>;

fn no_reason(brief: &crate::brief::Brief) -> bool {
    brief.reason.as_deref().is_none_or(|r| r.trim().is_empty())
}

/// A `resume` goes to the agent that holds the item, after a run that died without a report
/// (item `interrupted`, or no report for the agent's latest brief `R<seq>`), under [`MAX_DEATHS`].
fn resume_verdict(
    session_dir: &Path,
    nb: &Notebook,
    to: Option<&str>,
    brief: &crate::brief::Brief,
) -> Check {
    let id = brief.work_item.as_str();
    let it = nb.items.iter().find(|i| i.id == id);
    let held = to.is_some_and(|t| {
        nb.agents
            .iter()
            .any(|a| a.name == t && a.items.iter().any(|i| i == id))
    });
    let (Some(to), Some(it), true) = (to, it, held) else {
        return Err((
            "resume without agent",
            format!(
                "A resume of {id} goes to the agent that holds it: send_message {{to, brief}}, not a new agent."
            ),
        ));
    };
    let latest = crate::brief::read_record(&super::agents::agents_dir(session_dir).join(to))
        .map(|r| format!("R{}", r.seq));
    let reported = [&it.last_report, &it.last_review]
        .into_iter()
        .flatten()
        .any(|r| Some(&r.id) == latest.as_ref());
    if reported && it.status != "interrupted" {
        return Err((
            "resume after report",
            "resume only follows a run that died without a report; use revision for defects".into(),
        ));
    }
    if it.deaths >= MAX_DEATHS {
        let why = Blocked::Deaths;
        return Err((why.log(), replan(it, &nb.limits, why)));
    }
    Ok(())
}

/// ROADMAP §Session reuse rules + §Revision loops.
fn reuse_verdict(
    nb: &Notebook,
    to: Option<&str>,
    role: &str,
    brief: &crate::brief::Brief,
) -> Check {
    let id = brief.work_item.as_str();
    if let Some(row) = to.and_then(|to| nb.agents.iter().find(|a| a.name == to)) {
        if row.strikes >= crate::policy_guard::child_strikes() {
            return Err((
                "violated",
                format!(
                    "Agent \"{}\" is at strike {}: it takes no more send_message. close it in the Notebook and brief a new agent.",
                    row.name, row.strikes
                ),
            ));
        }
        if !row.items.is_empty() && !row.items.iter().any(|i| i == id) {
            return Err((
                "other item",
                format!(
                    "Agent \"{}\" works on {}, not {id}: new work goes to a new agent (agent {{agent: \"{role}\", brief}}).",
                    row.name,
                    row.items.join(", ")
                ),
            ));
        }
    }
    let item = nb.items.iter().find(|i| i.id == id);
    let owner = item.map_or("", |i| i.owner_agent.as_str());
    let reviewer = item.map_or("", |i| i.reviewer_agent.as_str());
    let closed = nb
        .agents
        .iter()
        .any(|a| a.name == owner && a.status == "closed");
    let limits = &nb.limits;
    match (brief.kind.as_str(), item) {
        ("revision", Some(it)) if !owner.is_empty() => {
            if to != Some(owner) {
                return Err((
                    "revision to fresh agent",
                    format!(
                        "A revision of {id} goes to its owner \"{owner}\": send_message {{to: \"{owner}\", brief}} (same session, it keeps its context)."
                    ),
                ));
            }
            if let Some(why) = blocked(it, limits)
                && !extra_revision(it, limits, brief)
            {
                return Err((why.log(), replan(it, limits, why)));
            }
        }
        ("revision", _) => {
            return Err((
                "revision without owner",
                format!("{id} has no owner yet: brief it with kind \"new\" first."),
            ));
        }
        ("new", Some(it)) if !owner.is_empty() && !closed && to != Some(owner) => {
            let Some(why) = blocked(it, limits) else {
                return Err((
                    "owned",
                    format!(
                        "{id} already has its owner \"{owner}\": send it a revision with send_message {{to: \"{owner}\", brief}}, or close it in the Notebook first."
                    ),
                ));
            };
            if it.replanned {
                return Err((why.log(), replan(it, limits, why)));
            }
            if no_reason(brief) {
                return Err((
                    "replan without reason",
                    format!(
                        "{id} is {}: a fresh coder with a consolidated brief needs `reason` (why this brief will not loop).",
                        it.status
                    ),
                ));
            }
        }
        ("re_review", _) if to != Some(reviewer) => {
            return Err((
                "re_review to another agent",
                format!(
                    "A re_review of {id} goes to its reviewer \"{}\": send_message {{to: \"{}\", brief}}.",
                    or_dash(reviewer),
                    or_dash(reviewer)
                ),
            ));
        }
        ("review" | "design_review" | "drift", _)
            if !reviewer.is_empty() && to != Some(reviewer) && no_reason(brief) =>
        {
            return Err((
                "second reviewer",
                format!(
                    "{id} already has its reviewer \"{reviewer}\": send it a re_review, or give `reason` for a fresh reviewer."
                ),
            ));
        }
        _ => {}
    }
    Ok(())
}

/// ROADMAP §Multi-agent safeguards: the scope lease.
fn lease_verdict(nb: &Notebook, brief: &crate::brief::Brief) -> Check {
    let others = nb
        .items
        .iter()
        .filter(|i| i.id != brief.work_item && !LEASE_FREE.contains(&i.status.as_str()));
    for other in others {
        for mine in &brief.files.write {
            if let Some(theirs) = other
                .scope
                .write
                .iter()
                .find(|g| crate::brief::globs_overlap(mine, g))
            {
                return Err((
                    "scope overlap",
                    format!(
                        "files.write {mine} overlaps {} (active, scope {theirs}, owner {}): narrow the globs, narrow the active item's scope (notebook plan), or wait until {} is accepted.",
                        other.id,
                        or_dash(&other.owner_agent),
                        other.id
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Why an item takes no more revision (ROADMAP §Revision loops).
#[derive(Clone, Copy)]
enum Blocked {
    Stuck,
    Revisions,
    ReviewFails,
    Deaths,
}

impl Blocked {
    fn log(self) -> &'static str {
        match self {
            Blocked::Deaths => "deaths",
            Blocked::Stuck => "stuck",
            Blocked::Revisions | Blocked::ReviewFails => "cap",
        }
    }
}

fn blocked(item: &Item, limits: &Limits) -> Option<Blocked> {
    if item.status == "stuck" {
        Some(Blocked::Stuck)
    } else if item.revisions >= limits.max_revisions {
        Some(Blocked::Revisions)
    } else if item.review_fails >= limits.max_review_fails {
        Some(Blocked::ReviewFails)
    } else {
        None
    }
}

/// The one extra revision past the cap (W5): a cap (never `stuck`), the re-planned cycle not
/// spent, and a non-blank `reason`.
fn extra_revision(item: &Item, limits: &Limits, brief: &crate::brief::Brief) -> bool {
    brief.kind == "revision"
        && !item.replanned
        && !no_reason(brief)
        && blocked(item, limits).is_some_and(|why| why.log() == "cap")
}

/// The cap/stuck refusal with the re-plan choices (ROADMAP §Revision loops).
fn replan(item: &Item, limits: &Limits, why: Blocked) -> String {
    let state = match why {
        Blocked::Deaths => {
            return format!(
                "{MAX_DEATHS} infra deaths on {}: close the agent and brief a new one, or ask the owner",
                item.id
            );
        }
        Blocked::Stuck => format!(
            "{} is stuck (the same defect in two consecutive review fails, {} fails)",
            item.id, item.review_fails
        ),
        Blocked::Revisions => format!(
            "{} reached max_revisions {} ({} revisions)",
            item.id, limits.max_revisions, item.revisions
        ),
        Blocked::ReviewFails => format!(
            "{} reached max_review_fails {} ({} fails)",
            item.id, limits.max_review_fails, item.review_fails
        ),
    };
    if item.replanned {
        format!(
            "{state} after its re-planned cycle: ask the owner (ask_user or a gate) how to go on."
        )
    } else if why.log() == "cap" {
        format!(
            "{state}. Re-plan: one more revision to {} with reason, once per item (send_message {{to: \"{}\", brief: {{kind: \"revision\", reason}}}}), or split the item into smaller ones, or a fresh coder with one consolidated brief (agent {{agent: \"coder\", brief: {{kind: \"new\", reason}}}}), or ask the owner.",
            or_dash(&item.owner_agent),
            or_dash(&item.owner_agent)
        )
    } else {
        format!(
            "{state}. Re-plan: split the item into smaller ones, or a fresh coder with one consolidated brief (agent {{agent: \"coder\", brief: {{kind: \"new\", reason}}}}), or ask the owner."
        )
    }
}

/// A brief was sent to `agent` (M6): the item exists, binds its owner (coder/writer) or reviewer,
/// takes the brief's write scope; status `working` (`revising` for a revision, `revisions` + 1)
/// or `in_review`; event `brief`.
pub fn on_brief(
    session_dir: &Path,
    parent_id: &str,
    agent: &str,
    role: &str,
    brief: &crate::brief::Brief,
) {
    if !is_orchestrator(parent_id) {
        return;
    }
    let id = brief.work_item.clone();
    update(session_dir, "brief", &id, agent, &mut |nb| {
        let at = match nb.items.iter().position(|i| i.id == id) {
            Some(at) => at,
            None => {
                nb.items.push(Item {
                    id: id.clone(),
                    ..Item::default()
                });
                nb.items.len() - 1
            }
        };
        let limits = nb.limits.clone();
        let it = &mut nb.items[at];
        if crate::brief::writes(role) {
            if it.owner_agent == agent && extra_revision(it, &limits, brief) {
                // The one extra revision past the cap spends the re-planned cycle.
                let reason = brief.reason.as_deref().map_or("", str::trim).to_string();
                log(
                    Level::Warn,
                    "notebook: extra revision past cap",
                    json!({"op": "brief", "item": id, "agent": agent, "revisions": it.revisions, "review_fails": it.review_fails, "reason": &reason}),
                );
                it.replanned = true;
                it.extra_revision_reason = reason;
            }
            if !it.owner_agent.is_empty() && it.owner_agent != agent {
                // The one re-planned cycle: a fresh owner starts the counts again.
                it.replanned = true;
                it.revisions = 0;
                it.review_fails = 0;
                it.deaths = 0;
                it.defect_fps.clear();
            }
            it.owner_agent = agent.into();
            if !brief.files.write.is_empty() {
                it.scope.write = brief.files.write.clone();
            }
            if brief.kind == "revision" {
                it.revisions += 1;
                it.status = "revising".into();
            } else if brief.kind == "resume" {
                it.deaths += 1;
                it.status = "working".into();
            } else {
                it.status = "working".into();
            }
        } else if role == "reviewer" {
            it.reviewer_agent = agent.into();
            it.status = "in_review".into();
            if brief.kind == "resume" {
                it.deaths += 1;
            }
        }
        if it.acceptance.is_empty() {
            it.acceptance = brief.acceptance.iter().map(|a| a.id.clone()).collect();
        }
        if brief.kind == "drift" {
            it.drift = true;
        }
        let r = row(nb, agent);
        r.role = role.into();
        if !r.items.contains(&id) {
            r.items.push(id.clone());
        }
        push_event(nb, "brief", &id, agent, &brief.kind);
        true
    });
}

/// The attested report by `agent` (M6): `last_report` (owner) or `last_review` (reviewer), item
/// status `reported` / `in_review` -> `accepted`-ready / `revising`, `review_fails` and
/// `defect_fps` on a fail; event `report`.
pub fn on_report(
    session_dir: &Path,
    parent_id: &str,
    agent: &str,
    role: &str,
    attestation: &crate::brief::Attestation,
    defects: &[crate::brief::Defect],
) {
    if !is_orchestrator(parent_id) {
        return;
    }
    let a = attestation;
    let id = a.work_item.clone();
    log(
        Level::Info,
        "agent: report attested",
        json!({"op": "attest", "item": id, "agent": agent, "mismatches": a.mismatches.len(),
               "verified": a.verified.len(), "fabricated": a.fabricated.len()}),
    );
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX); // silent-ok: saturate, never fails in practice
    let mismatches = count(a.mismatches.len() + a.incomplete.len());
    let verified = count(a.verified.len());
    let verdict = a.verdict.clone().unwrap_or_default(); // silent-ok: no verdict = an owner report
    let fps: Vec<String> = defects.iter().map(crate::brief::defect_fp).collect();
    // A revision's record `base` is the previously reviewed head; no diff to `report_head` = no content change.
    let no_diff = role != "reviewer"
        && crate::brief::read_record(&super::agents::agents_dir(session_dir).join(agent))
            .is_some_and(|r| {
                !r.base.is_empty()
                    && !r.report_head.is_empty()
                    && crate::shell_guard::git_out(
                        Path::new(&r.tree),
                        &["diff", "--quiet", &r.base, &r.report_head],
                    )
                    .is_ok()
            });
    update(session_dir, "report", &id, agent, &mut |nb| {
        let Some(it) = nb.items.iter_mut().find(|i| i.id == id) else {
            return false;
        };
        let report = |status: &str| Report {
            id: a.report_id.clone(),
            status: status.into(),
            mismatches,
            verified_evidence: verified,
        };
        if role == "reviewer" {
            let pass = verdict == "pass" && a.clean();
            let status = match verdict.as_str() {
                "pass" if !pass => "pass-unverified",
                "" => a.status.as_str(),
                v => v,
            };
            it.last_review = Some(report(status));
            it.review_evidence = a.verified.clone();
            if pass {
                it.status = "reviewed".into();
            } else if verdict == "fail" {
                it.review_fails += 1;
                let repeat = fps.iter().any(|fp| it.defect_fps.contains(fp));
                it.defect_fps = fps.clone();
                // Stuck = the same defect twice; the fail cap is judged at the next brief.
                it.status = if repeat { "stuck" } else { "revising" }.into();
            }
        } else {
            it.last_report = Some(report(&a.status));
            if it.status == "accepted" && no_diff {
                log(
                    Level::Info,
                    "notebook: accept kept",
                    json!({"op": "notebook.accept_kept", "item": id, "reason": "no_diff"}),
                );
            } else {
                it.status = "reported".into();
            }
        }
        row(nb, agent).last_report_at = now();
        let said = if verdict.is_empty() {
            &a.status
        } else {
            &verdict
        };
        let detail = format!("{} {said}, mismatches {mismatches}", a.report_id);
        push_event(nb, "report", &id, agent, &detail);
        true
    });
}

/// A child of the orchestrator ended with a policy violation (M6): agent `violated`, its
/// `strikes` + 1; event `violation`.
pub fn on_violation(session_dir: &Path, parent_id: &str, agent: &str, strike: u32) {
    if !is_orchestrator(parent_id) {
        return;
    }
    update(session_dir, "violation", "", agent, &mut |nb| {
        let r = row(nb, agent);
        r.status = "violated".into();
        r.strikes = r.strikes.max(strike);
        push_event(nb, "violation", "", agent, &format!("strike {strike}"));
        true
    });
}

/// [`DIGEST_CHARS_ENV`]'s value as a cap.
pub fn digest_cap(raw: Option<&str>) -> usize {
    raw.and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_DIGEST_CHARS) // silent-ok: unset or invalid = the documented default
}

fn active_items(nb: &Notebook) -> impl Iterator<Item = &Item> {
    nb.items
        .iter()
        .filter(|i| !DONE_ITEMS.contains(&i.status.as_str()))
}

fn active_agents(nb: &Notebook) -> impl Iterator<Item = &AgentRow> {
    nb.agents.iter().filter(|a| a.status != "closed")
}

fn or_dash(s: &str) -> &str {
    if s.is_empty() { "-" } else { s }
}

/// The header, the active items and agents, the open strike count; never over `cap` chars.
pub fn digest(nb: &Notebook, strikes: u32, cap: usize) -> String {
    let mut lines = Vec::new();
    let t = &nb.task;
    if !(t.title.is_empty() && t.phase.is_empty()) {
        lines.push(format!(
            "Task: {} (phase {}, design {}, base {})",
            or_dash(&t.title),
            or_dash(&t.phase),
            or_dash(&t.design_doc),
            or_dash(&t.base_sha)
        ));
    }
    lines.push(
        "Items (id | status | title | owner | reviewer | revisions | review fails | deaths):"
            .into(),
    );
    let items: Vec<String> = active_items(nb)
        .map(|i| {
            format!(
                "- {} | {} | {} | {} | {} | {} | {} | {}",
                i.id,
                i.status,
                or_dash(&i.title),
                or_dash(&i.owner_agent),
                or_dash(&i.reviewer_agent),
                i.revisions,
                i.review_fails,
                i.deaths
            )
        })
        .collect();
    let agents: Vec<String> = active_agents(nb)
        .map(|a| {
            format!(
                "- {} | {} | {} | items {}",
                a.name,
                or_dash(&a.role),
                a.status,
                or_dash(&a.items.join(","))
            )
        })
        .collect();
    let empty_items = items.is_empty();
    lines.extend(items);
    if empty_items {
        lines.push("- none".into());
    }
    lines.push("Agents (name | role | status | items):".into());
    let empty_agents = agents.is_empty();
    lines.extend(agents);
    if empty_agents {
        lines.push("- none".into());
    }
    let footer = format!("Open strikes: {strikes}");
    let mut out = DIGEST_HEADER.to_string();
    let reserve = footer.len() + 80;
    let mut cut = 0;
    for (n, line) in lines.iter().enumerate() {
        if out.chars().count() + line.chars().count() + 1 + reserve > cap {
            cut = lines.len() - n;
            break;
        }
        out.push('\n');
        out.push_str(line);
    }
    if cut > 0 {
        out.push_str(&format!(
            "\n... {cut} more lines: notebook {{action: \"view\"}}"
        ));
    }
    out.push('\n');
    out.push_str(&footer);
    out.chars().take(cap).collect()
}

fn has_content(nb: &Notebook) -> bool {
    let open_task = !matches!(nb.task.phase.as_str(), "" | "idle");
    !(nb.items.is_empty() && nb.agents.is_empty() && !open_task)
}

/// What `merge_branch {agent}` merges: the agent's branch and worktree and the accepted items
/// it owns (O.M7d, ROADMAP §Multi-agent safeguards `Integration`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergePlan {
    pub branch: String,
    pub worktree: String,
    pub items: Vec<String>,
}

/// The merge gate on the Notebook side: `Err` = the refusal reason. Every item `agent` owns
/// (cancelled and rejected ones aside) is `accepted` or already `merged`, at least one accepted.
pub fn merge_check(session_dir: &Path, agent: &str) -> Result<MergePlan, String> {
    let nb = load(session_dir);
    let Some(row) = nb.agents.iter().find(|a| a.name == agent) else {
        let known: Vec<&str> = nb.agents.iter().map(|a| a.name.as_str()).collect();
        return Err(format!(
            "no agent \"{agent}\" in the Notebook (agents: {}).",
            or_dash(&known.join(", "))
        ));
    };
    if row.branch.is_empty() {
        return Err(format!(
            "agent \"{agent}\" has no branch: only a child started in its own worktree (`cwd`) is merged."
        ));
    }
    let owned: Vec<&Item> = nb
        .items
        .iter()
        .filter(|i| {
            i.owner_agent == agent && !["cancelled", "rejected"].contains(&i.status.as_str())
        })
        .collect();
    if owned.is_empty() {
        return Err(format!("agent \"{agent}\" owns no open work item."));
    }
    let open: Vec<String> = owned
        .iter()
        .filter(|i| !["accepted", "merged"].contains(&i.status.as_str()))
        .map(|i| format!("{} is {}", i.id, i.status))
        .collect();
    if !open.is_empty() {
        return Err(format!(
            "{}: accept it first (notebook verdict accept after a reviewer pass with verified evidence, or with override_reason).",
            open.join(", ")
        ));
    }
    let items: Vec<String> = owned
        .iter()
        .filter(|i| i.status == "accepted")
        .map(|i| i.id.clone())
        .collect();
    if items.is_empty() {
        return Err(format!("every item of \"{agent}\" is merged already."));
    }
    Ok(MergePlan {
        branch: row.branch.clone(),
        worktree: row.cwd.clone(),
        items,
    })
}

/// In-place `merge_branch` (design thread-settings P6): every `accepted` item `agent` owns reads
/// `merged` (its changes are already in the tree). Returns their ids.
pub fn merge_in_place(session_dir: &Path, agent: &str) -> Vec<String> {
    let ids: Vec<String> = load(session_dir)
        .items
        .iter()
        .filter(|i| i.owner_agent == agent && i.status == "accepted")
        .map(|i| i.id.clone())
        .collect();
    if ids.is_empty() {
        return ids;
    }
    update(session_dir, "merge", &ids.join(","), agent, &mut |nb| {
        for it in nb.items.iter_mut().filter(|i| ids.contains(&i.id)) {
            it.status = "merged".into();
        }
        push_event(nb, "merge", &ids.join(","), agent, "in place");
        true
    });
    ids
}

/// `merge_branch` ran: `conflict` = `None` -> the items read `merged`; `Some(files)` -> `conflict`
/// (the merge was aborted). Event `merge`.
pub fn on_merge(session_dir: &Path, agent: &str, plan: &MergePlan, conflict: Option<&[String]>) {
    let status = if conflict.is_some() {
        "conflict"
    } else {
        "merged"
    };
    update(
        session_dir,
        "merge",
        &plan.items.join(","),
        agent,
        &mut |nb| {
            for it in nb.items.iter_mut().filter(|i| plan.items.contains(&i.id)) {
                it.status = status.into();
                it.branch = plan.branch.clone();
                it.worktree = plan.worktree.clone();
            }
            // A branch renamed after spawn: cleanup_agent removes the one merged.
            if let Some(r) = nb.agents.iter_mut().find(|a| a.name == agent) {
                r.branch = plan.branch.clone();
            }
            let detail = match conflict {
                Some(files) => format!("{} conflict: {}", plan.branch, files.join(", ")),
                None => format!("{} merged", plan.branch),
            };
            push_event(nb, "merge", &plan.items.join(","), agent, &detail);
            true
        },
    );
}

/// The orphan sweep skips a worktree younger than this: another thread may have just added it
/// for a child and not yet recorded its row (docs/designs/worktree-lifecycle.md).
const ORPHAN_MIN_AGE: std::time::Duration = std::time::Duration::from_secs(900);

/// Both paths name the same dir (canonical where they exist).
fn same_dir(a: &Path, b: &Path) -> bool {
    let c = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()); // silent-ok: a missing path compares as written
    c(a) == c(b)
}

/// Worktrees some session still uses: every other session's ([`common::worktree_gc::live_refs`])
/// plus the `cwd` of this session's rows that are not `closed`, `except` aside.
fn live_refs(session_dir: &Path, except: &str) -> BTreeSet<PathBuf> {
    let mut live = session_dir
        .parent()
        .map(|root| common::worktree_gc::live_refs(root, Some(session_dir)))
        .unwrap_or_default(); // silent-ok: a session dir with no parent has no sibling sessions
    live.extend(
        load(session_dir)
            .agents
            .iter()
            .filter(|a| a.name != except && a.status != "closed" && !a.cwd.is_empty())
            .map(|a| PathBuf::from(&a.cwd)),
    );
    live
}

/// The tree a child's branch merges into: the registered extra checkout when `wt` is a worktree
/// of it, else the orchestrator's cwd (as `merge_branch` picks it).
pub(super) fn merge_target(ctx: &ToolCtx, wt: &Path) -> PathBuf {
    super::merge::extra_repo_of(&ctx.session_dir, wt).unwrap_or_else(|| ctx.cwd.clone())
}

/// Every item `agent` owns is merged (design main-only-repos D6): its uncommitted diff is already
/// in the integration tree, so its worktree holds nothing that is not landed elsewhere.
fn landed(session_dir: &Path, agent: &AgentRow) -> bool {
    let items = load(session_dir).items;
    let owned: Vec<&Item> = items
        .iter()
        .filter(|i| {
            i.owner_agent == agent.name && !["cancelled", "rejected"].contains(&i.status.as_str())
        })
        .collect();
    !owned.is_empty()
        && owned.iter().all(|i| {
            matches!(
                i.status.as_str(),
                "merged" | "merged_main" | "handed_to_owner"
            )
        })
}

/// Reset a main-only child's scratch worktree to its HEAD and drop its untracked files: its
/// landed diff is already in the integration tree, so the safe remove below must judge a clean,
/// merged tree (design main-only-repos D6). `Err` = the failing git call.
fn clear_scratch(wt: &Path) -> Result<(), String> {
    crate::shell_guard::git_out(wt, &["reset", "-q", "--hard", "HEAD"])?;
    crate::shell_guard::git_out(wt, &["clean", "-qfd"]).map(|_| ())
}

/// Remove agent `agent`'s worktree and branch (the row as read before any change) once merged
/// into the branch checked out in `target` ([`common::worktree_gc::try_remove`]); `Removed`
/// closes the row and clears its `cwd`. Returns the result field: `removed` | `kept: <reason>`.
/// A worktree another running agent of this process works in is kept (`running in <names>`).
pub(super) fn cleanup_agent(ctx: &ToolCtx, agent: &AgentRow, target: &Path) -> String {
    use common::worktree_gc::{self, Outcome};
    let session_dir = ctx.session_dir.as_path();
    let (name, wt, branch) = (
        agent.name.as_str(),
        agent.cwd.as_str(),
        agent.branch.as_str(),
    );
    let wt_path = Path::new(wt);
    // Design main-only-repos D6: a child may not commit, so its landed diff sits in its worktree as
    // an uncommitted change and the safe remove below would keep it `dirty`; every item it owns is
    // merged, so the tree is scratch and is reset first.
    if worktree_gc::cleanup_on()
        && !wt.is_empty()
        && wt_path.is_absolute()
        && agent.status != "working"
        && crate::shell_guard::main_only()
        && super::merge::running_in(ctx, wt_path, name).is_empty()
        && landed(session_dir, agent)
        && let Err(e) = clear_scratch(wt_path)
    {
        log(
            Level::Error,
            "notebook: main-only worktree not reset",
            json!({"op": "notebook_cleanup", "agent": name, "dir": wt, "error": e, "next": "the worktree is kept, cleanup refuses it"}),
        );
    }
    let outcome = if !worktree_gc::cleanup_on() {
        Outcome::Kept("cleanup off".into())
    } else if wt.is_empty() || branch.is_empty() || !wt_path.is_absolute() {
        Outcome::Kept("no worktree".into())
    } else if agent.status == "working" {
        Outcome::Kept("running".into())
    } else if let busy @ [_, ..] = super::merge::running_in(ctx, wt_path, name).as_slice() {
        Outcome::Kept(format!("running in {}", busy.join(", ")))
    } else {
        let main = worktree_gc::main_worktree(wt_path);
        // The target gone (merge_main removed the integration tree): judge against main.
        let tree = super::worktree::facts(target)
            .or_else(|| main.as_deref().and_then(super::worktree::facts));
        match (main, tree.as_ref().and_then(|f| f.branch.clone())) {
            (None, _) => Outcome::Kept("not a registered worktree".into()),
            (_, None) => Outcome::Kept(format!("no branch checked out in {}", target.display())),
            (Some(main), Some(into)) => worktree_gc::try_remove(
                &main,
                wt_path,
                branch,
                &into,
                &live_refs(session_dir, name),
                tree.as_ref().map(|f| f.toplevel.as_path()),
            ),
        }
    };
    let text = match &outcome {
        Outcome::Removed => "removed".to_owned(),
        Outcome::Kept(reason) => format!("kept: {reason}"),
    };
    log(
        Level::Info,
        "notebook: worktree cleanup",
        json!({"op": "notebook_cleanup", "agent": name, "dir": wt, "branch": branch, "target": target.display().to_string(), "outcome": text}),
    );
    if outcome == Outcome::Removed {
        update(session_dir, "cleanup", "", name, &mut |nb| {
            let r = row(nb, name);
            r.status = "closed".into();
            r.cwd.clear();
            push_event(nb, "cleanup", "", name, &format!("{branch} removed"));
            true
        });
    }
    text
}

/// An item whose owner wrote files must be merged (or closed); an item with no owner
/// (investigation, review only) is done once nobody works on it.
pub(super) fn handover_blocker(item: &Item) -> Option<String> {
    let done = [
        "merged",
        "merged_main",
        "handed_to_owner",
        "cancelled",
        "rejected",
    ]
    .contains(&item.status.as_str());
    if done || item.drift {
        return None;
    }
    if !item.owner_agent.is_empty() {
        return Some(format!(
            "{} is {}: merge it (merge_branch {{agent: \"{}\"}}) or close it",
            item.id, item.status, item.owner_agent
        ));
    }
    ["working", "in_review", "revising", "interrupted"]
        .contains(&item.status.as_str())
        .then(|| {
            format!(
                "{} is {}: wait for its report or close it",
                item.id, item.status
            )
        })
}

/// What happened to main at handover: `(Handover.main, status a merged item reads)`. No
/// integration branch (the thread's repo was not on main): `-`, items stay `merged`. Otherwise D3's
/// `merge_main` flips this to `merged` once it ran; until then the owner merges the branch.
fn main_outcome(session_dir: &Path, task: &TaskInfo) -> (&'static str, &'static str) {
    if let Some(done) = super::merge::merge_done(session_dir) {
        // D4 non-solo repo: main untouched, the branch pushed for the owner's PR.
        if done["outcome"] == "branch_pushed" {
            return ("branch_pushed", "handed_to_owner");
        }
        // A failed push left the merge on local main only: the owner pushes by hand.
        let unpushed = done["pushed"] == "failed";
        return (
            if unpushed {
                "merged_unpushed"
            } else {
                "merged"
            },
            "merged_main",
        );
    }
    if super::merge::merge_failed(session_dir).is_some() {
        return ("failed", "handed_to_owner");
    }
    if task.work_branch.is_empty() {
        ("-", "merged")
    } else {
        ("owner", "handed_to_owner")
    }
}

/// The drift review's verdict for the handover: `Ok("pass")`, `Ok("not needed")` (no approved
/// design), `Ok("override: <why>")`, or `Err` = the refusal.
pub(super) fn drift_verdict(
    nb: &Notebook,
    override_reason: Option<&str>,
    base_tree: Option<&str>,
) -> Result<String, String> {
    // No approved design (empty base_sha): no drift review, in place too (owner 2026-12-10).
    if nb.task.base_sha.is_empty() {
        log(
            Level::Info,
            "notebook: handover drift not needed",
            json!({"op": "notebook.handover", "drift": "not_needed", "reason": "no_approved_design"}),
        );
        return Ok("not needed".into());
    }
    // In place the drift base is the intake snapshot (P3), else the approved design's sha.
    let base = base_tree.unwrap_or(&nb.task.base_sha);
    let passed = nb.items.iter().filter(|i| i.drift).any(|i| {
        i.last_review
            .as_ref()
            .is_some_and(|r| r.status == "pass" && r.verified_evidence >= 1)
    });
    match (passed, override_reason) {
        (true, _) => Ok("pass".into()),
        (false, Some(why)) => Ok(format!("override: {why}")),
        (false, None) => Err(format!(
            "no passed drift review of {} against base {}: brief a reviewer with kind \"drift\" (agent {{agent: \"reviewer\", read_only: true, brief: {{work_item: \"DRIFT\", kind: \"drift\", goal, report: {{required: [\"verdict\", \"evidence\"]}}}}}}), or give override_reason.",
            or_dash(&nb.task.design_doc),
            base
        )),
    }
}

fn strikes(session_dir: &Path) -> u32 {
    crate::policy_guard::next_strike(session_dir).saturating_sub(1)
}

fn current_digest(session_dir: &Path, nb: &Notebook) -> String {
    let cap = digest_cap(std::env::var(DIGEST_CHARS_ENV).ok().as_deref());
    digest(nb, strikes(session_dir), cap)
}

/// This turn's prompt as the model gets it (`run.rs`, after the prompt hook's block): an
/// orchestrator turn with a non-empty notebook starts with the digest (never the system prompt:
/// the prompt cache stays intact).
pub fn turn_prompt(session_dir: &Path, role: Option<Role>, prompt: String) -> String {
    match digest_note(session_dir, role) {
        Some(note) => format!("<system>{note}</system>\n\n{prompt}"),
        None => prompt,
    }
}

/// The `<system>` note body appended after a context compaction; `None` = no note (not the
/// orchestrator, or an empty notebook).
pub fn digest_note(session_dir: &Path, role: Option<Role>) -> Option<String> {
    if role != Some(Role::Orchestrator) {
        return None;
    }
    let nb = load(session_dir);
    has_content(&nb).then(|| current_digest(session_dir, &nb))
}

/// The violation warning's `Do instead:` line: `policy_guard::refusal_route`'s `next` (the
/// revision to the owner agent of the active item whose write scope holds a refused path, else
/// the delegation to the first role authorized for the refused class: writer for docs, coder
/// for source, ...).
pub fn do_instead(session_dir: &Path, refusal: &crate::policy_guard::Refusal) -> String {
    crate::policy_guard::refusal_route(refusal, Some(session_dir)).next
}

/// The revision line to the owner agent of the active item whose write scope holds one of
/// `paths`; `None` = no such item.
pub fn owner_revision(session_dir: &Path, paths: &[String]) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let nb = load(session_dir);
    let item = active_items(&nb)
        .filter(|i| !i.owner_agent.is_empty() && !i.scope.write.is_empty())
        .find(|i| {
            let globs = json!({"write": i.scope.write}).to_string();
            Scope::parse(&globs).is_ok_and(|scope| {
                paths
                    .iter()
                    .any(|p| scope.allows(Path::new(""), Path::new(p)))
            })
        })?;
    Some(format!(
        "work item {id} owns these files: send its owner a revision with send_message {{to: \"{owner}\", brief: {{work_item: \"{id}\", kind: \"revision\", revision: {{of_report, defects}}, ...}}}}.",
        id = item.id,
        owner = item.owner_agent
    ))
}

/// `notebook {action, ...}`: the orchestrator's one tool on its Notebook.
pub struct NotebookTool;

fn refuse(action: &str, reason: String) -> Result<String, ToolError> {
    log(
        Level::Warn,
        "notebook: action refused",
        json!({"op": "notebook_refuse", "action": action, "reason": reason}),
    );
    Ok(error_message(reason))
}

fn text_arg(input: &Value, key: &str) -> Option<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn strings(value: Option<&Value>) -> Option<Vec<String>> {
    let list = super::coerce_to_array(value.cloned())?;
    Some(
        list.as_array()?
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
    )
}

fn issue(tool_key: &str, message: &str) -> ToolError {
    invalid(NOTEBOOK, &[(tool_key.into(), message.into())], None)
}

/// The latest stored full result of agent `name` (`agents/<name>/result-R<n>.md`): its path
/// and digest, plus the text when `full`. `None` = the agent has none (or no brief record).
fn stored_result(session_dir: &Path, name: &str, full: bool) -> Option<Value> {
    let dir = super::agents::agents_dir(session_dir).join(name);
    let record = crate::brief::read_record(&dir)?;
    let rel = crate::brief::result_rel(name, record.seq);
    let text =
        std::fs::read_to_string(dir.join(format!("result-R{}.md", record.seq.max(1)))).ok()?; // silent-ok: no stored result = no field
    let mut out = json!({"file": rel});
    out["digest"] =
        crate::brief::result_digest(&text, &record, name, None).map_or(Value::Null, Value::String);
    if full {
        out["text"] = Value::String(text);
    }
    Some(out)
}

impl NotebookTool {
    fn view(&self, session_dir: &Path, input: &Value) -> Result<String, ToolError> {
        let nb = load(session_dir);
        let (item, agent, status) = (
            text_arg(input, "item"),
            text_arg(input, "agent"),
            text_arg(input, "status"),
        );
        if item.is_none() && agent.is_none() && status.is_none() {
            return Ok(current_digest(session_dir, &nb));
        }
        let status_ok = |s: &str| status.as_deref().is_none_or(|w| w == s);
        let items: Vec<&Item> = nb
            .items
            .iter()
            .filter(|i| match (&item, &agent) {
                (Some(id), _) => &i.id == id,
                (None, Some(a)) => &i.owner_agent == a || &i.reviewer_agent == a,
                (None, None) => true,
            })
            .filter(|i| status_ok(&i.status))
            .collect();
        let agents: Vec<&AgentRow> = nb
            .agents
            .iter()
            .filter(|a| match (&agent, &item) {
                (Some(name), _) => &a.name == name,
                (None, Some(id)) => a.items.contains(id),
                (None, None) => true,
            })
            .filter(|a| status_ok(&a.status))
            .collect();
        let mut out = json!({"items": items, "agents": agents});
        if let Some(name) = &agent {
            let full = input.get("full").and_then(Value::as_bool) == Some(true);
            if let Some(result) = stored_result(session_dir, name, full) {
                out["result"] = result;
            }
        }
        Ok(out.to_string())
    }

    fn plan(&self, session_dir: &Path, cwd: &Path, input: &Value) -> Result<String, ToolError> {
        let Some(list) = input.get("items").and_then(Value::as_array) else {
            return Err(issue(
                "items",
                "Invalid input: expected a non-empty array of {id, title?, scope?, acceptance?}",
            ));
        };
        if list.is_empty() {
            return Err(issue("items", "Invalid input: expected a non-empty array"));
        }
        let mut planned = Vec::new();
        for entry in list {
            let Some(id) = text_arg(entry, "id") else {
                return Err(issue(
                    "items[].id",
                    "Invalid input: expected a non-empty string",
                ));
            };
            planned.push((
                id,
                text_arg(entry, "title"),
                strings(entry.get("scope")),
                strings(entry.get("acceptance")),
            ));
        }
        let ids: Vec<String> = planned.iter().map(|p| p.0.clone()).collect();
        let cwd_branch = super::worktree::facts(cwd)
            .and_then(|f| f.branch)
            .filter(|b| !super::worktree::PROTECTED_BRANCHES.contains(&b.as_str()));
        update(session_dir, "plan", &ids.join(","), "", &mut |nb| {
            if nb.task.work_branch.is_empty()
                && nb.into_branch.is_empty()
                && let Some(b) = &cwd_branch
            {
                nb.into_branch = b.clone();
                log(
                    Level::Info,
                    "notebook: into_branch recorded",
                    json!({"op": "notebook_plan", "into_branch": b, "cwd": cwd.display().to_string()}),
                );
            }
            for (id, title, scope, acceptance) in &planned {
                let at = match nb.items.iter().position(|i| &i.id == id) {
                    Some(at) => at,
                    None => {
                        nb.items.push(Item {
                            id: id.clone(),
                            ..Item::default()
                        });
                        nb.items.len() - 1
                    }
                };
                let it = &mut nb.items[at];
                if let Some(t) = title {
                    it.title = t.clone();
                }
                if let Some(s) = scope {
                    it.scope.write = s.clone();
                }
                if let Some(a) = acceptance {
                    it.acceptance = a.clone();
                }
                push_event(nb, "plan", id, "", "");
            }
            true
        });
        Ok(json!({"planned": ids}).to_string())
    }

    fn verdict(&self, session_dir: &Path, input: &Value) -> Result<String, ToolError> {
        let Some(id) = text_arg(input, "item") else {
            return Err(issue("item", "Invalid input: expected a non-empty string"));
        };
        let verdict = text_arg(input, "verdict");
        let Some(verdict) =
            verdict.filter(|v| ["accept", "revise", "reject"].contains(&v.as_str()))
        else {
            return Err(issue(
                "verdict",
                "Invalid input: expected \"accept\" | \"revise\" | \"reject\"",
            ));
        };
        let override_reason = text_arg(input, "override_reason");
        let nb = load(session_dir);
        let Some(item) = nb.items.iter().find(|i| i.id == id) else {
            return refuse("verdict", unknown_item(&nb, &id));
        };
        if ["cancelled", "merged", "merged_main", "handed_to_owner"].contains(&item.status.as_str())
        {
            return refuse(
                "verdict",
                format!("Item {id} is {}: it takes no verdict.", item.status),
            );
        }
        // `last_review` = the reviewer's attested SAENGHARNESS_REPORT (`on_report`, M6).
        let passed = item
            .last_review
            .as_ref()
            .is_some_and(|r| r.status == "pass" && r.verified_evidence >= 1);
        if verdict == "accept" && !passed && override_reason.is_none() {
            return refuse(
                "verdict",
                format!(
                    "accept refused for {id}: its latest reviewer report is not a pass with at least 1 verified evidence id. Brief a reviewer first, or give override_reason (logged, shown at handover)."
                ),
            );
        }
        if verdict == "accept" && !passed {
            log(
                Level::Warn,
                "notebook: accept override",
                json!({"op": "notebook_verdict", "item": id, "override_reason": override_reason}),
            );
        }
        // D3: the accepting reviewer's evidence ids and the head it reviewed, as a note.
        let evidence = item.review_evidence.clone();
        let head = [&item.owner_agent, &item.reviewer_agent]
            .iter()
            .filter_map(|a| {
                crate::brief::read_record(&super::agents::agents_dir(session_dir).join(a))
            })
            .map(|r| r.report_head)
            .find(|h| !h.is_empty())
            .map_or_else(String::new, |h| format!(" @ {}", &h[..h.len().min(8)]));
        let note = format!("accepted: {}{head}", evidence.join(","));
        let mut status = String::new();
        update(session_dir, "verdict", &id, "", &mut |nb| {
            let Some(it) = nb.items.iter_mut().find(|i| i.id == id) else {
                return false;
            };
            it.status = match verdict.as_str() {
                // In place the changes are already in the tree: nothing to merge.
                "accept" if crate::shell_guard::in_place() => "merged",
                "accept" => "accepted",
                "revise" => "revising",
                _ => "rejected",
            }
            .into();
            if verdict == "accept" && !evidence.is_empty() {
                it.notes.push(Note {
                    ts: now(),
                    text: note.clone(),
                });
            }
            // M6: the revision brief (`on_brief`) counts `revisions`, not the verdict.
            if let Some(reason) = override_reason.as_ref().filter(|_| verdict == "accept") {
                it.override_reason = reason.clone();
            }
            status = it.status.clone();
            push_event(nb, "verdict", &id, "", &verdict);
            true
        });
        Ok(json!({"item": id, "status": status}).to_string())
    }

    fn note(&self, session_dir: &Path, input: &Value) -> Result<String, ToolError> {
        let Some(id) = text_arg(input, "item") else {
            return Err(issue("item", "Invalid input: expected a non-empty string"));
        };
        let Some(text) = text_arg(input, "text") else {
            return Err(issue("text", "Invalid input: expected a non-empty string"));
        };
        let chars = text.chars().count();
        if chars > NOTE_CHARS {
            return refuse(
                "note",
                format!("note refused: {chars} chars, the cap is {NOTE_CHARS}. Shorten it."),
            );
        }
        let nb = load(session_dir);
        if !nb.items.iter().any(|i| i.id == id) {
            return refuse("note", unknown_item(&nb, &id));
        }
        update(session_dir, "note", &id, "", &mut |nb| {
            let Some(it) = nb.items.iter_mut().find(|i| i.id == id) else {
                return false;
            };
            it.notes.push(Note {
                ts: now(),
                text: text.clone(),
            });
            push_event(nb, "note", &id, "", "");
            true
        });
        Ok(json!({"item": id, "noted": chars}).to_string())
    }

    fn close(&self, ctx: &ToolCtx, input: &Value) -> Result<String, ToolError> {
        let session_dir = ctx.session_dir.as_path();
        let nb = load(session_dir);
        match (text_arg(input, "agent"), text_arg(input, "item")) {
            (Some(name), _) => {
                let Some(agent) = nb.agents.iter().find(|a| a.name == name) else {
                    return refuse(
                        "close",
                        format!(
                            "No agent \"{name}\" in the Notebook: send_message {{}} lists them."
                        ),
                    );
                };
                update(session_dir, "close", "", &name, &mut |nb| {
                    row(nb, &name).status = "closed".into();
                    push_event(nb, "close", "", &name, "");
                    true
                });
                let target = merge_target(ctx, Path::new(&agent.cwd));
                let cleanup = cleanup_agent(ctx, agent, &target);
                Ok(json!({"agent": name, "status": "closed", "cleanup": cleanup}).to_string())
            }
            (None, Some(id)) => {
                if !nb.items.iter().any(|i| i.id == id) {
                    return refuse("close", unknown_item(&nb, &id));
                }
                update(session_dir, "close", &id, "", &mut |nb| {
                    if let Some(it) = nb.items.iter_mut().find(|i| i.id == id) {
                        it.status = "cancelled".into();
                    }
                    push_event(nb, "close", &id, "", "cancelled");
                    true
                });
                Ok(json!({"item": id, "status": "cancelled"}).to_string())
            }
            (None, None) => Err(issue("(root)", "close needs agent or item")),
        }
    }

    /// O.M7d: the task's end. Every item merged or closed and, after an approved design, a
    /// passed drift review; writes `orchestrator/handover.json` for the bot (phase `handover` ->
    /// `idle`).
    fn handover(&self, ctx: &ToolCtx, input: &Value) -> Result<String, ToolError> {
        let session_dir = ctx.session_dir.as_path();
        let override_reason = text_arg(input, "override_reason");
        let nb = load(session_dir);
        let tag = common::policy::guard_tag(common::policy::GUARD_MERGE);
        if super::merge::merge_pending(session_dir) {
            return refuse(
                "handover",
                format!(
                    "[BLOCKED] handover: the owner has not answered the merge card yet; end your turn {tag}"
                ),
            );
        }
        let blockers: Vec<String> = nb.items.iter().filter_map(handover_blocker).collect();
        if !blockers.is_empty() {
            return refuse(
                "handover",
                format!("handover refused: {}. {tag}", blockers.join("; ")),
            );
        }
        let base_tree = task_base_tree(session_dir);
        let drift = match drift_verdict(&nb, override_reason.as_deref(), base_tree.as_deref()) {
            Ok(d) => d,
            Err(why) => return refuse("handover", format!("handover refused: {why} {tag}")),
        };
        let leftovers = sweep(ctx, &nb);
        let head =
            crate::shell_guard::git_out(&ctx.cwd, &["rev-parse", "HEAD"]).unwrap_or_default(); // silent-ok: not a git tree = no head in the record
        let (main, handed) = main_outcome(session_dir, &nb.task);
        let status_of = |i: &Item| {
            if i.status == "merged" && !i.drift {
                handed.to_owned()
            } else {
                i.status.clone()
            }
        };
        let record = common::orchestrator_turn::Handover {
            ts: now(),
            title: nb.task.title.clone(),
            design_doc: nb.task.design_doc.clone(),
            base_sha: nb.task.base_sha.clone(),
            head: head.clone(),
            items: nb
                .items
                .iter()
                .map(|i| format!("{} {}", i.id, status_of(i)))
                .collect(),
            drift: drift.clone(),
            overrides: nb
                .items
                .iter()
                .filter(|i| !i.override_reason.is_empty())
                .map(|i| format!("{}: {}", i.id, i.override_reason))
                .chain(
                    nb.items
                        .iter()
                        .filter(|i| !i.extra_revision_reason.is_empty())
                        .map(|i| format!("{}: extra revision: {}", i.id, i.extra_revision_reason)),
                )
                .collect(),
            branch: common::orchestrator_turn::live_work_branch(&nb.task),
            main: main.into(),
            leftovers,
        };
        if let Err(e) = common::orchestrator_turn::write_handover(session_dir, &record) {
            log(
                Level::Error,
                "notebook: handover not written",
                json!({"op": "notebook_handover", "path": common::orchestrator_turn::handover_path(session_dir).display().to_string(), "error": e.to_string(), "next": "task stays open"}),
            );
            return refuse("handover", format!("handover not written: {e}"));
        }
        update(session_dir, "handover", "", "", &mut |nb| {
            for it in nb
                .items
                .iter_mut()
                .filter(|i| i.status == "merged" && !i.drift)
            {
                it.status = handed.into();
            }
            push_event(nb, "handover", "", "", &drift);
            true
        });
        // D4: every registered extra checkout reads landed, branch_pushed, failed or left.
        let repos = super::merge::repo_lines(session_dir);
        let pr = (main == "branch_pushed").then(|| format!("open a PR: {}", record.branch));
        log(
            Level::Info,
            "notebook: handover",
            json!({"op": "notebook_handover", "items": record.items, "drift": drift, "head": head, "overrides": record.overrides.len(), "leftovers": record.leftovers, "main": main, "repos": repos}),
        );
        Ok(json!({
            "repos": repos,
            "pr": pr,
            "handover": true,
            "items": record.items,
            "drift": drift,
            "overrides": record.overrides,
            "head": head,
            "branch": record.branch,
            "main": record.main,
            "leftovers": record.leftovers,
            "next": "The bot closes the task after this turn (phase handover -> idle). Your final answer: the summary for the owner, the branch to merge, open risks and follow-ups."
        })
        .to_string())
    }
}

/// Handover cleanup: every agent row with a worktree through [`cleanup_agent`], then the orphan
/// sweep of `<repo>-wt` into main ([`common::worktree_gc::sweep_orphans`]). Returns
/// `<dir> <branch>: <reason>` per kept worktree, the integration tree aside.
fn sweep(ctx: &ToolCtx, nb: &Notebook) -> Vec<String> {
    let session_dir = ctx.session_dir.as_path();
    let own = super::worktree::facts(&ctx.cwd).map(|f| f.toplevel);
    let mut seen: Vec<PathBuf> = own.iter().cloned().collect();
    if !nb.task.work_dir.is_empty() {
        seen.push(PathBuf::from(&nb.task.work_dir));
    }
    let mut leftovers = Vec::new();
    // A row whose dir is gone (removed already, or never a worktree) leaves nothing to report.
    for agent in nb
        .agents
        .iter()
        .filter(|a| Path::new(&a.cwd).is_absolute() && Path::new(&a.cwd).is_dir())
    {
        let wt = Path::new(&agent.cwd);
        if seen.iter().any(|s| same_dir(s, wt)) {
            continue;
        }
        seen.push(wt.to_path_buf());
        let target = merge_target(ctx, wt);
        let cleanup = cleanup_agent(ctx, agent, &target);
        if let Some(reason) = cleanup.strip_prefix("kept: ") {
            leftovers.push(format!("{} {}: {reason}", agent.cwd, agent.branch));
        }
    }
    let mut removed = 0;
    // The cwd may be gone (merge_main removed the integration tree): any row's repo serves.
    let main = common::worktree_gc::main_worktree(&ctx.cwd).or_else(|| {
        nb.agents
            .iter()
            .filter(|a| Path::new(&a.cwd).is_dir())
            .find_map(|a| common::worktree_gc::main_worktree(Path::new(&a.cwd)))
    });
    if let Some(main) = main {
        let into = super::worktree::facts(&main)
            .and_then(|f| f.branch)
            .unwrap_or_else(|| "main".into()); // silent-ok: a detached main checkout judges against `main`
        // A running child's tree (no child should run at handover) is live: kept and named.
        let running: Vec<(String, PathBuf)> = super::merge::running_cwds(ctx, "")
            .into_iter()
            .filter_map(|(name, cwd)| super::worktree::facts(&cwd).map(|f| (name, f.toplevel)))
            .collect();
        let mut live = live_refs(session_dir, "");
        live.extend(running.iter().map(|(_, tree)| tree.clone()));
        let swept =
            common::worktree_gc::sweep_orphans(&main, &into, &live, own.as_deref(), ORPHAN_MIN_AGE);
        removed = swept.removed.len();
        for (dir, branch, reason) in swept.kept {
            if seen.iter().any(|s| same_dir(s, &dir)) {
                continue;
            }
            let busy: Vec<&str> = running
                .iter()
                .filter(|(_, tree)| same_dir(tree, &dir))
                .map(|(name, _)| name.as_str())
                .collect();
            let reason = if busy.is_empty() {
                reason
            } else {
                format!("running in {}", busy.join(", "))
            };
            leftovers.push(format!("{} {branch}: {reason}", dir.display()));
        }
    }
    log(
        Level::Info,
        "notebook: handover sweep",
        json!({"op": "notebook_handover_sweep", "orphans_removed": removed, "leftovers": leftovers}),
    );
    leftovers
}

fn unknown_item(nb: &Notebook, id: &str) -> String {
    let known: Vec<&str> = nb.items.iter().map(|i| i.id.as_str()).collect();
    format!(
        "No item \"{id}\" in the Notebook (items: {}). Add it with notebook {{action: \"plan\"}}.",
        if known.is_empty() {
            "none".to_string()
        } else {
            known.join(", ")
        }
    )
}

impl Tool for NotebookTool {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: NOTEBOOK.into(),
            description: Some(
                "Your Notebook of this thread's work items and sub-agents (a file the system keeps; compaction never loses it). action: view (no filter = the digest; filter by item, agent or status), plan (add or edit items: id, title, scope = write globs, acceptance ids), verdict (accept | revise | reject an item; accept needs the item's reviewer pass with verified evidence, or override_reason), note (text on an item, max 500 chars), close (an agent: no more send_message; an item: cancelled), handover (the task's end: every item merged or closed and, after an approved design, a passed drift review or override_reason; the bot then closes the task). Agents and their status are recorded by the system."
                    .into(),
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["view", "plan", "verdict", "note", "close", "handover"]},
                    "item": {"type": "string", "description": "work item id (view filter, verdict, note, close)"},
                    "agent": {"type": "string", "description": "agent name (view filter, close)"},
                    "status": {"type": "string", "description": "view filter"},
                    "full": {"type": "boolean", "description": "view with agent: also return the agent's stored full result text"},
                    "items": {"type": "array", "description": "plan: items to add or edit", "items": {
                        "type": "object",
                        "properties": {
                            "id": {"type": "string"},
                            "title": {"type": "string"},
                            "scope": {"type": "array", "items": {"type": "string"}, "description": "root-relative write globs"},
                            "acceptance": {"type": "array", "items": {"type": "string"}}
                        },
                        "required": ["id"]
                    }},
                    "verdict": {"type": "string", "enum": ["accept", "revise", "reject"]},
                    "override_reason": {"type": "string", "description": "accept without a reviewer pass, or handover without a drift review: why (logged, shown at handover)"},
                    "text": {"type": "string", "description": "note text, max 500 chars"}
                },
                "required": ["action"],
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
            let s = ctx.session_dir.as_path();
            match input.get("action").and_then(Value::as_str) {
                Some("view") => self.view(s, &input),
                Some("plan") => self.plan(s, &ctx.cwd, &input),
                Some("verdict") => self.verdict(s, &input),
                Some("note") => self.note(s, &input),
                Some("close") => self.close(ctx, &input),
                Some("handover") => self.handover(ctx, &input),
                _ => Err(issue(
                    "action",
                    "Invalid input: expected \"view\" | \"plan\" | \"verdict\" | \"note\" | \"close\" | \"handover\"",
                )),
            }
        })
    }
}
