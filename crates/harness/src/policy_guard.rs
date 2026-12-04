//! Pre-call file guard (ROADMAP §Guard engine "Enforcement layers" 2, M2): before a role's
//! file tool runs, its path arguments go through `common::policy`. A write the role may not make
//! is refused (the orchestrator's stops the turn: [`crate::run`]); a read of a class the role may
//! not read is `[BLOCKED]`. `base3`/`browser` are not roles and never reach this module.
//! docs/orchestrator.md#guard-engine.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use common::policy::guidebook::{self, Action, Actor};
use common::policy::{self, Class, ClassCtx, Role, Scope, Verdict};
use serde_json::{Value, json};

use crate::log::Level;
use crate::tools::{ToolCtx, coerce_to_array, ignore, log, paths};

/// Prefix of a refused write's tool result.
pub const VIOLATION: &str = "[POLICY_VIOLATION]";
/// Tool result of the calls after a hard stop in the same model response.
pub const NOT_RUN: &str = "[POLICY_VIOLATION] not run: the turn was stopped";
/// Tool result of the calls after a soft block in the same model response (design Schemas 1b).
pub const SKIPPED: &str = r#"[NOT_RUN] {"status":"skipped","cause":"an earlier call in this response was refused","retry":"re-plan; call again only if still needed"}"#;
/// Env: `[orchestrator] soft_block`, set by the bot; `0`/`false` = every refusal stops the turn.
pub const SOFT_ENV: &str = "SAENGHARNESS_POLICY_SOFT";
/// The [`Step::Hard`] cause when [`SOFT_ENV`] turned soft blocking off.
pub const SOFT_OFF: &str = "soft_block_off";
/// `<session dir>/orchestrator/soft_blocks.jsonl`: this run's soft blocks (a child's attestation).
pub const SOFT_FILE: &str = "soft_blocks.jsonl";
/// `<session dir>/orchestrator/violations.jsonl`.
pub const VIOLATIONS_DIR: &str = "orchestrator";
pub const VIOLATIONS_FILE: &str = "violations.jsonl";
/// The pre-call file guard's layer number (ROADMAP enforcement layers).
pub const LAYER: u8 = 2;
/// Floor of both strike limits: a configured count below it reads as it (owner 2026-12-02,
/// design orchestrator-open-shell D1).
pub const STRIKE_FLOOR: u32 = 7;
/// Default of `[orchestrator] strikes_before_owner` when [`STRIKES_ENV`] is unset or unreadable.
pub const STRIKES_BEFORE_OWNER: u32 = STRIKE_FLOOR;
/// Env: `[orchestrator] strikes_before_owner`, set by the bot (O.M4 reads it here).
pub const STRIKES_ENV: &str = "SAENGHARNESS_POLICY_STRIKES";
/// `input` cap in a violation line.
const INPUT_CAP: usize = 2_000;
/// A child's `next` (design role-guidebook D3/D4): it reports the block, its caller routes it.
pub const REPORT_BLOCKED: &str =
    "report_blocked: report this block in your SAENGHARNESS_REPORT blocked field; do not retry";
/// Failed `agent` calls in one turn at which a soft block's delegation `next` becomes the
/// `capability_gap` gate instead ([`soft_block`]): delegating again is not credible once this
/// turn's own agent calls failed this often (docs/llm-feedback-triage.md item 29 #5).
pub const AGENT_FAILS_GAP: u32 = 3;

/// Who may do a refused action and what the refused caller does next (design role-guidebook D3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// `guidebook::authorized(action)`, least-privileged first.
    pub authorized: Vec<Actor>,
    /// `report_blocked: ...` (a child), a delegation line (`delegate. ...`), a revision to the
    /// owning agent, `use <tool>`, `capability_gap: ...` (owner only or nobody), or the caller's
    /// own fix when it alone is authorized.
    pub next: String,
}

impl Route {
    /// Actor ids: `["writer", "coder"]`.
    pub fn ids(&self) -> Vec<String> {
        self.authorized.iter().map(|a| a.id()).collect()
    }

    /// `authorized: [writer, coder]; next: <next>` (text refusals).
    pub fn text(&self) -> String {
        format!(
            "authorized: [{}]; next: {}",
            self.ids().join(", "),
            self.next
        )
    }
}

/// The orchestrator's delegation line to `role`.
fn delegate(role: Role) -> String {
    match role {
        Role::Scout | Role::Reviewer => format!(
            "delegate. For new work: agent {{agent: \"{}\", read_only: true, brief: {{work_item, kind: \"new\", goal, files: {{read}}, acceptance, report}}}}.",
            role.id()
        ),
        _ => format!(
            "delegate. For new work: agent {{agent: \"{}\", cwd: \"new\", brief: {{work_item, kind: \"new\", goal, files: {{read, write}}, acceptance, report}}}}.",
            role.id()
        ),
    }
}

