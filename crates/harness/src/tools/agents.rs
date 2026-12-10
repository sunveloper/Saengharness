//! Sub-agents: `agent` starts a child `saengharness harness run` with its own session under
//! `<session dir>/agents/<name>/`, `send_message` resumes that session with a new prompt (no
//! `to`/`message`: lists them). A child runs in the foreground (the call returns its answer) or in
//! the background (a `task_output` task of [`super::background`]); either way it
//! dies with the turn. A child of a repo turn works in its own worktree (`cwd`) or read-only
//! ([`super::worktree`], owner 2026-11-16). Rules: docs/harness.md#sub-agents.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use common::llm::ToolDef;
use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, tokio_command};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use super::background::{AgentTask, global};
use super::terminal::{error_message, obj};
use super::worktree::{self, Verdict};
use super::{Tool, ToolCtx, ToolError, expected, invalid, log};
use crate::agent::AgentDef;
use crate::log::Level;

/// Env: JSON `{"<profile>": {"model", "env": {"NAME": "value"}, "provider", "display", "tier",
/// "efforts"}}` the bot builds from `config.toml`; the child gets that profile's env over the
/// parent's. Unset = no `profile`.
pub const PROFILES_ENV: &str = "SAENGHARNESS_AGENT_PROFILES";
/// Env: the profile key this thread runs (the ceiling's parent,
/// [`super::sub_agent_models::options`]). Unset = no ceiling = bypass.
pub const PARENT_PROFILE_ENV: &str = "SAENGHARNESS_AGENT_PARENT_PROFILE";
/// Env set on every child: a child gets no agent tools (no nesting).
pub const DEPTH_ENV: &str = "SAENGHARNESS_AGENT_DEPTH";
/// Env set on every child: the child's own agent name (used by local bot proxies such as
/// `chatgpt_api` to isolate prompt-cache keys between the parent and sub-agents).
pub const NAME_ENV: &str = "SAENGHARNESS_AGENT_NAME";
/// Sub-folder of the session dir holding one folder per agent.
pub const AGENTS_DIR: &str = "agents";
/// Session id of an agent inside its folder.
const SESSION_ID: &str = "main";
/// Per-agent metadata next to the session.
const META_FILE: &str = "agent.json";
/// The child's `--events-file`, closed by the parent's `agent_exit` line; the bot tails it for
/// the sub-agent's own card.
pub const EVENTS_FILE: &str = "events.jsonl";
/// The parent's profile env a child on another profile must not inherit (its key would go to
/// the other provider).
pub const PROFILE_ENV_NAMES: &[&str] = &[
    crate::run::BASE_URL_ENV,
    crate::run::API_KEY_ENV,
    crate::run::EFFORT_ENV,
    crate::run::PROVIDER_ENV,
    crate::run::MAX_OUTPUT_TOKENS_ENV,
    crate::compact::CONTEXT_TOKENS_ENV,
];

/// One `[profile_*]` the bot offered. The fields after `env` came with sub-agent model
/// selection; an older bot's JSON without them still parses.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Profile {
    pub model: String,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// `[provider_*]` id (`cc`, `deepseek`); tiers compare only inside one provider.
    #[serde(default)]
    pub provider: String,
    /// The model's display name.
    #[serde(default)]
    pub display: String,
    /// `[profile_*] tier`; `None` = untiered.
    #[serde(default)]
    pub tier: Option<u32>,
    /// The efforts this profile offers, ladder order; empty = no effort dimension.
    #[serde(default)]
    pub efforts: Vec<String>,
}

/// Parse [`PROFILES_ENV`]; blank = none, bad JSON = none plus a warning.
pub fn parse_profiles(raw: Option<&str>) -> BTreeMap<String, Profile> {
    let Some(raw) = raw.map(str::trim).filter(|r| !r.is_empty()) else {
        return BTreeMap::new();
    };
    serde_json::from_str(raw).unwrap_or_else(|e| {
        log(
            Level::Warn,
            "agent: bad profile env, profiles off",
            json!({"env": PROFILES_ENV, "error": e.to_string()}),
        );
        BTreeMap::new()
    })
}

fn profiles() -> BTreeMap<String, Profile> {
    parse_profiles(std::env::var(PROFILES_ENV).ok().as_deref())
}

/// The `Meta` a call builds, plus a note for the `agent` result (a mapped profile that is gone).
/// Orchestrator parent: bypass = baseline; else the `sub_agents.json` entry of the child's role
/// (profile + effort) when its profile is still offered; else baseline. Any other parent: the
/// `profile` arg (effort = that profile env's `SAENGHARNESS_LLM_EFFORT`), else baseline. Baseline =
/// the parent's agent model and env (blank `profile`). An unknown `profile` arg is the error.
pub fn resolve_meta(
    args: &AgentArgs,
    parent: &AgentDef,
    ceiling: &super::sub_agent_models::Ceiling,
    mapping: &super::sub_agent_models::Store,
) -> Result<(Meta, Option<String>), String> {
    // The child's agent: the call's pick, else the parent's (agent `browser` is how the main
    // agent reaches the `browser` tool).
    let agent = args.agent.clone().unwrap_or_else(|| parent.id.clone());
    let offered = &ceiling.offered;
    let base = Meta {
        description: args.description.clone(),
        profile: String::new(),
        model: parent.model.clone(),
        agent: agent.clone(),
        cwd: None,
        read_only: args.read_only,
        parent_tree: None,
        effort: None,
        ordinal: None,
    };
    let resolved = |meta: Meta, source: &str, note: Option<String>| {
        log(
            Level::Info,
            "agent: resolved",
            json!({"op": "agent", "outcome": "resolved", "role": meta.agent, "profile": meta.profile,
                   "effort": meta.effort, "source": source}),
        );
        Ok((meta, note))
    };
    if crate::roles::Role::of(&parent.id) == Some(crate::roles::Role::Orchestrator) {
        // D8: an orchestrator's `profile` arg never decides; the mapping (or baseline) does.
        let ignored = args.profile.as_deref().map(|p| {
            log(
                Level::Warn,
                "agent: profile arg ignored for an orchestrator child",
                json!({"op": "agent", "outcome": "profile_arg_ignored", "profile": p, "role": agent, "next": "mapping"}),
            );
            format!(
                "Note: the `profile` argument (`{p}`) is ignored for your children: the sub-agent mapping (set_sub_agent_models) decides, else your own model."
            )
        });
        let with_ignored = |note: Option<String>| match (ignored.clone(), note) {
            (Some(a), Some(b)) => Some(format!("{a}\n{b}")),
            (a, b) => a.or(b),
        };
        if ceiling.bypass() {
            return resolved(base, "bypass", with_ignored(None));
        }
        let Some(entry) = mapping.roles.get(&agent) else {
            return resolved(base, "baseline", with_ignored(None));
        };
        let Some(profile) = offered.get(&entry.profile) else {
            log(
                Level::Warn,
                "agent: mapped profile no longer offered",
                json!({"op": "agent", "outcome": "mapping_profile_gone", "role": agent, "profile": entry.profile, "next": "baseline"}),
            );
            let note = format!(
                "Note: the mapped profile `{}` for role {agent} is no longer offered; this child runs the baseline (your own model).",
                entry.profile
            );
            return resolved(base, "baseline", with_ignored(Some(note)));
        };
        let meta = Meta {
            profile: entry.profile.clone(),
            model: profile.model.clone(),
            effort: entry.effort.clone(),
            ..base
        };
        return resolved(meta, "mapping", with_ignored(None));
    }
    let Some(name) = args.profile.as_deref() else {
        return resolved(base, "baseline", None);
    };
    let profile = offered.get(name).ok_or_else(|| {
        let known: Vec<String> = offered.keys().cloned().collect();
        format!(
            "Unknown profile \"{name}\". Offered: {}.",
            if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            }
        )
    })?;
    let meta = Meta {
        profile: name.to_owned(),
        model: profile.model.clone(),
        effort: profile.env.get(crate::run::EFFORT_ENV).cloned(),
        ..base
    };
    resolved(meta, "arg", None)
}

/// `send_message` resume (owner 2026-11-29, gate A): an orchestrator parent re-resolves the
/// child's profile/model/effort by the rules `agent` uses ([`resolve_meta`]), so a mapping
/// approved after the spawn applies. Returns the meta to run (the rest of `stored` kept) and a
/// `Note:` line when (profile, model, effort) changed. Any other parent: `stored` as is.
pub fn remap_meta(
    name: &str,
    stored: &Meta,
    parent: &AgentDef,
    ceiling: &super::sub_agent_models::Ceiling,
    mapping: &super::sub_agent_models::Store,
) -> (Meta, Option<String>) {
    if crate::roles::Role::of(&parent.id) != Some(crate::roles::Role::Orchestrator) {
        return (stored.clone(), None);
    }
    let args = AgentArgs {
        description: stored.description.clone(),
        prompt: String::new(),
        brief: None,
        name: None,
        profile: None,
        agent: Some(stored.agent.clone()),
        background: false,
        cwd: None,
        read_only: stored.read_only,
    };
    // An orchestrator parent never errors in `resolve_meta` (only a `profile` arg does).
    let Ok((fresh, _)) = resolve_meta(&args, parent, ceiling, mapping) else {
        return (stored.clone(), None);
    };
    if (&fresh.profile, &fresh.model, &fresh.effort)
        == (&stored.profile, &stored.model, &stored.effort)
    {
        return (stored.clone(), None);
    }
    let show = |profile: &str, effort: &Option<String>| {
        format!(
            "{}/{}",
            if profile.is_empty() {
                "baseline"
            } else {
                profile
            },
            effort.as_deref().unwrap_or("none")
        )
    };
    let note = format!(
        "Note: {name} now runs {} (was {}) per the sub-agent mapping.",
        show(&fresh.profile, &fresh.effort),
        show(&stored.profile, &stored.effort)
    );
    log(
        Level::Info,
        "send_message: mapping applied",
        json!({"op": "send_message", "outcome": "mapping_applied", "name": name, "role": stored.agent,
               "old_profile": stored.profile, "old_model": stored.model, "old_effort": stored.effort,
               "new_profile": fresh.profile, "new_model": fresh.model, "new_effort": fresh.effort}),
    );
    let meta = Meta {
        profile: fresh.profile,
        model: fresh.model,
        effort: fresh.effort,
        ..stored.clone()
    };
    (meta, Some(note))
}

