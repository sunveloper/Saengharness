//! Shell guard (ROADMAP §Guard engine, enforcement layers 3-5, TODO.md O.M3): the role run's
//! hooks around every tool call the pre-call file guard let through, and around the whole turn
//! (`run.rs` calls them; a `Some(Refusal)` is handled there as a violation, same as layer 2).
//! Layer 3 = `common::rule_hook` R7 before a `run_terminal_command` spawns; layer 4 = the
//! per-command tree diff (method C) and the turn-end cross-check (method A); layer 5 = the HEAD
//! guard. A denied change is restored ([`git::restore`]); a failed restore quarantines.
//! docs/orchestrator.md#shell-guard-and-restore.
//!
//! ponytail: writes outside the run's git tree, into gitignored paths, and network side effects
//! are not seen; layer 3 judges by class only, so a write inside the role's classes but outside
//! its brief scope is caught after it ran (layer 4, restored); a background command is judged at
//! turn end only.

mod git;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use common::policy::{self, Class, ClassCtx, Role, Verdict};
use common::rule_hook::{R7Ctx, shell_write_hit, shell_write_hit_full};
use serde_json::{Value, json};

use crate::log::Level;
use crate::policy_guard::{Refusal, class_of};
use crate::tools::{ToolCtx, log};

/// Env: `[orchestrator] post_diff` (`per_command` | `turn_end`, ROADMAP D8), set by the bot
/// (`bot::harness::orchestrator_env`). Unset = `per_command`.
pub const POST_DIFF_ENV: &str = "SAENGHARNESS_POLICY_POST_DIFF";
/// Env: `[orchestrator] full_shell` `1|0` (design unattended-run D1), set by the bot
/// (`bot::harness::orchestrator_env`). Unset or anything but `1` = off.
pub const FULL_SHELL_ENV: &str = "SAENGHARNESS_ORCH_FULL_SHELL";