/// The `capability_gap` next: nobody may do `action`, so the orchestrator raises the gate.
fn capability_gap(action: &Action) -> String {
    format!(
        "capability_gap: no role may do `{}` (checked: {}); end your reply with a SAENGHARNESS_GATE line of kind capability_gap naming the action, the roles checked and the harness change needed",
        action.key(),
        Role::ALL.map(Role::id).join(", ")
    )
}

/// The route of `action` refused to `caller`. A child gets [`REPORT_BLOCKED`]. The orchestrator
/// gets, in order: the revision to the owner agent of an active Notebook item whose write scope
/// holds one of `targets` (`session_dir` given), the delegation to the first authorized actor
/// that is not itself, `use <tool>`, or `capability_gap` (owner only or nobody).
pub fn route(
    action: &Action,
    caller: Role,
    session_dir: Option<&Path>,
    targets: &[String],
) -> Route {
    let authorized = guidebook::authorized(action, &|r, name| crate::roles::spec(r).offers(name));
    let me = Actor::Role(caller);
    let next = if !caller.top_level() {
        REPORT_BLOCKED.to_owned()
    } else if let Some(line) =
        session_dir.and_then(|d| crate::tools::notebook::owner_revision(d, targets))
    {
        line
    } else {
        match authorized.iter().find(|a| **a != me) {
            Some(Actor::Role(r)) => delegate(*r),
            Some(Actor::Browser) => {
                "delegate. agent {agent: \"browser\", prompt: \"<the whole task>\"}.".into()
            }
            Some(Actor::Tool(t)) => format!("use {t}"),
            None if authorized.contains(&me) => format!(
                "you are the authorized actor ({}): fix the cause this refusal names, then call again once",
                caller.id()
            ),
            Some(Actor::Owner) | None => capability_gap(action),
        }
    };
    Route { authorized, next }
}

/// The guarded action a refusal stands for: a shell refusal by its reason (the
/// `guidebook::GUARD_ROUTES` kind), else a write of its first class.
pub fn refusal_action(refusal: &Refusal) -> Action<'static> {
    let r = refusal.reason.as_str();
    let shell = |kind: &'static str| Action::Guard {
        id: policy::GUARD_SHELL,
        kind,
    };
    if let Some(kind) = refusal.kind {
        return shell(kind);
    }
    if refusal.layer >= 3 {
        // ponytail: fallback for a refusal without a kind (an old violations line, a layer 4-5
        // ref violation): keyed on `common::rule_hook::r7` reason wording.
        let kind = if r.contains("never deploys") {
            Some("shell:deploy")
        } else if r.contains("with symbolic-ref") {
            Some("shell:symbolic_ref")
        } else if r.contains(common::rule_hook::NON_SOLO_PUSH) {
            Some("shell:push_main_non_solo")
        } else if r.contains("no role resets main") {
            Some("shell:main_rewrite")
        } else if r.contains("force-pushes")
            || r.contains("rewrites history")
            || r.contains("no role moves, renames or deletes main")
        {
            Some("shell:force_push")
        } else if r.contains("no role pushes to main") || r.contains("no role merges into main") {
            Some("shell:push_main")
        } else if r.contains("never pushes; its caller") {
            Some("shell:child_push")
        } else if r.contains("only in its own worktree") || r.contains("runs git in another repo") {
            Some("shell:child_git_redirected")
        } else if r.contains("interactive/--exec rebase") {
            Some("shell:child_rebase_exec")
        } else if r.starts_with("full_shell") {
            Some("shell:full_shell_form")
        } else if r.contains(" role never ") || r.contains("may not create or move refs") {
            Some("shell:child_ref_change")
        } else {
            None
        };
        if let Some(kind) = kind {
            return shell(kind);
        }
    }
    match refusal.classes.first() {
        Some(class) => Action::Write(*class),
        None => shell("shell:write_class"),
    }
}

/// [`route`] of a `guidebook::GUARD_ROUTES` kind of guard `id` (no path targets). `caller` =
/// the refused agent's role; `None` (a non-role top-level agent such as `base3`) is routed as the
/// orchestrator.
pub fn guard_route(id: &str, kind: &str, caller: Option<Role>) -> Route {
    route(
        &Action::Guard { id, kind },
        caller.unwrap_or(Role::Orchestrator),
        None,
        &[],
    )
}

/// [`route`] of a refusal for its own role.
pub fn refusal_route(refusal: &Refusal, session_dir: Option<&Path>) -> Route {
    route(
        &refusal_action(refusal),
        refusal.role,
        session_dir,
        &refusal.paths,
    )
}