/// What `spawn` does with `SAENGHARNESS_LLM_EFFORT` after a named profile's env: `Some(Some(e))` =
/// set `e` (`Meta.effort`), `Some(None)` = remove (no effort, another profile than the parent),
/// `None` = leave it (baseline, or the parent's own profile with no effort).
pub fn effort_env(meta: &Meta, parent_profile: &str) -> Option<Option<String>> {
    match &meta.effort {
        _ if meta.profile.is_empty() => None,
        Some(e) => Some(Some(e.clone())),
        None if meta.profile != parent_profile => Some(None),
        None => None,
    }
}

/// This process is a sub-agent: [`super::all`] leaves the agent tools out.
pub fn nested() -> bool {
    std::env::var(DEPTH_ENV).is_ok_and(|v| !v.is_empty())
}

/// The turn's agent, and the session dir it was set for (`None` = every session).
static PARENT: Mutex<Option<(AgentDef, Option<PathBuf>)>> = Mutex::new(None);

/// The turn's agent and model: a child with no profile runs the same.
pub fn set_parent(agent: &AgentDef) {
    *PARENT.lock().unwrap_or_else(|p| p.into_inner()) = Some((agent.clone(), None));
}

/// [`set_parent`] for one session dir (`cli`, one per process): `agent`/`send_message` calls of
/// another session read the default agent. In-process tests run several sessions at once; an
/// orchestrator run's parent must not leak into another test's base3 calls (M7a refuses them).
pub fn set_parent_for(agent: &AgentDef, session_dir: &Path) {
    *PARENT.lock().unwrap_or_else(|p| p.into_inner()) =
        Some((agent.clone(), Some(session_dir.to_path_buf())));
}

fn default_parent() -> AgentDef {
    AgentDef {
        id: crate::agent::DEFAULT_AGENT.into(),
        model: String::new(),
    }
}

fn parent() -> AgentDef {
    PARENT
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .map_or_else(default_parent, |(agent, _)| agent)
}

/// The parent of a call in `session_dir`: [`parent`] when it was set for that dir or for all.
fn parent_in(session_dir: &Path) -> AgentDef {
    match PARENT.lock().unwrap_or_else(|p| p.into_inner()).clone() {
        Some((agent, None)) => agent,
        Some((agent, Some(dir))) if dir == session_dir => agent,
        _ => default_parent(),
    }
}

/// The id of this turn's agent ([`parent`]) — what [`super::all`] gates the `browser` tool on.
pub fn parent_id() -> String {
    parent().id
}

/// `agents/<name>/agent.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub description: String,
    /// Blank = the parent's model and env.
    #[serde(default)]
    pub profile: String,
    pub model: String,
    pub agent: String,
    /// The child's working dir (its own worktree); `None` = the parent's cwd. Kept so
    /// `send_message` resumes the child where it worked (owner 2026-11-16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The child gets no `write_file` / `str_replace` (`--read-only`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
    /// The parent's git toplevel: the child's env [`worktree::PARENT_TREE_ENV`], its edit tools
    /// refuse that tree. `None` when the parent runs outside a git work tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_tree: Option<String>,
    /// The child's `SAENGHARNESS_LLM_EFFORT` when it runs a named profile at a level; `None` = no
    /// effort or baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Role agents only: this child is the Nth of its role in the session (`Coder-2`), counted
    /// at spawn; the progress card label reads it. Kept on resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordinal: Option<u32>,
}

/// 1 + the agent folders of `session_dir` already running `role`; `None` for a non-role agent.
pub fn next_ordinal(session_dir: &Path, role: &str) -> Option<u32> {
    if !matches!(role, "scout" | "coder" | "reviewer" | "writer") {
        return None;
    }
    let entries = match std::fs::read_dir(agents_dir(session_dir)) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(1),
        Err(e) => {
            log(
                Level::Error,
                "agent: cannot list agents dir for ordinal",
                json!({"op": "agent.spawn", "role": role, "dir": agents_dir(session_dir).display().to_string(), "error": e.to_string(), "next": "no ordinal"}),
            );
            return None;
        }
    };
    let count = entries
        .flatten()
        .filter_map(|e| read_meta(&e.path()))
        .filter(|m| m.agent == role)
        .count();
    Some(count as u32 + 1)
}

// Serializes ordinal count + agent.json write so concurrent spawns of one role get distinct numbers.
// ponytail: process-local; only one harness process owns a session's agents dir. Cross-process
// spawns would need a file lock.
static ORDINAL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Assigns `meta.ordinal` (role agents) and writes `agent_dir(session_dir, name)/agent.json`
/// under [`ORDINAL_LOCK`]. A refused spawn never gets here, so it takes no number.
pub fn reserve_and_write_meta(
    session_dir: &Path,
    name: &str,
    meta: &mut Meta,
) -> std::io::Result<()> {
    let _guard = ORDINAL_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    meta.ordinal = next_ordinal(session_dir, &meta.agent);
    let dir = agent_dir(session_dir, name);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join(META_FILE),
        serde_json::to_vec_pretty(&*meta).map_err(std::io::Error::other)?,
    )?;
    if let Some(n) = meta.ordinal {
        log(
            Level::Info,
            "agent: ordinal assigned",
            json!({"op": "agent.spawn", "name": name, "role": meta.agent, "ordinal": n}),
        );
    }
    Ok(())
}

pub fn agents_dir(session_dir: &Path) -> PathBuf {
    session_dir.join(AGENTS_DIR)
}

fn agent_dir(session_dir: &Path, name: &str) -> PathBuf {
    agents_dir(session_dir).join(name)
}

/// The cwd a read-only review brief of the orchestrator runs in: the owner coder's worktree
/// (context lines added to `brief`). `Err` = the caller named another cwd. `Ok(None)` = no change.
pub fn review_cwd(
    session_dir: &Path,
    parent_cwd: &Path,
    parent: &str,
    read_only: bool,
    cwd_arg: Option<&str>,
    brief: Option<&mut crate::brief::Brief>,
) -> Result<Option<String>, String> {
    let Some(brief) = brief else { return Ok(None) };
    if !read_only || crate::roles::Role::of(parent) != Some(crate::roles::Role::Orchestrator) {
        return Ok(None);
    }
    let Some(owner) = super::notebook::review_brief(session_dir, parent_cwd, brief) else {
        return Ok(None);
    };
    let owner_s = owner.to_string_lossy().into_owned();
    let Some(given) = cwd_arg else {
        return Ok(Some(owner_s));
    };
    let norm = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let given_full = super::paths::resolve(parent_cwd, given).full;
    if given != worktree::NEW_CWD && norm(&given_full) == norm(&owner) {
        return Ok(Some(owner_s));
    }
    log(
        Level::Warn,
        "agent: brief refused",
        json!({"op": "brief", "reason": "review_cwd_mismatch", "cwd": given, "owner_cwd": owner_s, "work_item": brief.work_item, "next": "not started"}),
    );
    Err(format!(
        "A {} brief for {} runs in the worktree of its coder: pass cwd = {owner_s} (or omit cwd), not `{given}`.",
        brief.kind, brief.work_item
    ))
}

pub(super) fn read_meta(dir: &Path) -> Option<Meta> {
    let text = std::fs::read_to_string(dir.join(META_FILE)).ok()?; // silent-ok: no meta = not an agent folder
    serde_json::from_str(&text).ok() // silent-ok: a hand-edited meta is skipped, the session stays
}

/// `agent-<n>` with the lowest free `n` from 1.
pub fn free_name(session_dir: &Path) -> String {
    (1..)
        .map(|n| format!("agent-{n}"))
        .find(|name| !agent_dir(session_dir, name).exists())
        .unwrap_or_default() // silent-ok: an unbounded range always yields
}

/// The dir a child of `ctx` runs in: its `Meta.cwd`, else the parent's.
pub fn child_cwd(ctx: &ToolCtx, meta: &Meta) -> PathBuf {
    meta.cwd
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| ctx.cwd.clone())
}

/// Child argv after the exe.
pub fn child_args(ctx: &ToolCtx, name: &str, meta: &Meta) -> Vec<String> {
    let mut args: Vec<String> = ["harness", "run", "--headless", "--session-id", SESSION_ID]
        .map(String::from)
        .into();
    args.extend([
        "--session-dir".into(),
        agent_dir(&ctx.session_dir, name)
            .to_string_lossy()
            .into_owned(),
        "--cwd".into(),
        child_cwd(ctx, meta).to_string_lossy().into_owned(),
        "--agent".into(),
        meta.agent.clone(),
        "--events-file".into(),
        agent_dir(&ctx.session_dir, name)
            .join(EVENTS_FILE)
            .to_string_lossy()
            .into_owned(),
    ]);
    if !meta.model.is_empty() {
        args.extend(["--model".into(), meta.model.clone()]);
    }
    for dir in &ctx.read_allow {
        args.extend(["--read-allow".into(), dir.to_string_lossy().into_owned()]);
    }
    if ctx.read_allow_all {
        args.push("--read-allow-all".into());
    }
    if meta.read_only {
        args.push("--read-only".into());
    }
    args
}

/// Extra env of a child: the parent's tree ([`worktree::PARENT_TREE_ENV`]) when there is one.
pub fn child_env(meta: &Meta) -> Vec<(String, String)> {
    meta.parent_tree
        .iter()
        .map(|tree| (worktree::PARENT_TREE_ENV.to_string(), tree.clone()))
        .collect()
}

/// Env a child needs beyond the inherited one: the owner rules payload file the bot passed
/// ([`crate::prompt::RULES_FILE_ENV`]), which the child's system prompt fences. A child never
/// sees the thread's first message, where the same payload is folded.
pub fn rules_file_env() -> Vec<(String, String)> {
    match std::env::var(crate::prompt::RULES_FILE_ENV) {
        Ok(path) => vec![(crate::prompt::RULES_FILE_ENV.to_string(), path)],
        Err(_) => Vec::new(), // silent-ok: a harness run started by hand has no bot payload file
    }
}

/// A briefed child's run: the rendered prompt, its env and the record its end is attested
/// against ([`record_brief`]).
#[derive(Debug, Clone)]
pub struct BriefRun {
    pub prompt: String,
    pub env: Vec<(String, String)>,
    pub record: crate::brief::BriefRecord,
}