thread_local! {
    /// Test seam ([`full_shell_for_test`]): overrides the env on this thread only.
    static FULL_SHELL_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Test seam: `Some` = `full_shell` on/off for this thread's guard calls (the env and the rule
/// hook's process-wide switch untouched); `None` = read the env again.
pub fn full_shell_for_test(on: Option<bool>) {
    FULL_SHELL_TEST.set(on);
}

fn full_shell_env() -> bool {
    std::env::var(FULL_SHELL_ENV).is_ok_and(|v| v.trim() == "1") // silent-ok: unset = off
}

/// `full_shell` holds for `role`: the env is on and the role is the orchestrator (children never).
fn full_shell(role: Role) -> bool {
    role == Role::Orchestrator && FULL_SHELL_TEST.get().unwrap_or_else(full_shell_env)
}

thread_local! {
    /// Test seam ([`main_only_for_test`]): overrides [`main_only`] on this thread only.
    static MAIN_ONLY_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Test seam: `Some` = main-only on/off for this thread's guard and spawn calls; `None` = read the
/// env again. The env itself is process-wide, so a test that sets it races every other test.
pub fn main_only_for_test(on: Option<bool>) {
    MAIN_ONLY_TEST.set(on);
}

/// This repo is main-only (design main-only-repos D1): the thread's seam, else
/// [`crate::tools::merge::main_only`] (the one env resolver, `SAENGHARNESS_ORCH_MAIN_ONLY`).
/// `agents.rs` (spawn seed, brief line), `brief.rs` and layer 3 read it through here.
pub fn main_only() -> bool {
    MAIN_ONLY_TEST
        .get()
        .unwrap_or_else(crate::tools::merge::main_only)
}

/// Test seam: `Some` = in-place on/off for this thread; `None` = read the env again
/// (`common::rule_hook::in_place_for_test`, so R7's push arm sees it too).
pub fn in_place_for_test(on: Option<bool>) {
    common::rule_hook::in_place_for_test(on);
}

/// The thread works in place (design thread-settings P0): env `SAENGHARNESS_WORKSPACE=in_place`,
/// one resolver `common::rule_hook::in_place`.
pub fn in_place() -> bool {
    common::rule_hook::in_place()
}

/// Children leave changes uncommitted and a diff base is a tree snapshot (P0): main-only or
/// in place.
pub fn shared_tree() -> bool {
    main_only() || in_place()
}

/// A child's `git commit`/`stash`/`commit-tree` in a main-only repo (design main-only-repos D4,
/// layer 3): every change stays uncommitted in its worktree and `merge_main` makes the one commit
/// on main, so its hooks run where they expect to. Fail closed (W3 D3): a git subcommand the
/// classifier cannot read (`git $(echo commit)`) is refused too, since it could be one of them.
fn main_only_hit(role: Role, command: &str) -> Option<common::rule_hook::ShellHit> {
    let mut found: Option<(String, bool)> = None;
    for segment in common::rule_hook::segments(command) {
        match git_subcommand(segment) {
            GitWord::NotGit => {}
            GitWord::Unreadable => {
                found = Some(("git <unreadable subcommand>".to_owned(), false));
                break;
            }
            GitWord::Sub(sub) if matches!(sub.as_str(), "commit" | "stash" | "commit-tree") => {
                found = Some((format!("git {sub}"), true));
                break;
            }
            GitWord::Sub(_) => {}
        }
    }
    let (what, readable) = found?;
    let in_place_hit = readable && in_place() && !main_only();
    let reason = if in_place_hit {
        format!(
            "the {} role never commits or stashes in an in-place workspace; leave every change uncommitted in the shared tree, the top-level turn commits at handover {}",
            role.id(),
            policy::guard_tag(policy::GUARD_WORKSPACE)
        )
    } else if readable {
        format!(
            "the {} role never commits or stashes in a main-only repo; leave every change uncommitted in your worktree, and merge_main lands it on main",
            role.id()
        )
    } else {
        format!(
            "the {} role runs git only in a form the guard can read in a main-only repo: a variable or command substitution could be `commit`; write the subcommand out plainly (never commit or stash here, merge_main lands the changes on main)",
            role.id()
        )
    };
    Some(common::rule_hook::ShellHit {
        what,
        reason,
        paths: Vec::new(),
        classes: vec![Class::Vcs],
        kind: Some(if in_place_hit {
            "workspace:child_commit"
        } else {
            "shell:main_only_commit"
        }),
    })
}

/// What one `segments()` piece is.
enum GitWord {
    /// The piece runs something else.
    NotGit,
    /// `git <sub>` with a readable subcommand word.
    Sub(String),
    /// `git <word>` that cannot be read (a variable, a `$(...)`, a quote).
    Unreadable,
}

/// The git subcommand of one `segments()` piece (`git -C <dir> commit` -> `commit`).
fn git_subcommand(segment: &str) -> GitWord {
    let mut words = segment.split_whitespace();
    if words.next() != Some("git") {
        return GitWord::NotGit;
    }
    while let Some(w) = words.next() {
        if matches!(
            w,
            "-C" | "-c"
                | "--git-dir"
                | "--work-tree"
                | "--namespace"
                | "--exec-path"
                | "--config-env"
        ) {
            words.next(); // its value
            continue;
        }
        if w.starts_with('-') {
            continue;
        }
        // A quote, a variable or a command substitution hides the word: the caller decides.
        return if w.contains(['$', '`', '(', ')', '"', '\'', '%']) {
            GitWord::Unreadable
        } else {
            GitWord::Sub(w.to_owned())
        };
    }
    GitWord::NotGit
}

/// The repo at `dir` lands main itself: `rule_hook::push_not_solo_reasons` empty (the same
/// predicate `merge_main` uses).
fn solo(dir: &Path) -> bool {
    common::rule_hook::push_not_solo_reasons(dir, &common::rule_hook::env_owner_emails()).is_empty()
}
/// The tool layers 3-4 judge.
const TERMINAL: &str = "run_terminal_command";
/// The `tool` of a turn-end catch ([`turn_end`]): the ladder counts these per turn.
pub const TURN_END: &str = "turn_end";

/// What a turn keeps from its start to its end (the layer 4 turn-end cross-check).
#[derive(Debug, Default)]
pub struct TurnGuard {
    /// The repo top level and its start state; `None` = no role, or not a git repo.
    start: Option<TurnStart>,
    /// The run's brief write scope (`LlmRunner::scope`, M6): layers 4-5 judge a changed path
    /// against it as the pre-call guard does (`policy::check`).
    scope: Option<policy::Scope>,
    /// The turn-end ref check judges every ref change since the last pinned call (CG.5): set when
    /// a child started a background command, the per-command diff is off, or a pre-call ref probe
    /// failed. Unset = a ref moved outside a foreground child call came from another process.
    /// ponytail: stays set after the background command ended; upgrade = ask the registry.
    judge_all: bool,
    /// `judge_all` was set only by background commands ([`TurnGuard::bg_commands`]): the turn-end
    /// ref check judges them with their own command text, as a foreground call is.
    bg_only: bool,
    /// Command texts of the background calls this child started this turn.
    bg_commands: Vec<String>,
    /// Tree paths a per-call refusal (layers 4-5, restored or not restored) already counted this
    /// turn: the turn-end check restores them again without a new refusal, so one slip costs one
    /// strike. A path refused only at layer 3 (nothing ran) is not in it.
    /// ponytail: a second background write of a counted path is restored silently, not struck;
    /// upgrade = key the set by the call that wrote it.
    counted: BTreeSet<String>,
}

impl TurnGuard {
    /// A background call: judge every ref at turn end, with its command text when nothing else
    /// forced `judge_all`.
    fn note_background(&mut self, input: &Value) {
        self.bg_only |= !self.judge_all;
        self.judge_all = true;
        let command = input
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default(); // silent-ok: no command = names no ref
        self.bg_commands.push(command.to_owned());
    }

    /// Judge every ref at turn end, with no command text to excuse any (a failed probe, per-command
    /// diff off, or a ref left moved).
    fn judge_everything(&mut self) {
        self.judge_all = true;
        self.bg_only = false;
    }

    /// The command text the turn-end ref check judges with: the joined background commands when
    /// they alone set `judge_all`, else `None`.
    fn turn_end_command(&self) -> Option<String> {
        self.bg_only.then(|| {
            self.bg_commands.join(
                "
",
            )
        })
    }

    /// This turn's write scope (`run.rs` passes `LlmRunner::scope`).
    pub fn with_scope(mut self, scope: Option<policy::Scope>) -> Self {
        self.scope = scope;
        self
    }

    /// The turn ended after a clean [`turn_end_check`]: spend the merged-path excusals as
    /// [`turn_end`] would, without a second tree diff.
    pub fn spend_excused(self) {
        if let Some(start) = &self.start {
            take_excused(&start.root);
        }
    }
}

#[derive(Debug)]
struct TurnStart {
    root: PathBuf,
    snap: git::Snap,
    tree: String,
    /// Branch tips at turn start (current branch excluded): the targets a child may bring in.
    tips: Vec<String>,
    /// The ref baseline: the turn-start set, moved forward by each adopted outside move
    /// ([`adopt_outside`]; a foreground call's own moves are restored by [`after_call`]); the
    /// turn-end check compares against it.
    refs: git::Refs,
    /// Write-ledger stamp at turn start: file-tool writes of other agents after it are not this
    /// turn's shell changes (in place).
    stamp: u64,
}

/// What one tool call keeps from before it runs to after it ran (per-command tree diff).
#[derive(Debug)]
pub struct CallGuard {
    role: Role,
    root: PathBuf,
    pre: git::Snap,
    /// The ref set before the call; `None` = the probe failed (logged), refs not compared.
    refs: Option<git::Refs>,
    /// [`git::targets`] before the call: a rebase that finishes in the call removes its `onto`.
    targets: Vec<String>,
    /// Write-ledger stamp when the call started.
    stamp: u64,
}

/// Drops from `changed` the paths another agent wrote with its file tools since `since` (in place
/// only; design feedback-1210b-fixes D2). A path the caller wrote itself stays judged.
fn ledger_excuse(ctx: &ToolCtx, root: &Path, since: u64, changed: &mut BTreeSet<String>) {
    if !in_place() || changed.is_empty() {
        return;
    }
    let agent = crate::write_ledger::agent_id();
    let others = crate::write_ledger::others_since(&ctx.session_dir, &agent, root, since);
    let before = changed.len();
    changed.retain(|p| !others.contains(p));
    let n = before - changed.len();
    if n > 0 {
        log(
            Level::Info,
            "policy: ledger excused",
            json!({"op": "shell_guard.ledger_excused", "paths": n, "agent": agent}),
        );
    }
}

/// The repo top level of `dir` (the ledger keys its paths by it).
pub(crate) fn toplevel(dir: &Path) -> Option<PathBuf> {
    git::toplevel(dir)
}

/// The paths a change touched that `role` may not write, with their classes and the first deny
/// reason: `policy::check` as the pre-call guard judges a file tool (class matrix, then the brief
/// write scope, M6).
struct Denied {
    paths: Vec<String>,
    classes: Vec<Class>,
    reason: Option<String>,
}

fn denied_paths(
    role: Role,
    ctx: &ToolCtx,
    root: &Path,
    scope: Option<&policy::Scope>,
    paths: &BTreeSet<String>,
    skip_state: bool,
) -> Denied {
    let rooted = ToolCtx {
        cwd: root.to_path_buf(),
        ..ctx.clone()
    };
    let state = crate::policy_guard::state_dirs(&ctx.session_dir);
    let ignored = |rel: &str| crate::tools::ignore::is_file_ignored(root, rel, false);
    let first = |p: &Path| crate::policy_guard::first_line(p);
    let class_ctx = ClassCtx {
        state_dirs: &state,
        ignored: Some(&ignored),
        first_line: Some(&first),
    };
    let mut out = Denied {
        paths: Vec::new(),
        classes: Vec::new(),
        reason: None,
    };
    for p in paths {
        let class = class_of(&rooted, p);
        if skip_state && class == Class::AgentState {
            continue; // the harness itself writes the session between calls
        }
        if let Verdict::Deny { reason, .. } =
            policy::check(role, root, Path::new(p), scope, &class_ctx)
        {
            out.paths.push(p.clone());
            out.classes.push(class);
            out.reason.get_or_insert(reason);
        }
    }
    out
}

/// `Ok` = the value; `Err` = ERROR `policy: snapshot failed` and `None` (the caller skips that
/// check).
fn logged<T>(result: Result<T, String>, at: &str, next: &str) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            log(
                Level::Error,
                "policy: snapshot failed",
                json!({"at": at, "error": error, "next": next}),
            );
            None
        }
    }
}

fn snapshot(root: &Path, at: &str) -> Option<git::Snap> {
    let started = Instant::now();
    let snap = logged(
        git::snapshot(root),
        at,
        "this check skipped; the turn-end check still runs",
    )?;
    log(
        Level::Debug,
        "policy: snapshot",
        json!({"at": at, "root": root.display().to_string(), "ms": started.elapsed().as_millis() as u64, "files": snap.files()}),
    );
    Some(snap)
}