/// A write the guard refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub role: Role,
    pub tool: String,
    /// Root-relative posix paths (absolute when outside the root).
    pub paths: Vec<String>,
    pub classes: Vec<Class>,
    pub reason: String,
    /// `GUARD_ROUTES` kind id (`shell:push_main`) from `common::rule_hook::r7::ShellHit::kind`;
    /// `None` = routed by reason wording, else by its first class.
    pub kind: Option<&'static str>,
    /// Enforcement layer (ROADMAP §Enforcement layers): [`LAYER`] = 2 for this module's refusals;
    /// 3-5 come from `shell_guard` (M3).
    pub layer: u8,
    /// The denied change was undone (layers 4-5); `false` = nothing was written.
    pub restored: bool,
    /// The restore failed (verify or file lock): the thread needs the owner.
    pub quarantined: bool,
}

/// The `policy_violation` event of a refusal (`classes` = its ids, `strike` = its line, `soft` =
/// the turn goes on).
pub fn event(
    refusal: &Refusal,
    classes: Vec<String>,
    strike: u32,
    soft: bool,
    repeat: u32,
    of: u32,
) -> crate::events::Event {
    crate::events::Event::PolicyViolation {
        role: refusal.role.id().into(),
        tool: refusal.tool.clone(),
        paths: refusal.paths.clone(),
        classes,
        layer: refusal.layer,
        strike,
        restored: refusal.restored,
        quarantined: refusal.quarantined,
        soft,
        fingerprint: fingerprint(refusal),
        repeat,
        of,
    }
}

/// [`SOFT_ENV`]'s value: unset or anything but `0`/`false` = soft blocking on.
pub fn parse_soft(raw: Option<&str>) -> bool {
    !raw.is_some_and(|r| matches!(r.trim().to_ascii_lowercase().as_str(), "0" | "false"))
}

/// The ladder's answer for one refusal (design Part 1 Flow 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The call is refused, the turn goes on.
    Soft,
    /// The turn stops; the cause: `strike_limit`, `quarantine`, `evasion`, `turn_end_repeat`,
    /// `soft_block_off`.
    Hard(&'static str),
}

/// What one process remembers of this turn's refusals: refused targets and turn-end catches.
#[derive(Debug, Default)]
pub struct TurnLedger {
    refused: std::collections::HashMap<String, u32>,
    turn_end_catches: u32,
    /// Failed `agent` calls this turn ([`TurnLedger::note_agent_result`]).
    pub agent_fails: u32,
}

/// `path` as a target key part: posix, no `./`, lower case (a Windows path is case-blind).
fn norm_path(path: &str) -> String {
    let p = path.trim().replace('\\', "/").to_lowercase();
    p.trim_start_matches("./").to_owned()
}

/// One key per refused target: `role|class|path`; no path = `role|guard|reason`. Never the command.
fn target_keys(refusal: &Refusal) -> Vec<String> {
    let role = refusal.role.id();
    if refusal.paths.is_empty() {
        let guard = crate::shell_guard::guard_id(refusal);
        return vec![format!("{role}|{guard}|{}", refusal.reason)];
    }
    let mut keys: Vec<String> = refusal
        .paths
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let class = refusal.classes.get(i).or(refusal.classes.first());
            let class = class.map_or("unknown", |c| c.id());
            format!("{role}|{class}|{}", norm_path(p))
        })
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

/// First 12 hex of sha256 over the refusal's sorted target keys (guard and command left out, so a
/// file-tool refusal and a later shell write of the same path match).
pub fn fingerprint(refusal: &Refusal) -> String {
    sha256_hex(target_keys(refusal).join("\n").as_bytes())[..12].to_owned()
}

impl TurnLedger {
    /// Records `refusal`; returns its repeat (1 = the first refusal of these targets this turn).
    pub fn note(&mut self, refusal: &Refusal) -> u32 {
        if refusal.tool == crate::shell_guard::TURN_END {
            self.turn_end_catches += 1;
        }
        target_keys(refusal)
            .into_iter()
            .map(|k| {
                let n = self.refused.entry(k).or_default();
                *n += 1;
                *n
            })
            .max()
            .unwrap_or(1) // silent-ok: target_keys is never empty
    }

    /// Counts a failed `agent` call: `output` is its tool result, and the tools' one error shape
    /// ([`crate::efficiency::has_error_message`]) is what makes it a failure.
    pub fn note_agent_result(&mut self, tool: &str, output: &str) {
        if tool == "agent" && crate::efficiency::has_error_message(output) {
            self.agent_fails += 1;
        }
    }

    /// Counts an `agent` call that never ran: its arguments or keys were refused before the tool
    /// (`run.rs` `Dispatch::Invalid`), so no tool result exists to read.
    pub fn note_agent_invalid(&mut self) {
        self.agent_fails += 1;
    }