/// The `brief` refusal tool result: `[BLOCKED] brief: <why> Nothing was started. authorized:
/// [..]; next: .. [guard: brief]`; `kind` = its `guidebook::GUARD_ROUTES` kind, `caller` = the
/// parent's role.
fn brief_refusal(why: &str, kind: &str, caller: Option<crate::roles::Role>) -> String {
    let route = crate::policy_guard::guard_route(common::policy::GUARD_BRIEF, kind, caller);
    routed_brief_refusal(why, &route)
}

fn routed_brief_refusal(why: &str, route: &crate::policy_guard::Route) -> String {
    error_message(format!(
        "[BLOCKED] brief: {why} Nothing was started. {} {}",
        route.text(),
        common::policy::guard_tag(common::policy::GUARD_BRIEF)
    ))
}

/// The brief side of `agent`/`send_message` (ROADMAP §Brief, M6), before anything starts. An
/// orchestrator `parent` with a role child (`child_agent`) must send `brief`; it is parsed for that
/// role and checked against the Notebook (`to` = the `send_message` target). `Ok(None)` = no brief
/// path (another parent, a non-role child); `Err` = the refusal tool result. `tree` = the dir the
/// child will work in (or a tree with the same files): an acceptance `cargo test --test <name>`
/// is checked against its test targets.
pub fn check_brief(
    session_dir: &Path,
    tree: &Path,
    parent: &str,
    to: Option<&str>,
    child_agent: &str,
    brief: Option<&Value>,
) -> Result<Option<crate::brief::Brief>, String> {
    let role = crate::roles::Role::of(child_agent).filter(|r| !r.top_level());
    let caller = crate::roles::Role::of(parent);
    let orchestrator = caller == Some(crate::roles::Role::Orchestrator);
    let refuse_as = |why: String, kind: &str| {
        log(
            Level::Warn,
            "agent: brief refused",
            json!({"op": "brief", "reason": why, "kind": kind, "to": to, "role": child_agent, "next": "not started"}),
        );
        brief_refusal(&why, kind, caller)
    };
    let refuse = |why: String| refuse_as(why, "brief:free_prompt");
    // M7a: the orchestrator delegates to a role (brief) or `browser` (prompt) only; a `base3`
    // or `orchestrator` child (the default `agent` of its call) runs with no role guard.
    if orchestrator && role.is_none() && child_agent != crate::agent::BROWSER_AGENT {
        return Err(refuse(format!(
            "the orchestrator delegates to a role child (scout, coder, reviewer, writer) with a `brief`, or to `browser` with a prompt; not agent `{child_agent}` (set `agent`)."
        )));
    }
    match (brief, role) {
        (None, Some(_)) if orchestrator => Err(refuse(format!(
            "a {child_agent} child of the orchestrator takes `brief` (work_item, kind, goal, files {{read, write}}, acceptance, report), not a free prompt."
        ))),
        (None, _) => Ok(None),
        (Some(_), None) => Err(refuse(format!(
            "`brief` is for a role child (scout, coder, reviewer, writer), not agent `{child_agent}`; send it a prompt."
        ))),
        (Some(value), Some(role)) => {
            // A malformed brief maps to `brief:check` (no GUARD_ROUTES row of its own): the
            // orchestrator fixes it itself.
            let mut brief = crate::brief::parse(value, role.id())
                .map_err(|e| refuse_as(format!("{e}."), "brief:check"))?;
            // A resume may omit goal/files/acceptance: the stored brief fills them. A new
            // child (`to` = None) has none: `resume` goes to an existing agent only.
            if brief.kind == "resume" && to.is_none() {
                return Err(refuse_as(
                    "kind resume goes to the agent that holds the item: send_message {to, brief}, not a new agent; a new child takes kind new.".into(),
                    "brief:check",
                ));
            }
            if brief.kind == "resume" || brief.kind == "revision" {
                // A follow-up to the agent holding this item keeps the earlier write scope:
                // a commit-only revision must still stage files the first brief wrote.
                let stored = to.and_then(|t| crate::brief::read_record(&agent_dir(session_dir, t)));
                if let Some(s) = stored.filter(|s| s.brief.work_item == brief.work_item) {
                    if brief.kind == "resume" {
                        brief.fill_from(&s.brief);
                    }
                    let added = brief.merge_scope(&s.brief);
                    log(
                        Level::Info,
                        "agent: brief scope merged",
                        json!({"op": "brief.scope", "merged": true, "added": added, "to": to, "work_item": brief.work_item, "kind": brief.kind}),
                    );
                }
            }
            if brief.kind == "resume" && brief.goal.trim().is_empty() {
                return Err(refuse_as(
                    "brief.goal: a resume without a stored brief for this item needs a goal."
                        .into(),
                    "brief:check",
                ));
            }
            if orchestrator {
                // Independent checks all run; one refusal lists every defect (numbered when
                // several), routed by the first (scope_class first keeps its authorized role).
                let mut defects: Vec<String> = Vec::new();
                let mut first_route: Option<crate::policy_guard::Route> = None;
                let mut kinds: Vec<&str> = Vec::new();
                if let Some((path, class)) = unwritable_scope(session_dir, tree, role, &brief) {
                    let action = common::policy::guidebook::Action::Write(class);
                    let route = crate::policy_guard::route(
                        &action,
                        crate::roles::Role::Orchestrator,
                        None,
                        std::slice::from_ref(&path),
                    );
                    let why = format!(
                        "files.write holds {path} (class: {}), which the {} role cannot write; brief an authorized role.",
                        class.id(),
                        role.id()
                    );
                    log(
                        Level::Warn,
                        "agent: brief refused",
                        json!({"op": "brief", "reason": "scope_class", "path": path, "class": class.id(), "to": to, "role": role.id(), "authorized": route.ids(), "next": "not started"}),
                    );
                    defects.push(why);
                    kinds.push("scope_class");
                    first_route = Some(route);
                }
                if let Err(e) = super::notebook::brief_check(session_dir, to, role.id(), &brief) {
                    defects.push(e);
                    kinds.push("brief:check");
                    first_route.get_or_insert_with(|| {
                        crate::policy_guard::guard_route(
                            common::policy::GUARD_BRIEF,
                            "brief:check",
                            caller,
                        )
                    });
                }
                if let Some(why) = bad_cargo_verify(tree, &brief.acceptance) {
                    defects.push(why);
                    kinds.push("brief:missing_test_target");
                    first_route.get_or_insert_with(|| {
                        crate::policy_guard::guard_route(
                            common::policy::GUARD_BRIEF,
                            "brief:missing_test_target",
                            caller,
                        )
                    });
                }
                if let Some(route) = first_route {
                    log(
                        Level::Warn,
                        "agent: brief refused",
                        json!({"op": "brief", "reasons": defects, "kinds": kinds, "to": to, "role": child_agent, "next": "not started"}),
                    );
                    let why = if defects.len() == 1 {
                        defects.remove(0)
                    } else {
                        let lines: Vec<String> = defects
                            .iter()
                            .enumerate()
                            .map(|(i, d)| format!("{}. {d}", i + 1))
                            .collect();
                        format!("{} defects:\n{}\n", defects.len(), lines.join("\n"))
                    };
                    return Err(routed_brief_refusal(&why, &route));
                }
                // O.M7d: a drift review gets its EGM persona and the design + base to read.
                super::notebook::drift_brief(session_dir, &mut brief);
            }
            Ok(Some(brief))
        }
    }
}

/// The first `files.write` entry `role` cannot write (design role-guidebook D5): a concrete path
/// or a `<dir>/**/*.<ext>`-style glob (classified as `<dir>/x.<ext>`), or a dir glob whose rest
/// after the literal base dir is `*`, `**` or `**/*` (classified as the extensionless `<dir>/x`:
/// `src/**` is `unknown`, `docs/**` is `docs`), whose class (`policy_guard::class_of` under `tree`)
/// is `Access::Deny` for the role. A glob with no literal base dir (`**`) is never refused.
/// ponytail: a glob with a wildcard mid-path (`crates/*/src/**`) is not judged, and a dir glob
/// refused by its extensionless probe may still match writable files (`src/a.md`); the write guard
/// refuses each real write after spawn. Upgrade: expand the glob against the tree.
fn unwritable_scope(
    session_dir: &Path,
    tree: &Path,
    role: crate::roles::Role,
    brief: &crate::brief::Brief,
) -> Option<(String, common::policy::Class)> {
    let ctx = ToolCtx {
        cwd: tree.to_path_buf(),
        session_dir: session_dir.to_path_buf(),
        read_allow: Vec::new(),
        read_allow_all: false,
    };
    brief.files.write.iter().find_map(|glob| {
        let glob = glob.replace('\\', "/");
        let sample = match glob.find(['*', '?', '[', '{']) {
            None => glob.clone(),
            Some(_) => {
                let (dir, name) = glob.rsplit_once('/').unwrap_or(("", &glob));
                let wild = ['*', '?', '[', '{'];
                let base = &dir[..dir.find(wild).unwrap_or(dir.len())];
                let sep = if base.is_empty() || base.ends_with('/') {
                    ""
                } else {
                    "/"
                };
                match name.strip_prefix("*.").filter(|e| !e.contains(wild)) {
                    Some(ext) => format!("{base}{sep}x.{ext}"),
                    // Dir glob (`src/**`, `docs/*`, `src/**/*`): probe an extensionless file.
                    None if !base.is_empty()
                        && matches!(
                            glob[base.len()..].trim_start_matches('/'),
                            "*" | "**" | "**/*"
                        ) =>
                    {
                        format!("{base}{sep}x")
                    }
                    None => return None,
                }
            }
        };
        let class = crate::policy_guard::class_of(&ctx, &sample);
        (common::policy::may_write(role, class) == common::policy::Access::Deny)
            .then_some((glob, class))
    })
}

/// One cargo package of a tree: its name and test targets (`cargo test --test <name>`).
struct CargoPackage {
    name: String,
    tests: Vec<String>,
}

/// What the line scanner reads of one `Cargo.toml`.
struct Manifest {
    members: Vec<String>,
    name: Option<String>,
    autotests: bool,
    tests: Vec<String>,
}