/// At the turn's start, once the tool context exists. `role` = `None` for `base3`/`browser`.
pub fn turn_start(role: Option<Role>, ctx: &ToolCtx) -> TurnGuard {
    let Some(role) = role else {
        return TurnGuard::default();
    };
    // R4/R5 of the in-process rule hook step aside for R7 (design unattended-run D1); set
    // once, never cleared: one harness process runs one role.
    if role == Role::Orchestrator && full_shell_env() {
        common::rule_hook::set_full_shell_role(true);
    }
    let Some(root) = git::toplevel(&ctx.cwd) else {
        log(
            Level::Info,
            "policy: tree diff off",
            json!({"role": role.id(), "cwd": ctx.cwd.display().to_string(), "reason": "not a git repo", "next": "only the shell command guard (layer 3) runs"}),
        );
        return TurnGuard::default();
    };
    let started = Instant::now();
    let snap = snapshot(&root, "turn_start");
    let tree = logged(
        git::worktree_tree(&root),
        "turn_start",
        "turn-end check off",
    );
    let refs = logged(
        git::refs(&root),
        "turn_start",
        "no target is trusted and refs are not compared",
    )
    .unwrap_or_default(); // silent-ok: logged above
    let own = snap.as_ref().map(|s| s.own_ref.clone()).unwrap_or_default(); // silent-ok: no snapshot = no turn start at all
    let tips = git::trusted_tips(&refs, &own);
    let start = snap.zip(tree).map(|(snap, tree)| {
        log(
            Level::Info,
            "policy: snapshot",
            json!({"at": "turn_start", "role": role.id(), "ms": started.elapsed().as_millis() as u64, "files": snap.files()}),
        );
        // A top-level turn starts a fresh ledger (bounds its size); children keep sharing it.
        if role.top_level() && in_place() {
            crate::write_ledger::clear(&ctx.session_dir);
        }
        TurnStart {
            root,
            snap,
            tree,
            tips,
            refs,
            stamp: crate::write_ledger::stamp(),
        }
    });
    TurnGuard {
        start,
        scope: None,
        judge_all: false,
        bg_only: false,
        bg_commands: Vec::new(),
        counted: BTreeSet::new(),
    }
}

/// Refs moved since the baseline outside any foreground child call (CG.5: refs are shared by
/// every worktree, so the owner's merge in the main checkout moves them): WARN and keep them as
/// the new baseline. `now` = the current ref set of `root`; another repo's refs are not compared.
fn adopt_outside(turn: &mut TurnGuard, role: Role, root: &Path, now: &git::Refs, at: &str) {
    if turn.judge_all || role.top_level() {
        return;
    }
    let Some(start) = turn.start.as_mut().filter(|s| s.root == root) else {
        return;
    };
    let names = git::ref_changes(&start.refs, now, &start.snap.own_ref);
    if !names.is_empty() {
        log(
            Level::Warn,
            "policy: ref moved outside child calls",
            json!({"op": at, "role": role.id(), "refs": names, "next": "kept, not judged"}),
        );
    }
    start.refs = now.clone();
}

/// The dir a `run_terminal_command` runs in (`cwd` argument against the turn's cwd, or the
/// dir the tool falls back to when that cwd was removed).
fn command_dir(input: &Value, ctx: &ToolCtx) -> PathBuf {
    let cwd = input
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|c| !c.trim().is_empty());
    let root = crate::tools::terminal::cwd_fallback(&ctx.cwd, cwd).map_or(ctx.cwd.clone(), |f| f.0);
    match cwd {
        Some(c) => root.join(c),
        None => root,
    }
}

/// `path` as a comparison key: posix, lower case on Windows (a Windows path is case-blind).
fn scratch_key(path: &Path) -> String {
    let key = crate::tools::paths::posix(&crate::tools::paths::normalize(path));
    if cfg!(windows) {
        key.to_lowercase()
    } else {
        key
    }
}

/// A Git Bash drive path `/c/Users/x` as `C:/Users/x` (Windows only).
fn git_bash_drive(raw: &str) -> Option<String> {
    let b = raw.as_bytes();
    let drive = cfg!(windows)
        && b.len() >= 2
        && b[0] == b'/'
        && b[1].is_ascii_alphabetic()
        && b.get(2).is_none_or(|c| *c == b'/');
    drive.then(|| format!("{}:{}", b[1] as char, &raw[2..]))
}

/// True when the target `raw` of a command run in `dir` is the session scratch dir
/// (`scratch` = its [`scratch_key`]) or under it: every role may write there.
/// ponytail: lexical only, a symlink under scratch is not followed.
fn under_scratch(scratch: &str, dir: &Path, raw: &str) -> bool {
    let raw = raw.trim();
    let full = match git_bash_drive(raw) {
        Some(p) => PathBuf::from(p),
        None => dir.join(raw),
    };
    let key = scratch_key(&full);
    key == scratch
        || key
            .strip_prefix(scratch)
            .is_some_and(|r| r.starts_with('/'))
}

fn per_command() -> bool {
    match std::env::var(POST_DIFF_ENV) {
        Ok(v) => v.trim() != "turn_end",
        Err(_) => true, // silent-ok: unset = the per_command default
    }
}