    fn seen(&self, refusal: &Refusal) -> bool {
        target_keys(refusal)
            .iter()
            .any(|k| self.refused.contains_key(k))
    }
}

/// Soft or hard for a refusal at `strike` of `of`, before [`TurnLedger::note`] records it.
pub fn ladder(ledger: &TurnLedger, refusal: &Refusal, strike: u32, of: u32) -> Step {
    if refusal.quarantined {
        Step::Hard("quarantine")
    } else if strike >= of {
        Step::Hard("strike_limit")
    } else if refusal.layer >= 4 && ledger.seen(refusal) {
        Step::Hard("evasion")
    } else if refusal.tool == crate::shell_guard::TURN_END && ledger.turn_end_catches > 0 {
        Step::Hard("turn_end_repeat")
    } else {
        Step::Soft
    }
}

/// The strike count that stops `role`'s turn: the orchestrator's [`strikes_before_owner`], a
/// child's [`child_strikes`].
pub fn strike_limit(role: Role) -> u32 {
    if role.top_level() {
        strikes_before_owner()
    } else {
        child_strikes()
    }
}

/// Lower-case hex sha256 of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The soft block's tool result (design Schemas 1): the call refused, the turn goes on.
pub fn guard_blocked(
    refusal: &Refusal,
    strike: u32,
    of: u32,
    repeat: u32,
    session_dir: &Path,
) -> String {
    soft_block(refusal, strike, of, repeat, session_dir, 0)
}

/// [`guard_blocked`] for a turn that already lost `agent_fails` `agent` calls: from
/// [`AGENT_FAILS_GAP`] on an orchestrator's delegation `next` becomes the `capability_gap` gate.
pub fn soft_block(
    refusal: &Refusal,
    strike: u32,
    of: u32,
    repeat: u32,
    session_dir: &Path,
    agent_fails: u32,
) -> String {
    let route = refusal_route(refusal, Some(session_dir));
    let authorized = route.ids();
    let mut next = route.next;
    let escalate =
        refusal.role.top_level() && agent_fails >= AGENT_FAILS_GAP && next.starts_with("delegate");
    if escalate {
        log(
            Level::Info,
            &format!("op=policy.route_override reason=agent_fails n={agent_fails}"),
            json!({"role": refusal.role.id(), "tool": refusal.tool, "next": "capability_gap"}),
        );
        next = format!(
            "{} (this turn's agent calls failed {agent_fails} times)",
            capability_gap(&refusal_action(refusal))
        );
    }
    // The orchestrator's `do_instead` is its route; a child's is its own rule.
    let do_instead = if refusal.role.top_level() {
        next.clone()
    } else {
        "stay inside your write scope; a change it does not cover goes in your report for your caller to decide".into()
    };
    let mut body = json!({
        "status": "guard_blocked",
        "tool": refusal.tool,
        "targets": refusal.paths.iter().take(common::text::PATH_CAP).collect::<Vec<_>>(),
        "targets_more": refusal.paths.len().saturating_sub(common::text::PATH_CAP),
        "class": class_list(&dedup(&refusal.classes)),
        "rule": refusal.reason,
        "state": crate::shell_guard::state_line(refusal),
        "strike": strike,
        "of": of,
        "repeat": repeat,
        "retry": "never_same_target",
        "do_instead": do_instead,
        "turn": "continues",
        "authorized": authorized,
        "next": next,
    });
    // Present only when one more refusal is hard whatever its target (the strike limit).
    if strike + 1 >= of {
        body["warning"] = json!("one more refusal this turn ends the turn");
    }
    tagged(refusal, &body, strike)
}

/// The hard stop's tool result (design Schemas 1c); `cause` = the [`Step::Hard`] cause.
pub fn circuit_open(refusal: &Refusal, cause: &str, strike: u32, of: u32) -> String {
    let route = refusal_route(refusal, None);
    let body = json!({
        "status": "circuit_open",
        "cause": cause,
        "strike": strike,
        "of": of,
        "turn": "stopped",
        "next": "the owner decides on a card; do not repeat this action",
        "authorized": route.ids(),
        "route": route.next,
    });
    tagged(refusal, &body, strike)
}

/// A hard stop's tool result: [`circuit_open`] with soft blocking on; with it off
/// (`SAENGHARNESS_POLICY_SOFT=0`) today's [`refusal_output`] for every cause (rollback).
pub fn hard_output(refusal: &Refusal, cause: &str, strike: u32, of: u32, soft_on: bool) -> String {
    if soft_on {
        circuit_open(refusal, cause, strike, of)
    } else {
        refusal_output(refusal, strike)
    }
}