/// The quoted strings of a manifest line.
fn quoted(line: &str) -> Vec<String> {
    let (mut out, mut quote, mut cur) = (Vec::new(), None, String::new());
    for c in line.chars() {
        match quote {
            None if c == '"' || c == '\'' => quote = Some(c),
            Some(q) if c == q => {
                out.push(std::mem::take(&mut cur));
                quote = None;
            }
            Some(_) => cur.push(c),
            None => {}
        }
    }
    out
}

/// A minimal `Cargo.toml` scanner: section headers, `name`/`autotests` of `[package]`, `name` of
/// each `[[test]]` and the `[workspace] members` strings (one or many lines).
fn parse_manifest(text: &str) -> Manifest {
    let mut m = Manifest {
        members: Vec::new(),
        name: None,
        autotests: true,
        tests: Vec::new(),
    };
    let (mut section, mut in_members) = (String::new(), false);
    for raw in text.lines() {
        let line = raw.trim();
        if in_members {
            m.members.extend(quoted(line));
            in_members = !line.contains(']');
        } else if line.starts_with('[') {
            section = line
                .trim_matches(|c| c == '[' || c == ']' || c == ' ')
                .to_owned();
            if line.starts_with("[[") && section == "test" {
                m.tests.push(String::new());
            }
        } else if let Some((key, value)) = line.split_once('=') {
            let (key, value) = (key.trim(), value.trim());
            match (section.as_str(), key) {
                ("workspace", "members") => {
                    m.members.extend(quoted(value));
                    in_members = !value.contains(']');
                }
                ("package", "name") => m.name = quoted(value).into_iter().next(),
                ("package", "autotests") => m.autotests = value != "false",
                ("test", "name") => {
                    if let (Some(last), Some(n)) = (m.tests.last_mut(), quoted(value).pop()) {
                        *last = n;
                    }
                }
                _ => {}
            }
        }
    }
    m.tests.retain(|t| !t.is_empty());
    m
}

/// `Ok(None)` = the file is absent.
fn read_manifest(dir: &Path) -> Result<Option<Manifest>, String> {
    let path = dir.join("Cargo.toml");
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(parse_manifest(&text))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("read {}: {e}", path.display())),
    }
}

/// The entries of `dir`, sorted; an absent `dir` has none.
fn entries(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let read = match std::fs::read_dir(dir) {
        Ok(read) => read,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("read dir {}: {e}", dir.display())),
    };
    let mut paths = Vec::new();
    for entry in read {
        match entry {
            Ok(entry) => paths.push(entry.path()),
            Err(e) => return Err(format!("read dir {}: {e}", dir.display())),
        }
    }
    paths.sort();
    Ok(paths)
}

/// The test targets of the package at `dir`: its `[[test]]` names plus, unless `autotests =
/// false`, each `tests/<n>.rs` and `tests/<n>/main.rs`.
fn package_tests(dir: &Path, m: &Manifest) -> Result<Vec<String>, String> {
    let mut tests = m.tests.clone();
    if m.autotests {
        for p in entries(&dir.join("tests"))? {
            let target = if p.is_dir() && p.join("main.rs").is_file() {
                p.file_name()
            } else if p.is_file() && p.extension().is_some_and(|e| e == "rs") {
                p.file_stem()
            } else {
                None
            };
            tests.extend(target.map(|n| n.to_string_lossy().into_owned()));
        }
    }
    Ok(tests)
}

/// The packages of the cargo tree at `tree`: the root package and each `[workspace] members`
/// entry (a literal path or a trailing `/*` glob). `Ok(None)` = no root `Cargo.toml`.
/// ponytail: no `**` glob, no `exclude`, no `[lib]`/`[[bin]]` paths, no `--manifest-path`; a
/// repo using them reads as "not judged" or lists fewer targets; upgrade to `cargo metadata`.
fn tree_packages(tree: &Path) -> Result<Option<Vec<CargoPackage>>, String> {
    let Some(root) = read_manifest(tree)? else {
        return Ok(None);
    };
    let mut dirs = vec![tree.to_path_buf()];
    for member in &root.members {
        match member.strip_suffix("/*") {
            Some(base) => {
                let found = entries(&tree.join(base))?;
                dirs.extend(found.into_iter().filter(|p| p.is_dir()));
            }
            None => dirs.push(tree.join(member)),
        }
    }
    let mut packages = Vec::new();
    for dir in dirs {
        let Some(m) = read_manifest(&dir)? else {
            continue;
        };
        if let Some(name) = m.name.clone() {
            let tests = package_tests(&dir, &m)?;
            packages.push(CargoPackage { name, tests });
        }
    }
    Ok(Some(packages))
}

/// A `cargo test` command segment: `(packages, --test targets)`, both read before a bare `--`.
/// `None` = not a cargo test. Leading `VAR=value` words, `env` and a `+toolchain` word are
/// skipped; the program is `cargo`, `*/cargo`, `*\\cargo` or `*cargo.exe`; quotes are trimmed
/// per word (ponytail: a program path with a space splits, then reads as not cargo).
fn cargo_test_args(segment: &str) -> Option<(Vec<String>, Vec<String>)> {
    let mut words = segment
        .split_whitespace()
        .map(|w| w.trim_matches(|c| c == '"' || c == '\''))
        .skip_while(|w| {
            *w == "env"
                || w.split_once('=')
                    .is_some_and(|(k, _)| !k.is_empty() && !k.starts_with('-'))
        });
    let program = words.next()?;
    let is_cargo = program == "cargo"
        || ["/cargo", "\\cargo", "cargo.exe"]
            .iter()
            .any(|s| program.ends_with(s));
    let mut words = words.skip_while(|w| w.starts_with('+'));
    if !is_cargo || !matches!(words.next(), Some("test" | "t")) {
        return None;
    }
    let (mut packages, mut tests) = (Vec::new(), Vec::new());
    while let Some(w) = words.next() {
        match w {
            "--" => break,
            "-p" | "--package" => packages.extend(words.next().map(str::to_owned)),
            "--test" => tests.extend(words.next().map(str::to_owned)),
            _ => {
                if let Some(v) = w
                    .strip_prefix("--package=")
                    .or_else(|| w.strip_prefix("-p").filter(|_| !w.starts_with("--")))
                {
                    packages.push(v.trim_start_matches('=').to_owned());
                } else if let Some(v) = w.strip_prefix("--test=") {
                    tests.push(v.to_owned());
                }
            }
        }
    }
    Some((packages, tests))
}

/// The refusal reason when an acceptance `verify` runs `cargo test -p <pkg>` and the tree has no
/// such package (feedback #9: a brief named `saengharness-harness`), or `cargo test --test <name>`
/// and the tree has no such test target (feedback #45: briefs named `--test commands` in a crate
/// with one aggregated target `all`). `None` = fine or not judged: no `-p`/`--test`, args after
/// `--`, not cargo, no root `Cargo.toml`, an unreadable manifest (one WARN).
fn bad_cargo_verify(tree: &Path, acceptance: &[crate::brief::Acceptance]) -> Option<String> {
    let mut packages: Option<Vec<CargoPackage>> = None;
    for a in acceptance {
        for segment in common::rule_hook::segments(&a.verify) {
            let Some((named, tests)) = cargo_test_args(segment) else {
                continue;
            };
            if tests.is_empty() && named.is_empty() {
                continue;
            }
            if packages.is_none() {
                match tree_packages(tree) {
                    Ok(Some(p)) if !p.is_empty() => packages = Some(p),
                    Ok(_) => return None,
                    Err(e) => {
                        log(
                            Level::Warn,
                            "agent: brief test-target check skipped",
                            json!({"op": "brief", "tree": tree.display().to_string(), "error": e, "next": "not judged"}),
                        );
                        return None;
                    }
                }
            }
            let all = packages.as_deref().unwrap_or(&[]);
            if let Some(pkg) = named.iter().find(|n| !all.iter().any(|p| &p.name == *n)) {
                let mut names: Vec<&str> = all.iter().map(|p| p.name.as_str()).collect();
                names.sort_unstable();
                let list = names.join(", ");
                log(
                    Level::Info,
                    "agent: brief refused",
                    json!({"op": "brief", "reason": "missing_package", "acceptance": a.id, "package": pkg, "packages": list, "next": "not started"}),
                );
                return Some(format!(
                    "acceptance {} verify runs cargo test -p {pkg}, but the tree has no package {pkg}; packages: {list}",
                    a.id
                ));
            }
            if tests.is_empty() {
                continue;
            }
            let found: Vec<&CargoPackage> = all
                .iter()
                .filter(|p| named.is_empty() || named.contains(&p.name))
                .collect();
            if found.is_empty() {
                continue;
            }
            let mut have: Vec<&str> = found
                .iter()
                .flat_map(|p| p.tests.iter().map(String::as_str))
                .collect();
            have.sort_unstable();
            have.dedup();
            if let Some(test) = tests.iter().find(|t| !have.contains(&t.as_str())) {
                let scope = if named.is_empty() {
                    "the workspace".to_owned()
                } else {
                    named.join(", ")
                };
                let list = if have.is_empty() {
                    "none".to_owned()
                } else {
                    have.join(", ")
                };
                return Some(format!(
                    "acceptance {} verify runs cargo test --test {test}, but {scope} has no test target {test}; its test targets: {list}. Use a real target (one aggregated target: --test all <filter>).",
                    a.id
                ));
            }
        }
    }
    None
}

/// The env a brief gives its child: the write scope ([`common::policy::SCOPE_ENV`]), the specialty
/// and the reviewer persona ([`crate::prompt::SPECIALTY_ENV`], [`crate::prompt::PERSONA_ENV`]).
pub fn brief_env(brief: &crate::brief::Brief) -> Vec<(String, String)> {
    let mut env = Vec::new();
    if let Some(scope) = crate::brief::scope_json(brief) {
        env.push((common::policy::SCOPE_ENV.to_string(), scope));
    }
    if let Some(s) = &brief.specialty {
        env.push((crate::prompt::SPECIALTY_ENV.to_string(), s.clone()));
    }
    if let Some(p) = &brief.persona {
        env.push((crate::prompt::PERSONA_ENV.to_string(), p.clone()));
    }
    env
}