/// Before a role's tool call runs: `Err` = refused before it runs (layer 3, nothing ran);
/// `Ok(Some)` = judge the call again in [`after_call`].
pub fn before_call(
    turn: &mut TurnGuard,
    role: Role,
    tool: &str,
    input: &Value,
    ctx: &ToolCtx,
) -> Result<Option<CallGuard>, Refusal> {
    if tool != TERMINAL {
        return Ok(None);
    }
    let command = input
        .get("command")
        .or_else(|| input.get("cmd"))
        .and_then(Value::as_str)
        .unwrap_or_default(); // silent-ok: no command = the tool reports it itself
    let dir = command_dir(input, ctx);
    let scratch = scratch_key(&crate::tools::terminal::scratch_dir(&ctx.session_dir));
    let class = |p: &str| {
        if under_scratch(&scratch, &dir, p) {
            Class::Generated // SAENGHARNESS_SCRATCH: outside the tree, every role may write it
        } else {
            class_of(ctx, &dir.join(p).to_string_lossy())
        }
    };
    let git = |args: &[&str]| git::git(&dir, args).ok(); // silent-ok: R7 reads a failed git as "no files"
    let r7 = R7Ctx {
        role,
        class_of: &class,
        git: &git,
    };
    let full = full_shell(role);
    let solo_cache = std::cell::RefCell::new(BTreeMap::<Option<String>, bool>::new());
    let solo_of = |c: Option<&str>| {
        *solo_cache
            .borrow_mut()
            .entry(c.map(str::to_owned))
            .or_insert_with(|| solo(&c.map_or(dir.clone(), |c| dir.join(c))))
    };
    let hit = if full {
        shell_write_hit_full(command, &r7, &solo_of)
    } else {
        shell_write_hit(command, &r7)
    };
    // Design orchestrator-git-open D1: in full mode R7 gives no class hit; a hit with a git/deploy
    // `kind` is the dangerous set, which runs at once (`auto_run` of this module, `run.rs`).
    // Design main-only-repos D4: a child never commits or stashes in a main-only repo; the
    // orchestrator lands the integration tree with `merge_main` (one commit on main, hooks on).
    let hit = if !role.top_level() && shared_tree() {
        main_only_hit(role, command).or(hit)
    } else {
        hit
    };
    // Feedback #22: the orchestrator's `git rebase <trusted ref>` on its own non-main branch
    // brings in reviewed content only (AGENTS.md prescribes it when check-push says behind).
    let hit = hit.filter(|h| {
        let exempt = role == Role::Orchestrator
            && h.kind.is_none()
            && turn.start.as_ref().is_some_and(|s| {
                git::own_rebase_trusted(&dir, command, &s.tips)
            });
        if exempt {
            log(
                Level::Info,
                "policy: own-branch rebase onto trusted ref allowed",
                json!({"op": "shell_guard.own_rebase", "role": role.id(), "next": "layers 4-5 excuse brought-in paths"}),
            );
        }
        !exempt
    });
    if full && hit.is_none() && shell_write_hit(command, &r7).is_some() {
        let (cmd, _) = common::redact::scrub(&common::redact::global().redact(command));
        let branch = git(&["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default(); // silent-ok: log field only
        log(
            Level::Info,
            "orchestrator: command let through by full_shell",
            json!({"op": "orchestrator.full_shell", "cmd": cmd.chars().take(200).collect::<String>(), "repo": dir.display().to_string(), "branch": branch.trim(), "solo": solo_of(None)}),
        );
    }
    if let Some(hit) = hit {
        log(
            Level::Warn,
            "policy: command refused",
            json!({"op": tool, "role": role.id(), "rule": "R7", "what": hit.what, "kind": hit.kind, "paths": hit.paths, "next": "not run"}),
        );
        return Err(Refusal {
            role,
            tool: tool.to_owned(),
            paths: hit.paths,
            classes: hit.classes,
            reason: hit.reason,
            kind: hit.kind,
            layer: 3,
            restored: false,
            quarantined: false,
        });
    }
    Ok(watch(turn, role, input, ctx))
}

/// The owner's approval key of a dangerous `full_shell` command (design orchestrator-open-shell
/// D2): the refusal `kind` without its `shell:` prefix, a `-` and the first 12 hex of the redacted
/// command's sha256, so a grant covers that one command text only. The shape is what
/// `common::approval::is_valid_key` accepts (`shell:<name>` with `[a-z0-9_-]`), so an owner
/// "approve for session" click really persists as a task grant.
pub fn approval_key(kind: &str, command: &str) -> String {
    let (cmd, _) = common::redact::scrub(&common::redact::global().redact(command));
    let hash = crate::policy_guard::sha256_hex(cmd.as_bytes());
    format!(
        "shell:{}-{}",
        kind.trim_start_matches("shell:"),
        &hash[..12]
    )
}

/// Design orchestrator-git-open D2: layer 3's `refusal` runs at once, as `Granted` (no card, no
/// header, no strike), when the orchestrator is in full mode and the hit names a git/deploy
/// `kind`; `false` = refuse as today.
pub fn auto_run(role: Role, input: &Value, refusal: &Refusal) -> bool {
    let Some(kind) = refusal.kind.filter(|_| full_shell(role)) else {
        return false;
    };
    // Design thread-settings P7: an always-card kind waits for the owner ([`owner_card`]).
    if common::approval::always_cards(kind) {
        return false;
    }
    let command = input
        .get("command")
        .or_else(|| input.get("cmd"))
        .and_then(Value::as_str)
        .unwrap_or_default(); // silent-ok: no command = nothing to log, the tool reports it
    let (cmd, _) = common::redact::scrub(&common::redact::global().redact(command));
    log(
        Level::Info,
        "orchestrator: dangerous command run by full_shell",
        json!({"op": "orchestrator.full_shell", "decision": "auto", "kind": kind, "cmd": cmd.chars().take(200).collect::<String>()}),
    );
    true
}

/// Design thread-settings P7: the owner-card key of a layer-3 `refusal` whose kind always cards
/// (`common::approval::ALWAYS_CARD_KINDS`, top-level only); `None` = refuse as usual. The key is
/// the kind alone, no command hash: every push differs, and the owner's session grant covers
/// every later push of the thread until `!clear` (owner 2026-12-07).
pub fn owner_card(role: Role, _input: &Value, refusal: &Refusal) -> Option<String> {
    let kind = refusal
        .kind
        .filter(|k| role.top_level() && common::approval::always_cards(k))?;
    log(
        Level::Info,
        "rule hook: in-place push waits for the owner's card",
        json!({"op": "rule_hook.push_in_place", "decision": "card", "kind": kind, "role": role.id()}),
    );
    Some(kind.to_owned())
}

/// The layers 4-5 setup of one call, the part of [`before_call`] after layer 3: `Some` = judge
/// it again in [`after_call`].
fn watch(turn: &mut TurnGuard, role: Role, input: &Value, ctx: &ToolCtx) -> Option<CallGuard> {
    let command = input
        .get("command")
        .or_else(|| input.get("cmd"))
        .and_then(Value::as_str)
        .unwrap_or_default(); // silent-ok: no command = names no ref
    let dir = command_dir(input, ctx);
    // Design orchestrator-git-open D1: the full_shell orchestrator's call is not judged; the
    // snapshot only feeds the `what=shell_write` log of [`after_call`].
    if full_shell(role) {
        let root = git::toplevel(&dir)?;
        return snapshot(&root, "before_call").map(|pre| CallGuard {
            role,
            root,
            pre,
            refs: None,
            targets: Vec::new(),
            stamp: crate::write_ledger::stamp(),
        });
    }
    if !per_command() {
        turn.judge_everything();
        return None;
    }
    let Some(root) = git::toplevel(&dir) else {
        return None;
    };
    let refs = logged(
        git::refs(&root),
        "before_call",
        "refs not compared for this call; the turn-end check judges every ref",
    );
    match &refs {
        Some(now) => adopt_outside(turn, role, &root, now, "before_call"),
        None => turn.judge_everything(),
    }
    if input.get("process_type").and_then(Value::as_str) == Some("BACKGROUND") {
        turn.note_background(input); // its ref moves land between calls: judged at turn end
    }
    let targets = match git::targets(&root, command, false) {
        Ok(t) => t,
        Err(error) => {
            log(
                Level::Error,
                "policy: brought-in probe failed",
                json!({"op": TERMINAL, "at": "before_call", "role": role.id(), "error": error, "next": "only post-call targets count"}),
            );
            Vec::new()
        }
    };
    snapshot(&root, "before_call").map(|pre| CallGuard {
        role,
        root,
        pre,
        refs,
        targets,
        stamp: crate::write_ledger::stamp(),
    })
}

/// [`watch`] for a call whose layer-3 refusal [`auto_run`] let through (D2).
pub fn before_call_auto(
    turn: &mut TurnGuard,
    role: Role,
    input: &Value,
    ctx: &ToolCtx,
) -> Option<CallGuard> {
    watch(turn, role, input, ctx)
}

/// Design orchestrator-git-open D1: INFO `what=shell_write` with the paths one unjudged
/// full_shell call changed (first 20, then `more`); nothing is restored or struck.
fn log_shell_write(root: &Path, pre: &git::Snap) {
    let Some(post) = snapshot(root, "after_call") else {
        return;
    };
    let Some(changed) = logged(
        git::changed(root, pre, &post),
        "after_call",
        "shell_write log skipped",
    ) else {
        return;
    };
    if changed.is_empty() {
        return;
    }
    let paths: Vec<&String> = changed.iter().take(20).collect();
    log(
        Level::Info,
        "orchestrator: shell changes kept by full_shell",
        json!({"op": "orchestrator.full_shell", "what": "shell_write", "repo": root.display().to_string(), "paths": paths, "more": changed.len() - paths.len()}),
    );
}

thread_local! {
    /// Test seam ([`before_restore_for_test`]): runs once on this thread right before a restore's
    /// compare-and-swap check.
    static BEFORE_RESTORE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}

/// Test seam: `hook` runs once (this thread) after the check judged a call and before its
/// restore, as another process writing a path in between would; `None` clears it.
pub fn before_restore_for_test(hook: Option<Box<dyn FnOnce()>>) {
    BEFORE_RESTORE.set(hook);
}

/// Text the refusal reason carries when a restore skipped paths ([`state_line`] reads it).
const CHANGED_SINCE: &str = "not restored, changed after the check by another process";

/// Restore compare-and-swap (design cpp-feedback-guards D1b): the paths of `paths` still as
/// `judged` saw them (restore them) and those changed since (WARN, never overwritten).
fn split_changed_since(
    role: Role,
    root: &Path,
    judged: &git::Judged,
    paths: &[String],
    layer: u8,
) -> Result<(Vec<String>, Vec<String>), String> {
    if let Some(hook) = BEFORE_RESTORE.take() {
        hook();
    }
    let since = git::changed_since(root, judged, paths)
        .map_err(|e| format!("restore compare-and-swap probe: {e}"))?;
    for path in &since {
        log(
            Level::Warn,
            "policy: restore skipped",
            json!({"op": "shell_guard.restore", "skipped": "changed_since", "path": path, "role": role.id(), "layer": layer, "next": "kept as is, not overwritten"}),
        );
    }
    Ok(paths.iter().cloned().partition(|p| !since.contains(p)))
}

/// Restores `denied.paths` to `pre` and builds the refusal (`restored` or `quarantined`).
/// `background` = the judged call started a background command, which may still hold or rewrite
/// the paths: a failed or incomplete restore then reads `restored: false, quarantined: false`
/// ("not restored", soft; the turn-end check restores again without a new strike).
#[allow(clippy::too_many_arguments)]
fn undo(
    role: Role,
    tool: &str,
    root: &Path,
    pre: &git::Snap,
    judged: git::Judged,
    denied: Denied,
    layer: u8,
    background: bool,
) -> Refusal {
    let Denied {
        paths,
        classes,
        reason,
    } = denied;
    // Compare-and-swap first: the HEAD guard's move would make every path read as changed.
    let split = split_changed_since(role, root, &judged, &paths, layer);
    let skipped = split.as_ref().map(|(_, s)| s.clone()).unwrap_or_default(); // silent-ok: an Err fails the outcome below
    let head = match judged {
        git::Judged::Call(post) if layer == 5 => git::move_head_back(root, pre, post),
        _ => Ok(()),
    };
    // The restore's own third snapshot compares content; the on-disk presence is re-checked too
    // so "restored" is never said while a path is still (or no longer) there.
    // A refused merge that stopped before its commit leaves MERGE_HEAD and a staged index: abort
    // it so the restore ends in the clean pre-merge state, not a half merge.
    let head = head.and_then(|()| match git::abort_new_merge(root, pre) {
        Ok(aborted) => {
            if aborted {
                log(
                    Level::Info,
                    "policy: merge aborted",
                    json!({"op": "shell_guard.merge_abort", "role": role.id(), "layer": layer, "paths": paths}),
                );
            }
            Ok(())
        }
        Err(error) => {
            log(
                Level::Error,
                "policy: merge abort failed",
                json!({"op": "shell_guard.merge_abort", "role": role.id(), "layer": layer, "error": error, "next": "path restore only"}),
            );
            Ok(()) // the path restore below still runs and is verified
        }
    });
    // In a shared in-place tree a denied path that was absent before the call (an untracked new
    // file another agent may own) is struck but never deleted. ponytail: applies to every role
    // (the editor-lock holder is not known here); layer 5 (commit) restores as before so the
    // index stays consistent.
    let mut kept: Vec<String> = Vec::new();
    let split = split.and_then(|(keep, s)| {
        if !in_place() || layer == 5 {
            return Ok((keep, s));
        }
        let mut rest = Vec::new();
        for path in keep {
            if git::new_untracked(root, pre, &path)? {
                log(
                    Level::Warn,
                    "policy: restore skipped",
                    json!({"op": "shell_guard.restore_skip", "reason": "in_place_new_file", "path": path, "role": role.id(), "layer": layer}),
                );
                kept.push(path);
            } else {
                rest.push(path);
            }
        }
        Ok((rest, s))
    });
    let outcome = split.and_then(|(keep, _)| {
        head.and_then(|()| git::restore(root, pre, &keep))
            .and_then(|()| git::presence_mismatch(root, pre, &keep))
    });
    let (restored, quarantined) = match outcome {
        Ok(left) if left.is_empty() => {
            log(
                Level::Info,
                "policy: restored",
                json!({"op": tool, "role": role.id(), "layer": layer, "paths": paths}),
            );
            (true, false)
        }
        other => {
            let (left, error) = match other {
                Ok(left) => (
                    left,
                    "presence on disk differs from the pre-call state after the restore".to_owned(),
                ),
                Err(error) => (paths.clone(), error),
            };
            if background {
                log(
                    Level::Warn,
                    "policy: restore left paths",
                    json!({"op": tool, "role": role.id(), "layer": layer, "paths": left, "error": error, "next": "not restored; the turn-end check restores them without a new strike"}),
                );
            } else {
                log(
                    Level::Error,
                    "policy: restore failed",
                    json!({"op": tool, "role": role.id(), "layer": layer, "paths": left, "error": error, "next": "quarantine"}),
                );
            }
            (false, !background)
        }
    };
    let mut ids: Vec<&str> = classes.iter().map(|c| c.id()).collect();
    ids.dedup();
    let by = if layer == 5 { "commit" } else { "command" };
    // A scope deny keeps its own reason (the class alone is one the role may write).
    let mut reason = match reason.filter(|r| r.contains("write scope")) {
        Some(r) => format!("{r}, and the {by} changed it"),
        None => format!(
            "the {} role may not write {} files, and the {by} changed them",
            role.id(),
            ids.join(", ")
        ),
    };
    for path in &kept {
        reason = format!("{reason}; kept: {path} (new file in a shared tree; not deleted)");
    }
    if !skipped.is_empty() {
        reason = format!(
            "{reason}; {CHANGED_SINCE}: {}",
            common::text::cap_list(&skipped)
        );
    }
    Refusal {
        role,
        tool: tool.to_owned(),
        reason,
        kind: None,
        paths,
        classes,
        layer,
        restored,
        quarantined,
    }
}

/// Denied paths a child's merge/rebase/reset brought in unchanged from its target ref (design
/// child-git-own-branch D2). Empty = none, or a probe failed (ERROR logged: judge as before).
/// `pre` = the pre-call snapshot with the targets recorded alongside it.
fn brought_in_paths(
    role: Role,
    root: &Path,
    (pre, pre_targets): (&git::Snap, &[String]),
    post: &git::Snap,
    command: &str,
    paths: &[String],
    tips: &[String],
) -> Vec<String> {
    let fail = |error: String| {
        log(
            Level::Error,
            "policy: brought-in probe failed",
            json!({"op": TERMINAL, "role": role.id(), "command": command, "error": error, "next": "judge as before"}),
        );
        Vec::new()
    };
    let targets = match git::targets(root, command, pre.head != post.head) {
        Ok(mut t) => {
            t.extend(pre_targets.iter().cloned());
            t.sort();
            t.dedup();
            t
        }
        Err(e) => return fail(e),
    };
    if targets.is_empty() {
        return Vec::new();
    }
    // A target the child minted this turn (commit-tree, a new ref) is not reviewed content.
    let (targets, untrusted): (Vec<String>, Vec<String>) = targets
        .into_iter()
        .partition(|t| git::is_trusted(root, t, tips));
    if !untrusted.is_empty() {
        log(
            Level::Info,
            "policy: brought-in target untrusted",
            json!({"op": TERMINAL, "role": role.id(), "target": untrusted}),
        );
    }
    if targets.is_empty() {
        return Vec::new();
    }
    let mut excused = Vec::new();
    for p in paths {
        match git::brought_in(root, post, &targets, p) {
            Ok(true) => excused.push(p.clone()),
            Ok(false) => {}
            Err(e) => return fail(e),
        }
    }
    if !excused.is_empty() {
        log(
            Level::Info,
            "policy: brought-in paths excused",
            json!({"op": TERMINAL, "role": role.id(), "target": targets, "paths": excused}),
        );
    }
    excused
}

/// Why a ref moved during a child call is another process's, not the child's (CG.5 follow-up):
/// `other_worktree` = a branch checked out in another worktree of the repo (a sibling's commit);
/// `remote_not_fetched` = `refs/remotes/*` and the command cannot fetch; `deleted_merged` = the
/// ref was deleted and `deleted_reachable` says its old tip is an ancestor of a ref still present
/// (another process's cleanup of merged work: nothing lost). `None` = judged: the command names
/// the ref (full or short name), it is `main`/`master` (`main_pushed` is judged by
/// [`ref_violation`] first), or no rule holds.
fn outside_reason(
    root: &Path,
    name: &str,
    command: &str,
    others: &BTreeSet<String>,
    deleted_reachable: impl FnOnce() -> bool,
) -> Option<&'static str> {
    let short = name
        .strip_prefix("refs/heads/")
        .or_else(|| name.strip_prefix("refs/remotes/"))
        .unwrap_or(name);
    if command.contains(name) || command.contains(short) {
        return None;
    }
    // D1: `main`/`master` and the main worktree's branch (absent from `others`) are never
    // excused: a child's script or variable route moves a ref without naming it.
    if git::is_main(name) {
        return None;
    }
    if others.contains(name) {
        return Some("other_worktree");
    }
    if deleted_reachable() {
        return Some("deleted_merged");
    }
    let fetches = ["fetch", "pull", "remote update"]
        .iter()
        .any(|w| command.contains(w));
    if !name.starts_with("refs/remotes/") {
        return None;
    }
    if !fetches {
        return Some("remote_not_fetched");
    }
    // A commit or push runs hooks (`pre-commit` runs `git fetch`): a remote ref a fetch moved is
    // the hook's, not the child's.
    // `update-ref -m` / `git reflog` can forge the subject: never excuse those commands.
    let forges = command.contains("update-ref") || command.contains("git reflog");
    let hooked = !forges && (command.contains("git commit") || command.contains("git push"));
    (hooked
        && git::reflog_subject(root, name)
            .is_some_and(|s| s.starts_with("fetch") || s.starts_with("pull")))
    .then_some("remote_fetched_by_hook")
}

/// CG.3: true only for one segment `git fetch [-q|-v|-p|--prune|--no-tags|--progress] [origin]`:
/// git's configured refspec of `origin`, no source, no refspec. Fail closed: a compound command,
/// a quote/`$`/backtick/`&`/`>`/`(`, a global option, any other flag or positional = false.
// ponytail: whitespace tokens, not a shell parser; widen the flag list when a real call needs it.
fn plain_origin_fetch(command: &str) -> bool {
    let segs = common::rule_hook::segments(command);
    let [seg] = segs.as_slice() else {
        return false;
    };
    if seg.contains([
        '\'', '"', '`', '$', '&', '>', '<', '(', ')', '\\', '{', '*', '~',
    ]) {
        return false;
    }
    let mut words = seg.split_whitespace();
    if words.next() != Some("git") || words.next() != Some("fetch") {
        return false;
    }
    let mut remotes = 0;
    for w in words {
        match w {
            "-q" | "--quiet" | "-v" | "--verbose" | "-p" | "--prune" | "--no-tags"
            | "--progress" => {}
            "origin" => remotes += 1,
            _ => return false,
        }
    }
    remotes <= 1
}

/// Refs a child moved, whether they were put back, and each ref's [`ref_origin`] (read before
/// the restore rewrites the reflog).
type RefViolation = (Vec<String>, bool, Vec<String>);

/// A child moved refs it may not: they are put back. `Some((names, restored))`; `None` = none
/// changed or the probe failed (ERROR logged). `command` = the foreground call's command text:
/// refs [`outside_reason`] excuses are kept (WARN) and adopted into `baseline`; `None` (turn end,
/// no command known) excuses only `other_worktree` (CG.6: another session's new worktree branch)
/// and the `main_pushed` pair (MM.7), and judges every other ref.
fn ref_violation(
    role: Role,
    root: &Path,
    pre: &git::Refs,
    own: &str,
    at: &str,
    command: Option<&str>,
    mut baseline: Option<&mut git::Refs>,
) -> Option<RefViolation> {
    let post = logged(git::refs(root), at, "refs not compared")?;
    let mut names = git::ref_changes(pre, &post, own);
    if !names.is_empty() {
        let others = logged(
            git::other_worktree_branches(root),
            at,
            "no ref counts as another worktree's",
        )
        .unwrap_or_default(); // silent-ok: logged above; judged as the child's
        let mut kept = Vec::new();
        let tips = git::trusted_tips(&post, "");
        let deleted_reachable = |n: &str| {
            pre.get(n)
                .filter(|_| !post.contains_key(n))
                .is_some_and(|sha| git::is_trusted(root, sha, &tips))
        };
        // MM.7: a `main`/`master` fast-forward to a pushed tip (and the remote ref it equals) is
        // another process's merge; per call the remote ref must be unmoved or itself excused,
        // at a judge-all turn end it must have moved to the same tip.
        let pushed: BTreeMap<String, String> = names
            .iter()
            .filter(|n| git::is_main(n))
            .filter_map(|n| {
                let remote_ok = |r: &str| match command {
                    Some(c) => {
                        pre.get(r) == post.get(r)
                            || outside_reason(root, r, c, &others, || deleted_reachable(r))
                                .is_some()
                    }
                    None => pre.get(r) != post.get(r),
                };
                Some((n.clone(), git::main_pushed(root, n, pre, &post, remote_ok)?))
            })
            .collect();
        // CG.3: a `git fetch` fast-forwards (or creates) `refs/remotes/origin/*`; a non-ff move
        // or a delete stays judged. `update-ref`/`reflog` in the same command can forge it.
        let fetch_cmd = command.is_some_and(plain_origin_fetch);
        // a local main/master moved in the same call keeps the remote ref judged (MM.7 pair)
        let main_moved = names.iter().any(|n| git::is_main(n));
        let fetch_ff = |n: &str| {
            fetch_cmd
                && !main_moved
                && n.starts_with("refs/remotes/origin/")
                && post.get(n).is_some_and(|new| {
                    pre.get(n)
                        .is_none_or(|old| git::is_trusted(root, old, std::slice::from_ref(new)))
                })
        };
        names.retain(|n| {
            if fetch_ff(n) {
                log(
                    Level::Info,
                    "policy: ref exempt",
                    json!({"op": "shell_guard.ref_exempt", "ref": n, "old": pre.get(n), "new": post.get(n), "reason": "fetch_ff"}),
                );
                if let Some(base) = baseline.as_deref_mut() {
                    base.insert(n.clone(), post[n].clone());
                }
                return false;
            }
            let reason = if pushed.contains_key(n) || pushed.values().any(|r| r == n) {
                Some("main_pushed")
            } else {
                match command {
                    Some(command) => {
                        outside_reason(root, n, command, &others, || deleted_reachable(n))
                    }
                    None => (!git::is_main(n) && others.contains(n)).then_some("other_worktree"),
                }
            };
            match reason {
                Some(reason) => {
                    kept.push((n.clone(), reason));
                    false
                }
                None => true,
            }
        });
        if !kept.is_empty() {
            log(
                Level::Warn,
                "policy: ref moved outside child calls",
                json!({"op": at, "at": at, "role": role.id(), "refs": kept.iter().map(|k| &k.0).collect::<Vec<_>>(), "reason": kept.iter().map(|k| k.1).collect::<Vec<_>>(), "evidence": pushed, "next": "kept, not judged"}),
            );
        }
        if let Some(base) = baseline {
            for (name, _) in &kept {
                match post.get(name) {
                    Some(sha) => base.insert(name.clone(), sha.clone()),
                    None => base.remove(name),
                };
            }
        }
    }
    if names.is_empty() {
        return None;
    }
    let origins = names.iter().map(|n| ref_origin(root, &post, n)).collect();
    let result = git::restore_refs(root, pre, &names);
    match &result {
        Ok(()) => log(
            Level::Info,
            "policy: refs restored",
            json!({"op": at, "role": role.id(), "refs": names}),
        ),
        Err(error) => log(
            Level::Error,
            "policy: refs restore failed",
            json!({"op": at, "role": role.id(), "refs": names, "error": error, "next": "quarantine"}),
        ),
    }
    Some((names, result.is_ok(), origins))
}

/// What moved `name` (post-call refs `post`): `reflog: <subject>`, `deleted` for a ref no longer
/// there, `no reflog` when it has none.
fn ref_origin(root: &Path, post: &git::Refs, name: &str) -> String {
    if !post.contains_key(name) {
        return "deleted".to_owned();
    }
    git::reflog_subject(root, name)
        .map_or_else(|| "no reflog".to_owned(), |s| format!("reflog: {s}"))
}

/// Folds a ref violation into the tree refusal (or makes it the refusal).
fn with_refs(
    base: Option<Refusal>,
    role: Role,
    tool: &str,
    violation: Option<RefViolation>,
) -> Option<Refusal> {
    let Some((names, restored, origins)) = violation else {
        return base;
    };
    let mut r = base.unwrap_or_else(|| Refusal {
        role,
        tool: tool.to_owned(),
        reason: String::new(),
        kind: None,
        paths: Vec::new(),
        classes: Vec::new(),
        layer: 5,
        restored: true,
        quarantined: false,
    });
    r.reason = format!(
        "the {} role may not create or move refs: {}",
        role.id(),
        names
            .iter()
            .zip(&origins)
            .map(|(n, o)| format!("{n} ({o})"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    r.classes.extend(names.iter().map(|_| Class::Vcs));
    r.paths.extend(names);
    r.layer = 5;
    // A "not restored" base (restored false, quarantined false) stays so when the refs were put
    // back; only a failed ref restore quarantines.
    r.restored &= restored;
    r.quarantined |= !restored;
    Some(r)
}

/// After that call ran: `Some` = a denied change it made (layers 4-5), the call's result is
/// replaced by the refusal.
/// ponytail: when only some denied paths of a layer-5 commit are brought in, the commit is still
/// moved back and only the authored paths restored; upgrade = rewrite the commit without them.
pub fn after_call(
    turn: &mut TurnGuard,
    call: CallGuard,
    tool: &str,
    input: &Value,
    ctx: &ToolCtx,
) -> Option<Refusal> {
    let CallGuard {
        role,
        root,
        pre,
        refs,
        targets,
        stamp,
    } = call;
    // The call removed its own repo/worktree (e.g. `cargo xtask merge`): harmless, WARN not ERROR.
    if !root.is_dir() {
        log(
            Level::Warn,
            "policy: after-call root gone",
            json!({"at": "after_call", "root": root.display().to_string(), "reason": "repo removed by the call", "next": "this check skipped; the turn-end check still runs"}),
        );
        return None;
    }
    // Design orchestrator-git-open D1: no restore, no strike, no remote-main check.
    if full_shell(role) {
        log_shell_write(&root, &pre);
        return None;
    }
    let command = input
        .get("command")
        .or_else(|| input.get("cmd"))
        .and_then(Value::as_str)
        .unwrap_or_default(); // silent-ok: no command = names no ref
    let baseline = turn
        .start
        .as_mut()
        .filter(|s| s.root == root)
        .map(|s| &mut s.refs);
    let violation = refs.as_ref().filter(|_| !role.top_level()).and_then(|r| {
        ref_violation(
            role,
            &root,
            r,
            &pre.own_ref,
            "after_call",
            Some(command),
            baseline,
        )
    });
    let excusable = violation.is_none();
    if violation.as_ref().is_some_and(|(_, restored, _)| !restored) {
        turn.judge_everything(); // a ref left moved is the child's: never adopted as outside
    }
    let base = judge_call(
        turn, role, &root, &pre, &targets, tool, input, ctx, excusable, stamp,
    );
    if let Some(r) = base.as_ref().filter(|r| !r.quarantined) {
        turn.counted.extend(r.paths.iter().cloned()); // the turn-end check will not strike these again
    }
    with_refs(base, role, tool, violation)
}

/// Layers 4-5 for one call; `excusable` = the ref set is unchanged (brought-in excusal allowed).
#[allow(clippy::too_many_arguments)]
fn judge_call(
    turn: &TurnGuard,
    role: Role,
    root: &Path,
    pre: &git::Snap,
    pre_targets: &[String],
    tool: &str,
    input: &Value,
    ctx: &ToolCtx,
    excusable: bool,
    stamp: u64,
) -> Option<Refusal> {
    let root = root.to_path_buf();
    let post = snapshot(&root, "after_call")?;
    let mut changed = logged(
        git::changed(&root, pre, &post),
        "after_call",
        "the turn-end check still runs",
    )?;
    ledger_excuse(ctx, &root, stamp, &mut changed);
    let mut denied = denied_paths(role, ctx, &root, turn.scope.as_ref(), &changed, false);
    if denied.paths.is_empty() {
        return None;
    }
    let command = input
        .get("command")
        .or_else(|| input.get("cmd"))
        .and_then(Value::as_str)
        .unwrap_or_default(); // silent-ok: no command = no named ref; state targets still count
    let tips = turn.start.as_ref().map_or(&[][..], |s| &s.tips[..]);
    // Feedback #22: the orchestrator's own-branch rebase onto a trusted ref is excused like a child's.
    let own_rebase =
        role == Role::Orchestrator && excusable && git::own_rebase_trusted(&root, command, tips);
    if (!role.top_level() && excusable) || own_rebase {
        let excused = brought_in_paths(
            role,
            &root,
            (pre, pre_targets),
            &post,
            command,
            &denied.paths,
            tips,
        );
        if !excused.is_empty() {
            changed.retain(|p| !excused.contains(p));
            excuse(&root, &excused);
            denied = denied_paths(role, ctx, &root, turn.scope.as_ref(), &changed, false);
            if denied.paths.is_empty() {
                return None;
            }
        }
    }
    let committed = git::tree_diff(&root, &pre.head, &post.head).unwrap_or_default(); // silent-ok: unknown = treat as a tree change (layer 4)
    let layer = if denied.paths.iter().any(|p| committed.contains(p)) {
        5
    } else {
        4
    };
    let background = input.get("process_type").and_then(Value::as_str) == Some("BACKGROUND");
    Some(undo(
        role,
        tool,
        &root,
        pre,
        git::Judged::Call(&post),
        denied,
        layer,
        background,
    ))
}

/// Paths a system action (`merge_branch`, O.M7d) brought into a repo this turn, keyed by the
/// repo's top level as git prints it: the turn-end cross-check does not judge them.
static EXCUSED: std::sync::Mutex<ExcusedMap> = std::sync::Mutex::new(None);

/// `merge_branch` merged `paths` into the repo at `dir`: the turn-end diff excuses them.
/// ponytail: a later shell edit to one of those paths in the same turn is excused too (the merge
/// commit holds the reviewed content; layer 4 per command still judges that edit).
pub fn excuse(dir: &Path, paths: &[String]) {
    let Some(root) = git::toplevel(dir) else {
        return;
    };
    let mut map = excused_map();
    map.get_or_insert_with(Default::default)
        .entry(root)
        .or_default()
        .extend(paths.iter().cloned());
    log(
        Level::Info,
        "policy: merged paths excused",
        json!({"dir": dir.display().to_string(), "paths": paths.len()}),
    );
}

type ExcusedMap = Option<std::collections::HashMap<PathBuf, BTreeSet<String>>>;

/// The excused paths; a poisoned lock (a panic mid-update) still holds a usable map.
fn excused_map() -> std::sync::MutexGuard<'static, ExcusedMap> {
    EXCUSED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn take_excused(root: &Path) -> BTreeSet<String> {
    excused_map()
        .as_mut()
        .and_then(|m| m.remove(root))
        .unwrap_or_default() // silent-ok: nothing merged this turn = nothing excused
}

/// At the turn's end, before `finish`: `Some` = a denied change the per-call checks missed.
pub fn turn_end(turn: TurnGuard, role: Option<Role>, ctx: &ToolCtx) -> Option<Refusal> {
    let command = turn.turn_end_command();
    let (role, start) = (role?, turn.start?);
    // A merge/cleanup removed the turn's worktree: nothing left that could hold a violation.
    if !start.root.is_dir() {
        log(
            Level::Warn,
            "policy: turn-end root gone",
            json!({"op": "turn_end", "root": start.root, "next": "turn-end check skipped"}),
        );
        return None;
    }
    // Refs moved since the last checked call: a background command of this child (judged), or
    // with none another process (CG.5: WARN, kept). The per-call check restored any other.
    if !turn.judge_all && !role.top_level() {
        if let Some(now) = logged(git::refs(&start.root), "turn_end", "refs not compared") {
            let names = git::ref_changes(&start.refs, &now, &start.snap.own_ref);
            if !names.is_empty() {
                log(
                    Level::Warn,
                    "policy: ref moved outside child calls",
                    json!({"op": "turn_end", "role": role.id(), "refs": names, "next": "kept, not judged"}),
                );
            }
        }
        return turn_end_tree(role, &start, turn.scope.as_ref(), &turn.counted, ctx, true);
    }
    turn_end_all(
        role,
        &start,
        command.as_deref(),
        turn.scope.as_ref(),
        &turn.counted,
        ctx,
        true,
    )
}

/// The same check when the model's answer would end the turn (P1): a soft catch gets one more
/// LLM step, so the guard keeps its start state and the merged-path excusals for [`turn_end`].
pub fn turn_end_check(turn: &TurnGuard, role: Option<Role>, ctx: &ToolCtx) -> Option<Refusal> {
    let (role, start) = (role?, turn.start.as_ref()?);
    if !turn.judge_all && !role.top_level() {
        return turn_end_tree(role, start, turn.scope.as_ref(), &turn.counted, ctx, false);
    }
    let command = turn.turn_end_command();
    turn_end_all(
        role,
        start,
        command.as_deref(),
        turn.scope.as_ref(),
        &turn.counted,
        ctx,
        false,
    )
}

fn turn_end_all(
    role: Role,
    start: &TurnStart,
    command: Option<&str>,
    scope: Option<&policy::Scope>,
    counted: &BTreeSet<String>,
    ctx: &ToolCtx,
    spend: bool,
) -> Option<Refusal> {
    let violation = (!role.top_level())
        .then(|| {
            ref_violation(
                role,
                &start.root,
                &start.refs,
                &start.snap.own_ref,
                "turn_end",
                command,
                None,
            )
        })
        .flatten();
    let base = turn_end_tree(role, start, scope, counted, ctx, spend);
    with_refs(base, role, TURN_END, violation)
}

/// Puts back a denied path a per-call refusal already counted this turn: no refusal, no strike.
fn restore_counted(role: Role, start: &TurnStart, paths: &[String], tree: &str) {
    let judged = git::Judged::Tree(tree);
    match split_changed_since(role, &start.root, &judged, paths, 4).and_then(|(keep, _)| {
        // In place a counted new file stays on disk, as in `undo`.
        let mut rest = Vec::new();
        for p in keep {
                if in_place() && git::new_untracked(&start.root, &start.snap, &p)? {
                    log(
                        Level::Warn,
                        "policy: restore skipped",
                        json!({"op": "shell_guard.restore_skip", "reason": "in_place_new_file", "path": p, "role": role.id(), "where": "turn_end"}),
                    );
                } else {
                    rest.push(p);
                }
        }
        git::restore(&start.root, &start.snap, &rest).map(|()| rest)
    }) {
        Ok(keep) => log(
            Level::Info,
            "policy: turn-end restore without strike",
            json!({"role": role.id(), "paths": keep, "reason": "counted this turn"}),
        ),
        Err(error) => log(
            Level::Error,
            "policy: turn-end restore without strike",
            json!({"role": role.id(), "paths": paths, "reason": "counted this turn", "error": error, "next": "kept, no strike"}),
        ),
    }
}

fn turn_end_tree(
    role: Role,
    start: &TurnStart,
    scope: Option<&policy::Scope>,
    counted: &BTreeSet<String>,
    ctx: &ToolCtx,
    spend: bool,
) -> Option<Refusal> {
    let skipped = "turn-end check skipped";
    // Design orchestrator-git-open D1: the full_shell orchestrator's shell changes are no
    // violation; its file tools never wrote a denied path (layer 2 refuses before they run).
    if full_shell(role) {
        if spend {
            take_excused(&start.root);
        }
        return None;
    }
    let excused = if spend {
        take_excused(&start.root)
    } else {
        excused_map()
            .as_ref()
            .and_then(|m| m.get(&start.root).cloned())
            .unwrap_or_default() // silent-ok: nothing merged this turn = nothing excused
    };
    let tree = logged(git::worktree_tree(&start.root), "turn_end", skipped)?;
    let mut changed = logged(
        git::tree_changes(&start.root, &start.tree, &tree),
        "turn_end",
        skipped,
    )?;
    changed.retain(|p| !excused.contains(p));
    ledger_excuse(ctx, &start.root, start.stamp, &mut changed);
    let mut denied = denied_paths(role, ctx, &start.root, scope, &changed, true);
    let again: Vec<String> = denied
        .paths
        .iter()
        .filter(|p| counted.contains(*p))
        .cloned()
        .collect();
    if !again.is_empty() {
        restore_counted(role, start, &again, &tree);
        changed.retain(|p| !again.contains(p));
        denied = denied_paths(role, ctx, &start.root, scope, &changed, true);
    }
    if denied.paths.is_empty() {
        return None;
    }
    log(
        Level::Warn,
        "policy: turn-end tree diff found a denied change",
        json!({"role": role.id(), "paths": denied.paths, "next": "restore"}),
    );
    Some(undo(
        role,
        TURN_END,
        &start.root,
        &start.snap,
        git::Judged::Tree(&tree),
        denied,
        4,
        false,
    ))
}

/// The warning payload's `Detected by:` for a refusal's layer (layer 2 = the pre-call file guard).
pub fn detected_by(layer: u8) -> &'static str {
    match layer {
        3 => "shell command guard",
        4 => "post-command tree diff",
        5 => "HEAD guard",
        _ => "pre-call file guard",
    }
}

/// The refusal's outcome, lower-case first word (`nothing was written`, ...): the warning's
/// `State:` and, capitalized, the tool result's sentence.
pub fn state_line(refusal: &Refusal) -> String {
    match refusal.layer {
        ..=2 => "nothing was written".into(),
        3 => "nothing was run".into(),
        _ if refusal.quarantined => "restore failed, the thread is quarantined".into(),
        _ if !refusal.restored => format!(
            "not restored: {} still changed, held by the background command this call started; the turn-end check restores them without a new strike",
            common::text::cap_list(&refusal.paths)
        ),
        _ => format!(
            "{} changed files were restored to pre-call content: {}{}",
            refusal.paths.len(),
            common::text::cap_list(&refusal.paths),
            if refusal.reason.contains(CHANGED_SINCE) {
                ", except the paths changed after the check (named in the reason, kept as is)"
            } else {
                ""
            }
        ),
    }
}

/// Test seam: every restore write on this thread fails as a locked file would (quarantine).
pub fn fail_writes_for_test(on: bool) {
    git::FAIL_WRITES.set(on);
}

/// `git <args>` in `dir`, stdout trimmed (`brief::diff_facts` reads the child's tree with it).
pub(crate) fn git_out(dir: &Path, args: &[&str]) -> Result<String, String> {
    git::git(dir, args)
}

/// The guard id a refusal carries (`[guard: <id>]`): layer 2 = `file_write`, 3-5 = `shell`.
pub fn guard_id(refusal: &Refusal) -> &'static str {
    if refusal.layer >= 3 {
        policy::GUARD_SHELL
    } else {
        policy::GUARD_FILE_WRITE
    }
}