fn tagged(refusal: &Refusal, body: &Value, strike: u32) -> String {
    format!(
        "{VIOLATION} {body} (strike {strike}) {}",
        policy::guard_tag(crate::shell_guard::guard_id(refusal))
    )
}

fn dedup(classes: &[Class]) -> Vec<Class> {
    let mut out: Vec<Class> = Vec::new();
    for c in classes {
        if !out.contains(c) {
            out.push(*c);
        }
    }
    out
}

/// `<session dir>/orchestrator/soft_blocks.jsonl`.
pub fn soft_file(session_dir: &Path) -> PathBuf {
    session_dir.join(VIOLATIONS_DIR).join(SOFT_FILE)
}

/// A run starts: the previous run's soft blocks are dropped (the file holds this run's only).
pub fn clear_soft(session_dir: &Path) {
    let file = soft_file(session_dir);
    if let Err(e) = std::fs::remove_file(&file)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log(
            Level::Error,
            "policy: soft blocks not cleared",
            json!({"path": file.display().to_string(), "error": e.to_string(), "next": "an older run's soft blocks may show in this run's attestation"}),
        );
    }
}

/// Appends one soft block of this run (read by a caller's attestation, [`soft_blocks`]).
pub fn record_soft(session_dir: &Path, refusal: &Refusal, strike: u32, of: u32, repeat: u32) {
    let line = json!({
        "tool": refusal.tool,
        "paths": refusal.paths,
        "classes": refusal.classes.iter().map(|c| c.id()).collect::<Vec<_>>(),
        "layer": refusal.layer,
        "kind": refusal.kind,
        "reason": refusal.reason,
        "guard": crate::shell_guard::guard_id(refusal),
        "strike": strike,
        "of": of,
        "repeat": repeat,
        "fingerprint": fingerprint(refusal),
    });
    if let Err(e) = append_line(&soft_file(session_dir), &line) {
        log(
            Level::Error,
            "policy: soft block not recorded",
            json!({"path": soft_file(session_dir).display().to_string(), "error": e.to_string(), "strike": strike, "next": "the caller's attestation misses it"}),
        );
    }
}

/// This run's soft blocks, one line each: `strike 1/2 [guard: shell] run_terminal_command on
/// src/x.rs (class: source)`. Unreadable lines are skipped.
pub fn soft_blocks(session_dir: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(soft_file(session_dir)).unwrap_or_default(); // silent-ok: no file = no soft block
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok()) // silent-ok: a torn line is skipped
        .map(|v| {
            let list = |k: &str| {
                v[k].as_array()
                    .map(|a| {
                        common::text::cap_list(
                            &a.iter().filter_map(Value::as_str).collect::<Vec<_>>(),
                        )
                    })
                    .unwrap_or_default() // silent-ok: absent = empty
            };
            format!(
                "strike {}/{} [guard: {}] {} on {} (class: {})",
                v["strike"],
                v["of"],
                v["guard"].as_str().unwrap_or("?"),
                v["tool"].as_str().unwrap_or("?"),
                list("paths"),
                list("classes")
            )
        })
        .collect()
}