/// A checked brief is sent to `name` (a child of `parent` working in `tree`): `brief.json`
/// (base = for a revision of the same item the previous report's HEAD, else that brief's base;
/// a new item: the tree's HEAD now), the
/// Notebook binding (`on_brief`), INFO `agent: briefed`; returns the rendered prompt and env.
pub fn record_brief(
    session_dir: &Path,
    parent: &str,
    name: &str,
    role: &str,
    brief: &crate::brief::Brief,
    tree: &Path,
) -> BriefRun {
    let dir = agent_dir(session_dir, name);
    let prev = crate::brief::read_record(&dir);
    let same_item = prev
        .as_ref()
        .filter(|p| p.brief.work_item == brief.work_item && !p.base.is_empty());
    // main-only repo (D5): the child never commits, so HEAD says nothing; the snapshot its worktree
    // was seeded from is the base (a conflict revision sets it again, W4).
    let seeded = crate::shell_guard::shared_tree()
        .then(|| super::notebook::agent_base_tree(session_dir, name))
        .flatten();
    let base = match seeded {
        Some(tree) => tree,
        None => match same_item {
            Some(p) if !p.report_head.is_empty() => p.report_head.clone(),
            Some(p) => p.base.clone(),
            None => crate::shell_guard::git_out(tree, &["rev-parse", "--verify", "-q", "HEAD"])
                .unwrap_or_default(), // silent-ok: not a git work tree = no diff facts, claims not judged
        },
    };
    let record = crate::brief::BriefRecord {
        brief: brief.clone(),
        role: role.to_owned(),
        base,
        tree: tree.to_string_lossy().into_owned(),
        seq: prev.map_or(0, |p| p.seq) + 1,
        report_head: String::new(),
    };
    crate::brief::write_record(&dir, &record);
    super::notebook::on_brief(session_dir, parent, name, role, brief);
    let revision = super::notebook::load(session_dir)
        .items
        .iter()
        .find(|i| i.id == brief.work_item)
        .map_or(1, |i| i.revisions.max(1));
    log(
        Level::Info,
        "agent: briefed",
        json!({"op": "brief", "agent": name, "role": role, "item": brief.work_item, "kind": brief.kind,
               "scope": brief.files.write, "base": record.base, "report": format!("R{}", record.seq)}),
    );
    let mut prompt = crate::brief::render(brief, role, revision);
    if let Some(line) = main_only_line(session_dir, role, tree) {
        prompt.push_str("\n\n");
        prompt.push_str(&line);
        prompt.push('\n');
    }
    BriefRun {
        prompt,
        env: brief_env(brief),
        record,
    }
}

/// The line a main-only repo adds to a child's brief (design main-only-repos D4/D5): the coder
/// never commits, the reviewer diffs the coder's uncommitted tree against the snapshot its
/// worktree was seeded from. `None` = not main-only, another role, or nothing to name.
fn main_only_line(session_dir: &Path, role: &str, tree: &Path) -> Option<String> {
    if !crate::shell_guard::shared_tree() {
        return None;
    }
    match crate::roles::Role::of(role)? {
        crate::roles::Role::Coder => Some(
            "Leave changes uncommitted: never commit or stash; your report lists the changed paths."
                .to_owned(),
        ),
        crate::roles::Role::Reviewer => super::notebook::base_tree_of_cwd(session_dir, tree)
            .map(|base| {
                format!("base tree: {base}; the coder leaves changes uncommitted; diff with git diff {base}")
            }),
        _ => None,
    }
}

/// The in-place editor lock for child `name` (design thread-settings P4): `Ok(None)` = not in
/// place or a read-only child; `Err` = the `[guard: workspace]` refusal (another editor runs).
fn editor_guard(
    ctx: &ToolCtx,
    name: &str,
    read_only: bool,
) -> Result<Option<super::editor_lock::EditorGuard>, String> {
    if read_only || !crate::shell_guard::in_place() {
        return Ok(None);
    }
    super::editor_lock::take(&ctx.session_dir, &ctx.cwd, name).map(Some)
}

/// Spawn the child for `name` with `prompt` on stdin; tracked as a background task.
fn spawn(
    ctx: &ToolCtx,
    name: &str,
    meta: &Meta,
    prompt: &str,
    brief: Option<&BriefRun>,
) -> Result<String, String> {
    let env = if meta.profile.is_empty() {
        None
    } else {
        Some(
            profiles()
                .remove(&meta.profile)
                .ok_or_else(|| format!("profile \"{}\" is no longer offered", meta.profile))?
                .env,
        )
    };
    let spec = SpawnSpec {
        program: &Program::SelfExe,
        inputs: &ProgramInputs::default(),
        args: child_args(ctx, name, meta)
            .into_iter()
            .map(Into::into)
            .collect(),
        cwd: Some(child_cwd(ctx, meta)),
        console: ConsoleMode::Inherit,
        show_tool_consoles: false,
    };
    let mut cmd = tokio_command(&spec).map_err(|e| e.to_string())?;
    if let Some(env) = env {
        for name in PROFILE_ENV_NAMES {
            cmd.env_remove(name);
        }
        cmd.envs(env);
        let parent_profile = std::env::var(PARENT_PROFILE_ENV).unwrap_or_default(); // silent-ok: unset = no parent profile
        match effort_env(meta, parent_profile.trim()) {
            Some(Some(e)) => {
                cmd.env(crate::run::EFFORT_ENV, e);
            }
            Some(None) => {
                cmd.env_remove(crate::run::EFFORT_ENV);
            }
            None => {}
        }
    }
    cmd.envs(child_env(meta));
    cmd.envs(rules_file_env());
    // A brief's scope/specialty/persona, or none: never the parent's own (an orchestrator run
    // started with a scope must not hand it to a child).
    for key in [
        common::policy::SCOPE_ENV,
        crate::prompt::SPECIALTY_ENV,
        crate::prompt::PERSONA_ENV,
    ] {
        cmd.env_remove(key);
    }
    if let Some(run) = brief {
        cmd.envs(run.env.clone());
    }
    // The bot retries only its own harness run; a sub-agent's idle trip stays ERROR.
    cmd.env_remove(common::llm::GuardLimits::BOT_IDLE_RETRY_ENV);
    cmd.env(DEPTH_ENV, "1")
        .env(NAME_ENV, name)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Windows: the registry kills the tree; tokio's kill would orphan it first.
        .kill_on_drop(!cfg!(windows));
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        let prompt = prompt.to_string();
        tokio::spawn(async move {
            // silent-ok: a child that died before reading reports its own error on exit
            let _ = stdin.write_all(prompt.as_bytes()).await;
        });
    }
    log(
        Level::Info,
        "agent: started",
        json!({"agent": name, "profile": meta.profile, "model": meta.model, "effort": meta.effort, "pid": child.id(),
               "cwd": child_cwd(ctx, meta).display().to_string(), "read_only": meta.read_only}),
    );
    Ok(global().adopt(
        &format!("agent {name}"),
        child,
        Some(AgentTask {
            name: name.to_string(),
            session_file: crate::session::file_path(&agent_dir(&ctx.session_dir, name), SESSION_ID),
            events_file: agent_dir(&ctx.session_dir, name).join(EVENTS_FILE),
            notebook: super::notebook::dir_for(&ctx.session_dir, &parent_in(&ctx.session_dir).id),
            brief: brief.map(|b| b.record.clone()),
        }),
    ))
}

/// The English-only guard on text one agent sends another (ROADMAP D11/D12): `Some` = the
/// refusal tool result, nothing spawned. Every caller, whatever its agent id.
/// docs/orchestrator.md#language-guard.
pub fn language_refusal(tool: &str, agent: &str, text: &str) -> Option<String> {
    let refusal = common::policy::check_english(text).err()?;
    log(
        Level::Warn,
        "agent: refused by the language guard",
        json!({"agent": agent, "tool": tool, "outside": refusal.outside,
               "inside": refusal.inside, "sample": refusal.sample, "next": "not started"}),
    );
    let route = crate::policy_guard::guard_route(
        common::policy::GUARD_LANGUAGE,
        "language:non_english",
        crate::roles::Role::of(&parent_id()),
    );
    Some(error_message(format!(
        "[BLOCKED] language: {}. Nothing was started; send it again in English. {} {}",
        refusal.reason(),
        route.text(),
        common::policy::guard_tag(common::policy::GUARD_LANGUAGE)
    )))
}

/// Foreground: wait for the child and return its report; background: the task id at once.
/// `branch`: the child's work branch, named in the background result so the parent knows what
/// to merge.
#[allow(
    clippy::too_many_arguments,
    reason = "the editor guard rides along to the child's completion"
)]
async fn run(
    ctx: &ToolCtx,
    name: &str,
    meta: &Meta,
    prompt: &str,
    brief: Option<&BriefRun>,
    background: bool,
    branch: Option<&str>,
    editor: Option<super::editor_lock::EditorGuard>,
) -> Result<String, ToolError> {
    let prompt = brief.map_or(prompt, |b| b.prompt.as_str());
    let id = match spawn(ctx, name, meta, prompt, brief) {
        Ok(id) => id,
        Err(e) => return Ok(error_message(format!("Failed to start agent: {e}"))),
    };
    if let Some(g) = &editor {
        g.started();
    }
    if background {
        // P4: the lock is released when the task ends (finish or kill).
        if let Some(g) = editor {
            let task = id.clone();
            tokio::spawn(async move {
                global().output(&task, Duration::MAX).await;
                drop(g);
            });
        }
        let mut fields = vec![
            ("taskId", Value::from(id)),
            ("agent", Value::from(name)),
            ("status", Value::from("running")),
            (
                "cwd",
                Value::from(child_cwd(ctx, meta).to_string_lossy().into_owned()),
            ),
        ];
        if let Some(branch) = branch {
            fields.push(("branch", Value::from(branch)));
        }
        fields.push((
            "message",
            Value::from("Running in the background: read its answer with task_output."),
        ));
        return Ok(obj(&fields));
    }
    // The task report carries `blocked` for a guard-stopped child (background::Task::report).
    Ok(global()
        .output(&id, Duration::MAX)
        .await
        .unwrap_or_else(|| error_message(format!("agent task {id} vanished"))))
}

fn str_field(
    input: &Value,
    key: &str,
    required: bool,
    issues: &mut Vec<(String, String)>,
) -> Option<String> {
    match input.get(key) {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        Some(Value::String(_)) if required => {
            issues.push((
                key.to_string(),
                "Invalid input: expected a non-empty string, received an empty string".into(),
            ));
            None
        }
        // An optional blank string is absent (was `expected string, received string`).
        Some(Value::String(_)) | None if !required => None,
        other => {
            issues.push((key.to_string(), expected("string", other)));
            None
        }
    }
}

fn bool_field(input: &Value, key: &str, issues: &mut Vec<(String, String)>) -> bool {
    match input.get(key) {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        other => {
            issues.push((key.to_string(), expected("boolean", other)));
            false
        }
    }
}

fn name_issue(name: &str) -> Option<String> {
    crate::session::check_id(name)
        .err()
        .map(|_| "use only letters, digits, '.', '_' and '-' (start with a letter or digit, max 100 chars)".into())
}

/// Parsed `agent` input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentArgs {
    pub description: String,
    /// Blank when `brief` holds the task.
    pub prompt: String,
    /// An orchestrator's role child (M6): the strict brief object, checked by [`check_brief`].
    pub brief: Option<Value>,
    pub name: Option<String>,
    pub profile: Option<String>,
    pub agent: Option<String>,
    pub background: bool,
    /// The child's worktree (owner 2026-11-16); blank = absent.
    pub cwd: Option<String>,
    pub read_only: bool,
}

pub fn parse_agent(input: &Value) -> Result<AgentArgs, ToolError> {
    let mut issues = Vec::new();
    let description = str_field(input, "description", true, &mut issues);
    let (prompt, brief) = prompt_or_brief(input, "prompt", &mut issues);
    let name = str_field(input, "name", false, &mut issues);
    if let Some(issue) = name.as_deref().and_then(name_issue) {
        issues.push(("name".into(), issue));
    }
    let profile = str_field(input, "profile", false, &mut issues);
    let agent = str_field(input, "agent", false, &mut issues);
    if let Some(err) = agent
        .as_deref()
        .and_then(|a| crate::agent::resolve(a, None).err())
    {
        issues.push(("agent".into(), err));
    }
    let background = bool_field(input, "run_in_background", &mut issues);
    let cwd = str_field(input, "cwd", false, &mut issues);
    let read_only = bool_field(input, "read_only", &mut issues);
    match (description, prompt) {
        (Some(description), Some(prompt)) if issues.is_empty() => Ok(AgentArgs {
            description,
            prompt,
            brief,
            name,
            profile,
            agent,
            background,
            cwd,
            read_only,
        }),
        _ => Err(invalid("agent", &issues, None)),
    }
}

/// The brief keys an orchestrator sends at top level of `agent`/`send_message` (flat form); the
/// nested `brief: {..}` object stays accepted as an alias outside the schema.
const BRIEF_KEYS: [&str; 11] = [
    "work_item",
    "kind",
    "goal",
    "context",
    "files",
    "acceptance",
    "constraints",
    "report",
    "revision",
    "persona",
    "specialty",
];

/// The flat brief keys present (non-null) at top level of `input`, as one object.
fn fold_flat_brief(input: &Value) -> serde_json::Map<String, Value> {
    BRIEF_KEYS
        .iter()
        .filter_map(|k| {
            input
                .get(k)
                .filter(|v| !v.is_null())
                .map(|v| ((*k).to_string(), v.clone()))
        })
        .collect()
}

/// The task of `agent`/`send_message`: the free text `key` (`prompt`/`message`) or a brief (flat
/// top-level keys, or the nested `brief` object), exactly one. `Some("")` text with a brief;
/// `None` text = an issue was pushed.
fn prompt_or_brief(
    input: &Value,
    key: &str,
    issues: &mut Vec<(String, String)>,
) -> (Option<String>, Option<Value>) {
    let flat = fold_flat_brief(input);
    let nested = !matches!(input.get("brief"), None | Some(Value::Null));
    // A lone top-level `specialty` next to a nested brief is the alias below, not a flat brief.
    if nested && flat.keys().any(|k| k != "specialty") {
        issues.push((
            "brief".into(),
            "send the brief keys at top level or inside brief, not both".into(),
        ));
        return (None, None);
    }
    let brief = match input.get("brief") {
        None | Some(Value::Null) if !flat.is_empty() => Some(Value::Object(flat)),
        None | Some(Value::Null) => None,
        Some(v @ Value::Object(_)) => {
            let mut b = v.clone();
            // Alias (triage #1): a top-level `specialty` fills brief.specialty; not in the schema.
            if let Some(top) = input.get("specialty").filter(|s| !s.is_null()) {
                match b.get("specialty").filter(|s| !s.is_null()) {
                    None => b["specialty"] = top.clone(),
                    Some(inner) if inner != top => {
                        issues.push((
                            "specialty".into(),
                            format!("top-level specialty {top} conflicts with brief.specialty {inner}; send one"),
                        ));
                        return (None, None);
                    }
                    Some(_) => {}
                }
            }
            Some(b)
        }
        other => {
            issues.push(("brief".into(), expected("object", other)));
            return (None, None);
        }
    };
    let present = !matches!(input.get(key), None | Some(Value::Null));
    match (present, brief) {
        (true, Some(_)) => {
            issues.push((
                key.to_string(),
                format!("send `{key}` or `brief`, not both"),
            ));
            (None, None)
        }
        (false, Some(b)) => (Some(String::new()), Some(b)),
        (true, None) => (str_field(input, key, true, issues), None),
        (false, None) => {
            // Triage #29 #1: name the keys that did arrive, so the next call is not a guess.
            let mut keys: Vec<&str> = match input {
                Value::Object(map) => map.keys().map(String::as_str).collect(),
                _ => Vec::new(),
            };
            keys.sort_unstable();
            let received = if keys.is_empty() {
                "none".to_owned()
            } else {
                format!("[{}]", keys.join(", "))
            };
            issues.push((
                key.to_string(),
                format!(
                    "{} (or send `brief`); received keys: {received}",
                    expected("string", None)
                ),
            ));
            (None, None)
        }
    }
}

/// No task in an `agent`/`send_message` input: no `prompt`, `message` or `brief` (null counts as
/// absent, as in [`prompt_or_brief`]). The run stops a model that keeps sending these.
pub fn missing_task(input: &Value) -> bool {
    ["prompt", "message", "brief"]
        .iter()
        .all(|k| matches!(input.get(k), None | Some(Value::Null)))
        && fold_flat_brief(input).is_empty()
}

/// A valid brief for the example calls (flat keys); `kind` = `new` or `revision`.
fn example_brief(kind: &str) -> Value {
    let mut brief = json!({"work_item": "W1", "kind": kind, "goal": "...",
        "files": {"read": ["src/**"], "write": ["src/a.rs"]},
        "acceptance": [{"id": "A1", "criterion": "...", "verify": "cargo test -p x a"}],
        "report": {"required": ["status", "acceptance", "evidence"]}});
    if kind == "revision" {
        brief["revision"] = json!({"of_report": "report-1",
            "defects": [{"id": "D1", "where": "src/a.rs:1", "what": "...", "evidence": "E1"}]});
    }
    brief
}

/// The valid `send_message` call shown on a format error: brief form for the orchestrator.
pub fn send_message_example(orchestrator: bool) -> Value {
    if orchestrator {
        let mut call = example_brief("revision");
        call["to"] = json!("coder-1");
        call
    } else {
        json!({"to": "agent-1", "message": "..."})
    }
}

/// The turn's agent is the orchestrator: its role children take a `brief`.
fn orchestrating() -> bool {
    crate::roles::Role::of(&parent_id()) == Some(crate::roles::Role::Orchestrator)
}

/// The text the language guard reads: the prompt, then every string of the brief, one per line.
fn task_text(prompt: &str, brief: Option<&Value>) -> String {
    fn strings(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|v| strings(v, out)),
            Value::Object(o) => o.values().for_each(|v| strings(v, out)),
            _ => {}
        }
    }
    let mut out = vec![prompt.to_owned()];
    if let Some(b) = brief {
        strings(b, &mut out);
    }
    out.join("\n")
}

/// The flat brief properties of `agent` and `send_message` (keys: [`BRIEF_KEYS`]).
fn brief_properties() -> Vec<(&'static str, Value)> {
    // Enum lists in the descriptions, not `enum`: smaller schema.
    let fields = crate::brief::REPORT_FIELDS.join("|");
    let personas = crate::brief::PERSONAS.join("|");
    let strs = json!({"type": "array", "items": {"type": "string"}});
    vec![
        (
            "work_item",
            json!({"type": "string", "description": "Role child (scout|coder|reviewer|writer), orchestrator only: set these brief keys instead of prompt"}),
        ),
        (
            "kind",
            json!({"type": "string", "description": "new|revision|review|re_review|investigate|document"}),
        ),
        ("goal", json!({"type": "string"})),
        ("context", strs.clone()),
        (
            "files",
            json!({"type": "object", "description": "{read[], write[]}"}),
        ),
        (
            "acceptance",
            json!({"type": "array", "items": {"type": "object"}, "description": "{id, criterion, verify}"}),
        ),
        ("constraints", strs),
        (
            "report",
            json!({"type": "object", "description": format!("{{required[]: {fields}}}")}),
        ),
        (
            "revision",
            json!({"type": "object", "description": "{of_report, defects[]}"}),
        ),
        (
            "persona",
            json!({"type": "string", "description": format!("persona ({personas})")}),
        ),
        ("specialty", json!({"type": "string"})),
    ]
}

/// Inserts [`brief_properties`] into a tool's `properties` object.
fn add_brief_properties(props: &mut Value) {
    for (k, v) in brief_properties() {
        props[k] = v;
    }
}

pub struct AgentTool;

impl Tool for AgentTool {
    fn example(&self) -> Option<Value> {
        Some(json!({"description": "...", "prompt": "whole task"}))
    }