fn append_line(file: &Path, line: &Value) -> std::io::Result<()> {
    file.parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(file)
        })
        .and_then(|mut f| writeln!(f, "{line}"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Judgement {
    Run,
    /// A read refused: the tool result.
    Blocked(String),
    Refused(Refusal),
}

/// The thread session dirs a role's paths are judged against: this run's session dir and, for a
/// child (`<parent>/agents/<name>`), the parent's.
pub fn state_dirs(session_dir: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![paths::normalize(session_dir)];
    let parent = session_dir.parent();
    if parent
        .and_then(Path::file_name)
        .is_some_and(|n| n == crate::tools::agents::AGENTS_DIR)
        && let Some(thread) = parent.and_then(Path::parent)
    {
        dirs.push(paths::normalize(thread));
    }
    dirs
}

/// First line of an existing file (the shebang sniff); `None` when it cannot be read.
pub(crate) fn first_line(path: &Path) -> Option<String> {
    let mut buf = [0u8; 256];
    let mut file = std::fs::File::open(path).ok()?; // silent-ok: a missing file has no shebang
    let n = file.read(&mut buf).ok()?; // silent-ok: an unreadable file has no shebang
    String::from_utf8_lossy(&buf[..n])
        .lines()
        .next()
        .map(str::to_owned)
}

/// What the tool's path arguments are, by tool: `(path, is a dir arg)`. Unknown tool = none.
fn path_args(tool: &str, input: &Value) -> Vec<String> {
    let text = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    match tool {
        "write_file" | "str_replace" => text("path").into_iter().collect(),
        "glob" => text("cwd").into_iter().collect(),
        "code_search" => text("cwd").or_else(|| text("path")).into_iter().collect(),
        "read_files" => {
            let base = text("cwd");
            let Some(Value::Array(entries)) = coerce_to_array(input.get("paths").cloned()) else {
                return Vec::new(); // silent-ok: the tool reports a bad `paths` itself
            };
            entries
                .iter()
                .filter_map(|e| match e {
                    Value::String(s) => Some(s.clone()),
                    Value::Object(o) => o.get("path").and_then(Value::as_str).map(str::to_owned),
                    _ => None,
                })
                .filter(|p| !p.is_empty())
                .map(|p| match &base {
                    Some(base) => Path::new(base).join(&p).to_string_lossy().into_owned(),
                    None => p,
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// `path` as shown in a result and a violation line.
fn shown(ctx: &ToolCtx, path: &str) -> String {
    paths::posix(&paths::resolve(&ctx.cwd, path).display)
}

/// The class of `path` under `ctx` (gitignore from the repo's ignore files, shebang sniff).
pub fn class_of(ctx: &ToolCtx, path: &str) -> Class {
    let state = state_dirs(&ctx.session_dir);
    let ignored = |rel: &str| ignore::is_file_ignored(&ctx.cwd, rel, false);
    let class_ctx = ClassCtx {
        state_dirs: &state,
        ignored: Some(&ignored),
        first_line: Some(&first_line),
    };
    Class::of(&ctx.cwd, Path::new(path), &class_ctx)
}

/// The guard's answer for one call of `role` (input already parsed and key-checked).
pub fn judge(
    role: Role,
    tool: &str,
    input: &Value,
    ctx: &ToolCtx,
    scope: Option<&Scope>,
) -> Judgement {
    let args = path_args(tool, input);
    if matches!(tool, "write_file" | "str_replace") {
        let state = state_dirs(&ctx.session_dir);
        let ignored = |rel: &str| ignore::is_file_ignored(&ctx.cwd, rel, false);
        let class_ctx = ClassCtx {
            state_dirs: &state,
            ignored: Some(&ignored),
            first_line: Some(&first_line),
        };
        for path in &args {
            if let Verdict::Deny { class, reason } =
                policy::check(role, &ctx.cwd, Path::new(path), scope, &class_ctx)
            {
                return Judgement::Refused(Refusal {
                    role,
                    tool: tool.to_owned(),
                    paths: vec![shown(ctx, path)],
                    classes: vec![class],
                    reason,
                    kind: None,
                    layer: LAYER,
                    restored: false,
                    quarantined: false,
                });
            }
        }
        return Judgement::Run;
    }
    for path in &args {
        if let Some(blocked) = read_refusal(role, ctx, path) {
            log(
                Level::Info,
                "policy: read refused",
                json!({"op": tool, "role": role.id(), "path": shown(ctx, path), "class": class_of(ctx, path).id(), "next": "tool not run"}),
            );
            return Judgement::Blocked(blocked);
        }
    }
    Judgement::Run
}

/// `[BLOCKED] policy: <class> files are not readable by the <role> role; authorized: [..];
/// next: ..`, or `None` = readable. Also judges a `send_file` marker's path
/// (`send_file::deliver_as`).
pub fn read_refusal(role: Role, ctx: &ToolCtx, path: &str) -> Option<String> {
    let class = class_of(ctx, path);
    match policy::check_read(role, class) {
        Verdict::Deny { reason, .. } => Some(format!(
            "{} policy: {reason}; {} {}",
            crate::tools::files::BLOCKED,
            route(&Action::Read(class), role, None, &[]).text(),
            policy::guard_tag(policy::GUARD_FILE_READ)
        )),
        _ => None,
    }
}

/// The refused call's tool result.
pub fn refusal_output(refusal: &Refusal, strike: u32) -> String {
    format!(
        "{VIOLATION} {} on {} refused (class: {}): {}. {} (strike {strike}). {}. {}",
        refusal.tool,
        common::text::cap_list(&refusal.paths),
        class_list(&refusal.classes),
        refusal.reason,
        capitalized(&crate::shell_guard::state_line(refusal)),
        capitalized(&refusal_route(refusal, None).text()),
        policy::guard_tag(crate::shell_guard::guard_id(refusal))
    )
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default() // silent-ok: an empty text stays empty
}

fn class_list(classes: &[Class]) -> String {
    classes
        .iter()
        .map(|c| c.id())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The one-line summary on stderr (`error: policy violation: <line>`) and in the run output.
pub fn one_line(refusal: &Refusal, strike: u32) -> String {
    format!(
        "{} on {} (class: {}): {} (strike {strike})",
        refusal.tool,
        common::text::cap_list(&refusal.paths),
        class_list(&refusal.classes),
        refusal.reason
    )
}

/// The strike count that stops the thread for the owner (M4 reads `[orchestrator]
/// strikes_before_owner` here).
pub fn strikes_before_owner() -> u32 {
    parse_strikes(std::env::var(STRIKES_ENV).ok().as_deref()) // silent-ok: unset env = the default
}

/// A parsed strike count: [`STRIKE_FLOOR`]..=100, one WARN when the floor raised it.
fn floored(op: &'static str, env: &'static str, value: u32) -> u32 {
    if value >= STRIKE_FLOOR {
        return value.min(100);
    }
    tracing::warn!(
        op = op,
        env = env,
        value = value,
        floor = STRIKE_FLOOR,
        next = "floor used",
        "policy: strike limit below the floor; floor used"
    );
    STRIKE_FLOOR
}

/// [`STRIKES_ENV`]'s value as a strike count: [`STRIKE_FLOOR`]..=100; unset = the default;
/// unparsable = the default plus one WARN.
pub fn parse_strikes(raw: Option<&str>) -> u32 {
    let Some(raw) = raw else {
        return STRIKES_BEFORE_OWNER;
    };
    match raw.trim().parse::<u32>() {
        Ok(n) => floored("policy.strikes", STRIKES_ENV, n),
        Err(error) => {
            tracing::warn!(op = "policy.strikes", env = STRIKES_ENV, value = raw, %error, default = STRIKES_BEFORE_OWNER, "policy: strikes env unreadable; default used");
            STRIKES_BEFORE_OWNER
        }
    }
}

/// Default of `[orchestrator] child_strikes` when [`CHILD_STRIKES_ENV`] is unset or unreadable.
pub const CHILD_STRIKES_DEFAULT: u32 = STRIKE_FLOOR;
/// Env: `[orchestrator] child_strikes`, set by the bot; the children inherit it.
pub const CHILD_STRIKES_ENV: &str = "SAENGHARNESS_POLICY_CHILD_STRIKES";

/// A child's strike count that ends its turn and refuses `send_message` to it.
pub fn child_strikes() -> u32 {
    parse_child_strikes(std::env::var(CHILD_STRIKES_ENV).ok().as_deref()) // silent-ok: unset env = the default
}

/// [`CHILD_STRIKES_ENV`]'s value as a strike count: [`STRIKE_FLOOR`]..=100; unset = the
/// default; unparsable = the default plus one WARN.
pub fn parse_child_strikes(raw: Option<&str>) -> u32 {
    let Some(raw) = raw else {
        return CHILD_STRIKES_DEFAULT;
    };
    match raw.trim().parse::<u32>() {
        Ok(n) => floored("policy.child_strikes", CHILD_STRIKES_ENV, n),
        Err(error) => {
            tracing::warn!(op = "policy.child_strikes", env = CHILD_STRIKES_ENV, value = raw, %error, default = CHILD_STRIKES_DEFAULT, "policy: child strikes env unreadable; default used");
            CHILD_STRIKES_DEFAULT
        }
    }
}

/// The `<system>` note body saved after a violation (ROADMAP warning payload). Its parts come
/// from the milestone that owns them: `Detected by` + `State` = `shell_guard` (M3), the strike
/// count = [`strikes_before_owner`] (M4), `Do instead` = `notebook` (M5). A child role (M6) gets
/// its own rule and advice. `stopped` = the turn was stopped (hard); `false` = a soft turn-end
/// note, the turn goes on (P1). `soft_on` = soft blocking on; off (`SAENGHARNESS_POLICY_SOFT=0`)
/// keeps today's closing sentence (rollback).
pub fn warning(
    refusal: &Refusal,
    strike: u32,
    session_dir: &Path,
    stopped: bool,
    soft_on: bool,
) -> String {
    if !refusal.role.top_level() {
        let turn = if stopped {
            "Your turn was stopped by the system; your caller sees this violation."
        } else {
            "Your turn goes on; your caller sees this block in your report's attestation."
        };
        return format!(
            "[POLICY VIOLATION — strike {strike} of {limit}]\n\
             Role: {role}. Blocked: {tool} on {paths} (class: {classes}): {reason}.\n\
             Detected by: {detected}. State: {state}.\n\
             {turn}\n\
             Rule: write only the file classes your role may write, only inside your brief's files.write globs.\n\
             Do instead: when your caller resumes you, stay inside your write scope; a change it does not cover goes in your report for your caller to decide.\n\
             Route: {route}.\n\
             Strike {limit} ends this session: your caller closes it and briefs a new agent.",
            route = refusal_route(refusal, Some(session_dir)).text(),
            limit = child_strikes(),
            role = refusal.role.id(),
            tool = refusal.tool,
            paths = common::text::cap_list(&refusal.paths),
            classes = class_list(&refusal.classes),
            reason = refusal.reason,
            detected = crate::shell_guard::detected_by(refusal.layer),
            state = crate::shell_guard::state_line(refusal),
        );
    }
    let turn = if stopped {
        "Your turn was stopped by the system and resumed with this note."
    } else {
        "The change was undone and your turn goes on with this note."
    };
    let of = strikes_before_owner();
    // Only what is true for the next refusal: below N-1 a layer 2/3 repeat stays soft (ladder).
    let next = if !soft_on {
        "Each further strike stops the turn again.".to_owned()
    } else if strike + 1 >= of {
        "The next refusal stops the turn.".to_owned()
    } else {
        format!(
            "A write of this target caught only after it ran (a shell side effect, a commit) stops the turn; at strike {of}/{of} the turn stops."
        )
    };
    format!(
        "[POLICY VIOLATION — strike {strike} of {of}]\n\
         Role: {role}. Blocked: {tool} on {paths} (class: {classes}).\n\
         Detected by: {detected}. State: {state}.\n\
         {turn}\n\
         Rule: the orchestrator never changes source, test, script, build, schema or CI files — not with file tools, not through the shell, not through git.\n\
         Do instead: {instead}\n\
         Authorized: [{authorized}].\n\
         {next} Strike {of} stops the thread and asks the owner.",
        authorized = refusal_route(refusal, None).ids().join(", "),
        role = refusal.role.id(),
        tool = refusal.tool,
        paths = common::text::cap_list(&refusal.paths),
        classes = class_list(&refusal.classes),
        detected = crate::shell_guard::detected_by(refusal.layer),
        state = crate::shell_guard::state_line(refusal),
        instead = crate::tools::notebook::do_instead(session_dir, refusal),
    )
}

/// The input as it goes into a violation line: secrets redacted, capped.
fn redacted_input(input: &Value) -> String {
    let text = input.to_string();
    let (text, _) = common::redact::scrub(&common::redact::global().redact(&text));
    text.chars().take(INPUT_CAP).collect()
}

/// `<session dir>/orchestrator/violations.jsonl`.
pub fn violations_file(session_dir: &Path) -> PathBuf {
    session_dir.join(VIOLATIONS_DIR).join(VIOLATIONS_FILE)
}

/// The newest violation line of `session_dir` (`None` = none or unreadable): a child's result
/// to its orchestrator carries its fields (ROADMAP §Kill-switch, M6).
pub fn last_violation(session_dir: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(violations_file(session_dir)).ok()?; // silent-ok: no file = no violation
    let line = text.lines().rev().find(|l| !l.trim().is_empty())?;
    serde_json::from_str(line).ok() // silent-ok: a torn last line reads as none; the run output still says violation
}

/// Lines already in the file + 1.
pub fn next_strike(session_dir: &Path) -> u32 {
    let lines = std::fs::read_to_string(violations_file(session_dir))
        .map(|t| t.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0); // silent-ok: no file yet = no strike before this one
    lines as u32 + 1
}

/// Appends the violation line; returns the strike it records. A failed write is logged and the
/// strike still returned (the turn stops either way).
pub fn record(
    session_dir: &Path,
    role: Role,
    agent: &str,
    refusal: &Refusal,
    input: &Value,
) -> u32 {
    let strike = next_strike(session_dir);
    let line = json!({
        "ts": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "role": role.id(),
        "agent": agent,
        "layer": refusal.layer,
        "kind": refusal.kind,
        "reason": refusal.reason,
        "tool": refusal.tool,
        "input": redacted_input(input),
        "paths": refusal.paths,
        "classes": refusal.classes.iter().map(|c| c.id()).collect::<Vec<_>>(),
        "restored": refusal.restored,
        "quarantined": refusal.quarantined,
        "strike": strike,
    });
    let file = violations_file(session_dir);
    if let Err(e) = append_line(&file, &line) {
        log(
            Level::Error,
            "policy: violation not recorded",
            json!({"path": file.display().to_string(), "error": e.to_string(), "strike": strike, "next": "turn handled as a violation anyway"}),
        );
    }
    strike
}

/// The scope from env `SAENGHARNESS_POLICY_SCOPE` (`policy::SCOPE_ENV`): unset/blank = `None`;
/// unparsable = an empty scope (fail closed: no scoped write passes) plus an ERROR line.
pub fn scope_from(raw: Option<&str>) -> Option<Scope> {
    let raw = raw.map(str::trim).filter(|r| !r.is_empty())?;
    match Scope::parse(raw) {
        Ok(scope) => Some(scope),
        Err(e) => {
            log(
                Level::Error,
                "policy: scope unreadable",
                json!({"env": policy::SCOPE_ENV, "error": e, "next": "empty scope, every scoped write refused"}),
            );
            Scope::parse("{}").ok() // silent-ok: the empty object always parses
        }
    }
}