    /// Nested `brief` object = alias of the flat brief keys ([`prompt_or_brief`]); kept out of the schema.
    fn aliases(&self) -> &'static [&'static str] {
        &["brief"]
    }

    fn def(&self) -> ToolDef {
        let offered_map = profiles();
        let offered: Vec<String> = offered_map
            .iter()
            .map(|(name, p)| format!("{name} ({})", p.model))
            .collect();
        let profile_help = if offered.is_empty() {
            "none offered".to_string()
        } else {
            offered.join(", ")
        };
        let mut def = ToolDef {
            name: "agent".into(),
            description: Some(
                "Run a sub-agent (own session, same tools, no nesting) and return its final answer. It does not see this chat: the prompt must hold the whole task. A child that works in a repository reads that repository's `README.md`, `AGENTS.md` and `CLAUDE.md` before any edit and follows them (a repo rule beats the owner rules). run_in_background returns a taskId for task_output. Continue it with send_message. A background child is killed when this turn ends (a scheduled wakeup does not keep it alive): wait for it with task_output before your final answer. CRITICAL in a git repo: a child that edits files runs in its own worktree on its own branch (`cwd`), never in this working tree; a bare call is refused. Read-only work (investigate, review): `read_only: true`, no worktree needed. When a child is done, review its diff and merge its branch yourself. In an in-place workspace (the turn line says `Workspace: in-place`): an editing child takes no `cwd` and runs in this working tree, one editing child at a time (wait with task_output), and there is no branch to merge."
                    .into(),
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "description": {"type": "string", "description": "3-5 words"},
                    "prompt": {"type": "string"},
                    "name": {"type": "string", "description": "new name [A-Za-z0-9._-]; default agent-<n>"},
                    "profile": {"type": "string", "description": format!("default: this session's model. Offered: {profile_help}")},
                    "agent": {"type": "string", "description": "the child's agent id; default: this agent. Offered: base3; the roles scout (read-only investigation with file:line evidence), coder (implements in its own worktree, tests included), reviewer (read-only verification: reruns the checks, pass/fail with evidence), writer (long docs and specs); browser (the only agent with the browser tool: give it the task with a clear condition to return on and no preference the user did not state; when its answer is a question, ask the user with ask_user, then send_message that same agent the answer)"},
                    "run_in_background": {"type": "boolean"},
                    "cwd": {"type": "string", "description": "the child's working dir. `\"new\"` = the harness makes a worktree and branch from this tree's HEAD (preferred). Or an explicit path: its own worktree of this repo on its own work branch, made first with `git worktree add <dir> -b <branch> HEAD` (names per the repo's rules). Required for a child that edits files when this turn runs in a git repo; refused when it is this working tree, on main/master, detached, or another repo. Outside a git repo: optional."},
                    "read_only": {"type": "boolean", "description": "the child only reads (investigate, search, review): it gets no edit tools (no write_file, no str_replace) and may run in this working tree without a worktree."}
                },
                "required": ["description"],
                "additionalProperties": false
            }),
        };
        add_brief_properties(&mut def.parameters["properties"]);
        def
    }

    fn call<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            let args = parse_agent(&input)?;
            let name = args
                .name
                .clone()
                .unwrap_or_else(|| free_name(&ctx.session_dir));
            let task_text = task_text(&args.prompt, args.brief.as_ref());
            if let Some(refused) = language_refusal("agent", &name, &task_text) {
                return Ok(refused);
            }
            let dir = agent_dir(&ctx.session_dir, &name);
            if dir.exists() {
                return Ok(error_message(format!(
                    "Agent \"{name}\" already exists: continue it with send_message or pick another name."
                )));
            }
            let parent_def = parent_in(&ctx.session_dir);
            // Only an orchestrator parent has a ceiling; another parent needs the offer alone.
            let ceiling = if crate::roles::Role::of(&parent_def.id)
                == Some(crate::roles::Role::Orchestrator)
            {
                super::sub_agent_models::Ceiling::from_env()
            } else {
                super::sub_agent_models::Ceiling {
                    parent: String::new(),
                    parent_effort: None,
                    offered: profiles(),
                    options: Vec::new(),
                }
            };
            let mapping = super::sub_agent_models::load(&ctx.session_dir);
            let (mut meta, note) = match resolve_meta(&args, &parent_def, &ceiling, &mapping) {
                Ok(resolved) => resolved,
                Err(e) => return Ok(error_message(e)),
            };
            let parent_agent = parent_def.id;
            // `cwd: "new"` makes the worktree from ctx.cwd's HEAD: the same files.
            let tree = match args.cwd.as_deref() {
                Some(c) if c != worktree::NEW_CWD => super::paths::resolve(&ctx.cwd, c).full,
                _ => ctx.cwd.clone(),
            };
            let brief = match check_brief(
                &ctx.session_dir,
                &tree,
                &parent_agent,
                None,
                &meta.agent,
                args.brief.as_ref(),
            ) {
                Ok(b) => b,
                Err(refused) => return Ok(refused),
            };
            // A read-only review brief runs in its coder's worktree (design: review cwd).
            let mut brief = brief;
            let mut args = args;
            match review_cwd(
                &ctx.session_dir,
                &ctx.cwd,
                &parent_agent,
                args.read_only,
                args.cwd.as_deref(),
                brief.as_mut(),
            ) {
                Ok(Some(owner)) => args.cwd = Some(owner),
                Ok(None) => {}
                Err(why) => return Ok(error_message(why)),
            }
            // The worktree guard (owner 2026-11-16): a child of a repo turn edits only in its
            // own worktree on its own branch, or reads only. Decided before any folder exists.
            // main-only repo (design main-only-repos D4): the new worktree is seeded with this
            // tree's pending changes and the row records the snapshot it was seeded from.
            let mut base_tree = String::new();
            // In-place workspace (design thread-settings P6): an editing child takes no `cwd`.
            if crate::shell_guard::in_place()
                && !args.read_only
                && let Some(c) = args.cwd.as_deref()
            {
                let reason = worktree::in_place_refusal(c);
                log(
                    Level::Warn,
                    "agent: refused by the workspace guard",
                    json!({"op": "workspace.cwd", "agent": name, "cwd": c, "next": "not started"}),
                );
                return Ok(error_message(reason));
            }
            let child_dir = match args.cwd.as_deref() {
                Some(worktree::NEW_CWD) => {
                    match worktree::new_worktree(&name, &ctx.cwd, args.read_only) {
                        Ok(dir) if crate::shell_guard::main_only() => {
                            match worktree::seed_pending(&name, &ctx.cwd, &dir) {
                                Ok(tree) => {
                                    base_tree = tree;
                                    Some(dir)
                                }
                                Err(error) => {
                                    worktree::discard(&name, &ctx.cwd, &dir);
                                    log(
                                        Level::Error,
                                        "agent: main-only seed failed",
                                        json!({"op": "worktree.seed", "caller": ctx.cwd.display().to_string(), "child": name, "dir": dir.display().to_string(), "error": error, "next": "worktree removed, spawn refused"}),
                                    );
                                    return Ok(error_message(worktree::tagged(&format!(
                                        "Refused: seeding the worktree of `{name}` from this tree's pending changes failed (main-only repo): {error}. The worktree was removed; nothing started."
                                    ))));
                                }
                            }
                        }
                        Ok(dir) => Some(dir),
                        Err(reason) => {
                            let reason = worktree::tagged(&reason);
                            log(
                                Level::Warn,
                                "agent: refused by the worktree guard",
                                json!({"agent": name, "cwd": args.cwd, "read_only": args.read_only, "reason": reason}),
                            );
                            return Ok(error_message(reason));
                        }
                    }
                }
                other => other.map(|c| super::paths::resolve(&ctx.cwd, c).full),
            };
            // O.M7d `add_repo`: a worktree of the registered extra checkout is judged against
            // that checkout, as if the parent worked there.
            let parent_tree = child_dir
                .as_deref()
                .and_then(|c| super::merge::extra_repo_of(&ctx.session_dir, c))
                .unwrap_or_else(|| ctx.cwd.clone());
            let branch = match worktree::check_child_cwd(
                &parent_tree,
                child_dir.as_deref(),
                args.read_only,
            ) {
                Verdict::Refused(mut reason) => {
                    // The shared text says `cwd: "new"` (this repo only); a caller that may
                    // register another checkout also learns that route (design D5, #49).
                    let has_add_repo = crate::roles::Role::of(&parent_agent)
                        .is_some_and(|r| crate::roles::spec(r).offers(super::merge::ADD_REPO));
                    if has_add_repo && reason.contains("belongs to another repo") {
                        reason.push_str(" If the owner approved that checkout, call add_repo {path: <its root>} first, then pass a worktree of it as cwd.");
                    }
                    log(
                        Level::Warn,
                        "agent: refused by the worktree guard",
                        json!({"agent": name, "cwd": args.cwd, "read_only": args.read_only, "reason": reason, "add_repo_hint": has_add_repo}),
                    );
                    return Ok(error_message(reason));
                }
                Verdict::Allowed {
                    cwd,
                    branch,
                    parent_tree,
                } => {
                    if child_dir.is_some() {
                        meta.cwd = Some(cwd.to_string_lossy().into_owned());
                        if let Some(tree) = parent_tree.as_deref() {
                            copy_worktree_includes(&name, tree, &cwd);
                        }
                    }
                    meta.parent_tree = parent_tree.map(|t| t.to_string_lossy().into_owned());
                    branch
                }
            };
            // P4: one editing child at a time in place; its snapshot is the item's diff base.
            let editor = match editor_guard(ctx, &name, meta.read_only) {
                Ok(g) => g,
                Err(refused) => return Ok(error_message(refused)),
            };
            if let Some(base) = editor.as_ref().and_then(|g| g.base_tree()) {
                base_tree = base.to_owned();
            }
            if let Err(e) = reserve_and_write_meta(&ctx.session_dir, &name, &mut meta) {
                return Ok(error_message(format!(
                    "Cannot create agent folder {}: {e}",
                    dir.display()
                )));
            }
            super::notebook::on_spawn(
                &ctx.session_dir,
                &parent_agent,
                &super::notebook::Spawn {
                    name: name.clone(),
                    role: meta.agent.clone(),
                    profile: meta.profile.clone(),
                    model: meta.model.clone(),
                    cwd: meta.cwd.clone().unwrap_or_default(), // silent-ok: no own cwd = the parent's, recorded blank
                    branch: branch.clone().unwrap_or_default(), // silent-ok: no worktree branch outside a git repo
                },
            );
            if !base_tree.is_empty() {
                super::notebook::set_base_tree(&ctx.session_dir, &name, &base_tree);
            }
            let notice = editor.as_ref().and_then(|g| g.notice()).map(str::to_owned);
            let missing = brief.as_ref().map_or_else(String::new, |b| {
                let tree = meta.cwd.as_deref().map_or(ctx.cwd.clone(), PathBuf::from);
                missing_write_warnings(&name, &tree, &b.files.write)
            });
            let briefed = brief.map(|b| {
                let tree = meta.cwd.as_deref().map_or(ctx.cwd.clone(), PathBuf::from);
                record_brief(
                    &ctx.session_dir,
                    &parent_agent,
                    &name,
                    &meta.agent,
                    &b,
                    &tree,
                )
            });
            let out = run(
                ctx,
                &name,
                &meta,
                &args.prompt,
                briefed.as_ref(),
                args.background,
                branch.as_deref(),
                editor,
            )
            .await?;
            let out = match notice {
                Some(n) => format!("{out}\n{n}"),
                None => out,
            };
            let out = if missing.is_empty() {
                out
            } else {
                format!("{out}\n{missing}")
            };
            Ok(match note {
                Some(note) => format!("{note}\n{out}"),
                None => out,
            })
        })
    }
}

/// One warning line per concrete (no glob metacharacter) `files.write` path missing under the
/// child's `tree` (design feedback-1210-fixes D5). Never refuses: a new file is fine.
fn missing_write_warnings(agent: &str, tree: &Path, write: &[String]) -> String {
    let mut lines = Vec::new();
    for p in write {
        if p.contains(['*', '?', '[', '{']) || tree.join(p).exists() {
            continue;
        }
        log(
            Level::Info,
            "agent: brief files.write path missing",
            json!({"op": "agent.brief.missing_write_path", "agent": agent, "path": p, "cwd": tree.display().to_string()}),
        );
        lines.push(format!(
            "warning: files.write path {p} does not exist (fine for a new file; check the name)"
        ));
    }
    lines.join("\n")
}

/// The orchestrator's `agent` (D8): the same tool with no `profile` property, so a per-call
/// profile cannot get around the ceiling or the owner; children resolve from `sub_agents.json`.
pub struct OrchestratorAgentTool;

impl Tool for OrchestratorAgentTool {
    /// Same as [`AgentTool`]: nested `brief` object = alias of the flat brief keys.
    fn aliases(&self) -> &'static [&'static str] {
        &["brief"]
    }

    fn example(&self) -> Option<Value> {
        Some(json!({"agent": "coder", "cwd": "new", "description": "Fix parser"})).map(
            |mut call| {
                if let (Some(c), Value::Object(b)) = (call.as_object_mut(), example_brief("new")) {
                    c.extend(b);
                }
                call
            },
        )
    }

    fn def(&self) -> ToolDef {
        let mut def = AgentTool.def();
        if let Some(props) = def.parameters["properties"].as_object_mut() {
            props.remove("profile");
        }
        def
    }

    fn call<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        AgentTool.call(input, ctx)
    }
}

/// MM.6: the gitignored files `<tree>/.worktreeinclude` lists, copied into the child's worktree
/// before it runs (`common::worktree_include`). A failure is logged; the child still starts.
fn copy_worktree_includes(name: &str, tree: &Path, wt: &Path) {
    match common::worktree_include::copy_includes(tree, wt) {
        Ok(copied) => log(
            Level::Info,
            "agent: worktree includes copied",
            json!({"op": "worktree.include", "agent": name, "dir": wt, "copied": copied.len(), "files": copied}),
        ),
        Err(error) => log(
            Level::Error,
            "agent: worktree includes not copied",
            json!({"op": "worktree.include", "agent": name, "source": tree, "dir": wt, "error": error, "next": "child starts without the includes"}),
        ),
    }
}

pub struct SendMessage;

impl Tool for SendMessage {
    fn example(&self) -> Option<Value> {
        Some(send_message_example(orchestrating()))
    }

    fn aliases(&self) -> &'static [&'static str] {
        &["brief"]
    }

    fn def(&self) -> ToolDef {
        let mut def = ToolDef {
            name: "send_message".into(),
            description: Some("Continue a sub-agent's session with a new message and return its answer. A browser agent resumes in the same tab with its logins; idle, it costs nothing: never kill it, reuse it for the same task and follow-ups on the same site instead of starting another. Without to/message: list this session's agents (name, status, profile, model).".into()),
            parameters: json!({
                "type": "object",
                "properties": {
                    "to": {"type": "string"},
                    "message": {"type": "string"},
                    "run_in_background": {"type": "boolean"}
                },
                "additionalProperties": false
            }),
        };
        add_brief_properties(&mut def.parameters["properties"]);
        def
    }

    fn call<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            // A blank `to`/`message` counts as absent here: `{"to": ""}` is a list request
            // (Gemini sends it, 2026-11-15).
            let blank = |key: &str| match input.get(key) {
                None | Some(Value::Null) => true,
                Some(Value::String(s)) => s.trim().is_empty(),
                Some(_) => false,
            };
            if blank("to")
                && blank("message")
                && blank("brief")
                && fold_flat_brief(&input).is_empty()
            {
                return Ok(json!({"agents": list(&ctx.session_dir)}).to_string());
            }
            let mut issues = Vec::new();
            let to = str_field(&input, "to", true, &mut issues);
            if let Some(issue) = to.as_deref().and_then(name_issue) {
                issues.push(("to".into(), issue));
            }
            let (message, brief_value) = prompt_or_brief(&input, "message", &mut issues);
            let background = bool_field(&input, "run_in_background", &mut issues);
            let (Some(to), Some(message)) = (to, message) else {
                return Err(invalid("send_message", &issues, None));
            };
            if !issues.is_empty() {
                return Err(invalid("send_message", &issues, None));
            }
            let Some(stored) = read_meta(&agent_dir(&ctx.session_dir, &to)) else {
                return Ok(error_message(format!(
                    "No agent \"{to}\": start it with agent first (send_message {{}} lists the existing ones)."
                )));
            };
            if let Some(id) = global().running_agent(&to) {
                return Ok(error_message(format!(
                    "Agent \"{to}\" is still running as {id}: wait for it with task_output first."
                )));
            }
            if let Some(refused) = super::notebook::closed_refusal(&ctx.session_dir, &to) {
                return Ok(refused);
            }
            if let Some(refused) = language_refusal(
                "send_message",
                &to,
                &task_text(&message, brief_value.as_ref()),
            ) {
                return Ok(refused);
            }
            let parent_def = parent_in(&ctx.session_dir);
            let parent_agent = parent_def.id.clone();
            let tree = stored.cwd.as_deref().map_or(ctx.cwd.clone(), PathBuf::from);
            let brief = match check_brief(
                &ctx.session_dir,
                &tree,
                &parent_agent,
                Some(&to),
                &stored.agent,
                brief_value.as_ref(),
            ) {
                Ok(b) => b,
                Err(refused) => return Ok(refused),
            };
            // Gate A (owner 2026-11-29): an orchestrator's resumed child runs the CURRENT mapping.
            // After `check_brief`: a refused call leaves `agent.json` and its Note untouched.
            let (meta, note) = if crate::roles::Role::of(&parent_def.id)
                == Some(crate::roles::Role::Orchestrator)
            {
                let ceiling = super::sub_agent_models::Ceiling::from_env();
                let mapping = super::sub_agent_models::load(&ctx.session_dir);
                let (meta, note) = remap_meta(&to, &stored, &parent_def, &ceiling, &mapping);
                if meta != stored {
                    let path = agent_dir(&ctx.session_dir, &to).join(META_FILE);
                    let written = serde_json::to_vec_pretty(&meta)
                        .map_err(std::io::Error::other)
                        .and_then(|bytes| std::fs::write(&path, bytes));
                    if let Err(e) = written {
                        log(
                            Level::Error,
                            "send_message: cannot rewrite agent.json",
                            json!({"op": "send_message", "outcome": "meta_write_failed", "name": to,
                                   "path": path.display().to_string(), "error": e.to_string(),
                                   "next": "run with the stored meta"}),
                        );
                        (stored, None)
                    } else {
                        (meta, note)
                    }
                } else {
                    (meta, note)
                }
            } else {
                (stored, None)
            };
            let editor = match editor_guard(ctx, &to, meta.read_only) {
                Ok(g) => g,
                Err(refused) => return Ok(error_message(refused)),
            };
            // In place the base is a tree snapshot: a revision starts from a fresh one, so paths
            // other items changed since the first spawn are not this child's diff (design
            // feedback-1210b D5).
            if let Some(base) = editor.as_ref().and_then(|g| g.base_tree()) {
                super::notebook::set_base_tree(&ctx.session_dir, &to, base);
            }
            super::notebook::on_message(&ctx.session_dir, &parent_agent, &to);
            let briefed = brief.map(|b| {
                let tree = meta.cwd.as_deref().map_or(ctx.cwd.clone(), PathBuf::from);
                record_brief(&ctx.session_dir, &parent_agent, &to, &meta.agent, &b, &tree)
            });
            // A resumed child keeps its worktree (`meta.cwd`) and its read-only flag.
            let out = run(
                ctx,
                &to,
                &meta,
                &message,
                briefed.as_ref(),
                background,
                None,
                editor,
            )
            .await?;
            Ok(match note {
                Some(note) => format!("{note}\n{out}"),
                None => out,
            })
        })
    }
}

/// `send_message {}` rows: name order, the running task id when one runs.
pub fn list(session_dir: &Path) -> Vec<Value> {
    let Ok(entries) = std::fs::read_dir(agents_dir(session_dir)) else {
        return Vec::new(); // silent-ok: no agents folder = no agents yet
    };
    let mut rows: Vec<(String, Value)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let meta = read_meta(&e.path())?;
            let session = crate::session::file_path(&e.path(), SESSION_ID);
            let last = crate::session::load(&session)
                .ok()
                .flatten()
                .and_then(|s| s.ended_at)
                .and_then(chrono::DateTime::from_timestamp_millis)
                .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
            let running = global().running_agent(&name);
            let mut row = json!({
                "name": name,
                "description": meta.description,
                "profile": if meta.profile.is_empty() { "(session default)" } else { meta.profile.as_str() },
                "model": meta.model,
                "status": if running.is_some() { "running" } else { "idle" },
            });
            if let Some(id) = running {
                row["taskId"] = Value::from(id);
            }
            if let Some(last) = last {
                row["lastAnswerAt"] = Value::from(last);
            }
            Some((name, row))
        })
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.into_iter().map(|(_, row)| row).collect()
}
