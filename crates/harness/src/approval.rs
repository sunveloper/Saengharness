//! Owner approval card, harness side (docs/designs/anvil-soft-block-and-approval.md Part 2,
//! Lifecycle 1-6): an ask-tier call waits in this process for the owner's decision through the
//! shared file protocol (`common::approval`) and answers one of the machine-readable outcomes.
//!
//! One [`Gate`] per turn, registered under the turn's session dir ([`open`]); `run.rs` dispatch
//! (generic `tool:<name>` keys, `request_tool`) reaches it with [`gate`].
//! ponytail: events go to this process's stdout as JSON lines ([`Settings::sink`]), not through
//! `Host` (its exhaustive event matchers stay as they are); only `--json` turns ask (the bot).

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use common::approval::{self as proto, Decided, Decision, DecisionKind, Request};
use serde_json::{Value, json};

use crate::events::ApprovalEvent;
use crate::log::Level;
use crate::tools::log;

/// Comma list of the ask-tier keys (`bundle:browser,bundle:roblox`); unset = none (today).
pub const APPROVAL_TOOLS_ENV: &str = "SAENGHARNESS_APPROVAL_TOOLS";
/// Args preview length on the card.
pub const PREVIEW_CHARS: usize = 300;
pub const APPROVED: &str = "[APPROVED]";
pub const REJECTED: &str = "[REJECTED]";
pub const NO_DECISION: &str = "[NO_DECISION]";
/// Tools never askable as a whole `tool:<name>` key (design Tiers: a key is what a grant covers,
/// never a whole open-ended tool): their args are arbitrary commands, arbitrary file writes or
/// free-form delegation, so "Approve for session" would grant all of it.
/// Harness policy only: `common::approval::is_valid_key` still accepts the key.
/// Rule on top of the list ([`open_ended`]): an MCP gateway name ending in `__call`
/// (`computer__call`, `rust__call`, `roblox__call`; `craft__craft_call` matches `_call` after
/// `__`) runs any tool behind it, and an MCP name with `__execute` (`roblox__execute_luau`) runs
/// arbitrary code; both are open-ended without being listed.
pub const OPEN_ENDED_TOOLS: &[&str] = &[
    "run_terminal_command",             // any shell command
    "write_file",                       // any file, any content
    "str_replace",                      // any file edit
    "agent",                            // a child with any task
    "send_message",                     // any follow-up task to a child
    "browser",                          // any site action; the grant unit is `bundle:browser`
    "computer_use",                     // any desktop action
    "gemini-subagent__gemini_subagent", // free-form delegation
];

/// `key` is `tool:<name>` with `name` in [`OPEN_ENDED_TOOLS`] or an MCP gateway / code runner
/// (`<server>__...call` or `<server>__execute...`).
fn open_ended(key: &str) -> bool {
    key.strip_prefix("tool:").is_some_and(|t| {
        OPEN_ENDED_TOOLS.contains(&t)
            || t.split_once("__").is_some_and(|(_, inner)| {
                inner == "call" || inner.ends_with("_call") || inner.starts_with("execute")
            })
    })
}

/// Where approval events go.
pub type Sink = Arc<dyn Fn(&ApprovalEvent) + Send + Sync>;

/// One JSON line on stdout (the bot tails it).
pub fn stdout_sink() -> Sink {
    Arc::new(|event: &ApprovalEvent| {
        // silent-ok: ApprovalEvent is plain serde data, serialization cannot fail
        if let Ok(line) = serde_json::to_string(event) {
            let _ = writeln!(std::io::stdout().lock(), "{line}"); // silent-ok: stdout write; no other channel to report it
        }
    })
}

/// The turn's approval settings (env at turn start; tests set the durations short).
#[derive(Clone)]
pub struct Settings {
    /// Ask-tier keys.
    pub tools: Vec<String>,
    /// `SAENGHARNESS_APPROVAL_MODE=attended`; anything else = unattended (never waits).
    pub attended: bool,
    /// Session grants (`SAENGHARNESS_TOOL_GRANTS`).
    pub grants: Vec<String>,
    /// Approval kinds the owner's message orders (`SAENGHARNESS_APPROVAL_ORDERED`): an unattended
    /// turn still raises a card for a key of such a kind (design owner-ordered-approval).
    pub ordered: Vec<String>,
    pub timeout: Duration,
    /// Wait of a `sub_agent_models` card (`SAENGHARNESS_MODELS_CARD_TIMEOUT_S`).
    pub models_timeout: Duration,
    pub poll: Duration,
    pub heartbeat: Duration,
    pub sink: Sink,
}

impl Default for Settings {
    /// Off: no ask-tier key, unattended.
    fn default() -> Self {
        Settings {
            tools: Vec::new(),
            attended: false,
            grants: Vec::new(),
            ordered: Vec::new(),
            timeout: Duration::from_secs(proto::TIMEOUT_DEFAULT_S),
            models_timeout: Duration::from_secs(proto::MODELS_TIMEOUT_DEFAULT_S),
            poll: Duration::from_secs(1),
            heartbeat: Duration::from_secs(30),
            sink: stdout_sink(),
        }
    }
}

/// Valid keys of a comma list, trimmed; an invalid one, an [`OPEN_ENDED_TOOLS`] key or the retired
/// `tool:merge_main` (the bot posts the merge card) is dropped with a WARN.
pub fn parse_keys(csv: &str) -> Vec<String> {
    csv.split(',')
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .filter(|k| {
            let ok = proto::is_valid_key(k);
            if !ok {
                log(
                    Level::Warn,
                    "approval: invalid ask-tier key dropped",
                    json!({"env": APPROVAL_TOOLS_ENV, "key": k}),
                );
            }
            ok
        })
        .filter(|k| {
            let open = open_ended(k);
            if open {
                log(
                    Level::Warn,
                    "approval: open-ended tool key dropped",
                    json!({"env": APPROVAL_TOOLS_ENV, "key": k, "next": "the tool runs without a card"}),
                );
            }
            !open
        })
        .filter(|k| {
            let merge = *k == "tool:merge_main";
            if merge {
                log(
                    Level::Warn,
                    "approval: tool:merge_main is never asked in-turn; the merge card is used",
                    json!({"env": APPROVAL_TOOLS_ENV, "key": k, "next": "key dropped"}),
                );
            }
            !merge
        })
        .map(str::to_owned)
        .collect()
}

/// Valid kinds of a comma list; an invalid entry is dropped with a WARN.
pub fn parse_ordered(csv: &str) -> Vec<String> {
    csv.split(',')
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .filter(|k| {
            let ok = proto::is_valid_key(k);
            if !ok {
                log(
                    Level::Warn,
                    "approval: invalid ordered kind dropped",
                    json!({"env": proto::ORDERED_KINDS_ENV, "kind": k}),
                );
            }
            ok
        })
        .map(str::to_owned)
        .collect()
}

impl Settings {
    /// From the process env.
    pub fn from_env() -> Self {
        let tools = std::env::var(APPROVAL_TOOLS_ENV).unwrap_or_default(); // silent-ok: unset = no ask-tier key
        let mode = std::env::var(proto::APPROVAL_MODE_ENV).unwrap_or_default(); // silent-ok: unset = unattended
        Settings {
            tools: parse_keys(&tools),
            attended: mode.trim() == "attended",
            grants: proto::grants_from_env(),
            ordered: parse_ordered(
                &std::env::var(proto::ORDERED_KINDS_ENV).unwrap_or_default(), // silent-ok: unset = nothing ordered
            ),
            timeout: Duration::from_secs(proto::timeout_s_from_env()),
            models_timeout: Duration::from_secs(proto::models_timeout_s_from_env()),
            ..Settings::default()
        }
    }

    /// The key's kind (`shell_guard::approval_key` = `<kind>-<12 hex>`) is an ordered kind.
    pub fn ordered_covers(&self, key: &str) -> bool {
        let kind = match key.rsplit_once('-') {
            Some((kind, hash))
                if hash.len() == 12 && hash.bytes().all(|c| c.is_ascii_hexdigit()) =>
            {
                kind
            }
            _ => key,
        };
        self.ordered.iter().any(|k| k == kind)
    }

    pub fn listed(&self, key: &str) -> bool {
        self.tools.iter().any(|k| k == key)
    }
}

/// What [`Gate::ask`] decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The key is a session grant: run with no header.
    Granted,
    /// The owner approved: run, the result starts with [`approved_header`].
    Approved {
        session: bool,
        by: String,
        waited_s: u64,
    },
    /// Not run: this is the whole tool result (`[REJECTED]` / `[NO_DECISION]`).
    Refused(String),
}

/// The approval state of one turn.
pub struct Gate {
    pub settings: Settings,
    session: PathBuf,
    role: String,
    agent: String,
    state: Mutex<TurnState>,
}

#[derive(Default)]
struct TurnState {
    grants: Vec<String>,
    /// Key -> (tag, payload) of a reject or no-decision this turn (D-A5).
    refused: HashMap<String, (&'static str, Value)>,
    /// Bundle tools `request_tool` got approved; the loop adds them before the next step.
    unlocked: Vec<Box<dyn crate::tools::Tool>>,
    /// Bundle keys unlocked this turn.
    bundles: Vec<String>,
    /// Bundle keys approved once this turn whose tools cannot join mid-turn (roblox): a repeat
    /// answers from here with no card.
    once_no_tools: Vec<String>,
}

static GATES: Mutex<BTreeMap<PathBuf, Arc<Gate>>> = Mutex::new(BTreeMap::new());

fn gates() -> std::sync::MutexGuard<'static, BTreeMap<PathBuf, Arc<Gate>>> {
    GATES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Removes its gate when dropped (the turn ended, any path); a newer gate of the same session
/// is left in place.
pub struct Registration(PathBuf, Arc<Gate>);

impl Registration {
    pub fn gate(&self) -> &Arc<Gate> {
        &self.1
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut map = gates();
        if map.get(&self.0).is_some_and(|g| Arc::ptr_eq(g, &self.1)) {
            map.remove(&self.0);
        }
    }
}

/// Registers this turn's gate for `session`.
pub fn open(session: &Path, settings: Settings, role: &str, agent: &str) -> Registration {
    let state = TurnState {
        grants: settings.grants.clone(),
        ..TurnState::default()
    };
    let gate = Gate {
        settings,
        session: session.to_path_buf(),
        role: role.to_owned(),
        agent: agent.to_owned(),
        state: Mutex::new(state),
    };
    let gate = Arc::new(gate);
    gates().insert(session.to_path_buf(), gate.clone());
    Registration(session.to_path_buf(), gate)
}

/// The gate of the turn running in `session`, if any.
pub fn gate(session: &Path) -> Option<Arc<Gate>> {
    gates().get(session).cloned()
}

/// `common::redact` of the args JSON, cut to [`PREVIEW_CHARS`].
pub fn preview(input: &Value) -> String {
    common::redact::global()
        .redact(&input.to_string())
        .chars()
        .take(PREVIEW_CHARS)
        .collect()
}

fn is_bundle(key: &str) -> bool {
    key.starts_with("bundle:")
}

/// `[APPROVED] {json}` (schemas 2-3); the tool output follows on the next line. A bundle with
/// `added_tools` empty (roblox: its tools cannot join mid-turn) says no tools arrive this turn.
pub fn approved_header(
    key: &str,
    session: bool,
    by: &str,
    waited_s: u64,
    added_tools: Option<&[String]>,
) -> String {
    let none_now = is_bundle(key) && added_tools.is_some_and(<[String]>::is_empty);
    let (status, scope, next) = match (session, is_bundle(key)) {
        (false, false) => ("approved_once", "this call only", "asks again"),
        (false, true) if none_now => (
            "approved_once",
            "none: this bundle's tools cannot be added mid-turn",
            "no tools arrive this turn and this grant does not carry over: ask again next turn, or ask the owner for a session grant",
        ),
        (true, true) if none_now => (
            "approved_session",
            "this thread from the next turn",
            "no tools arrive this turn; they are offered from the next turn without asking",
        ),
        (false, true) => (
            "approved_once",
            "this turn only",
            "the tools stay for this turn; a later turn asks again",
        ),
        (true, true) => (
            "approved_session",
            "this thread until !clear or !tool off",
            "runs without asking",
        ),
        (true, false) if proto::thread_wide(key) => (
            "approved_session",
            "this thread until !clear",
            "runs without asking",
        ),
        (true, false) => ("approved_session", "this task", "runs without asking"),
    };
    let mut v =
        json!({"status": status, "key": key, "by": by, "waited_s": waited_s, "scope": scope});
    if let Some(added) = added_tools {
        v["added_tools"] = json!(added);
    }
    v["next_call"] = json!(next);
    format!("{APPROVED} {v}")
}

fn rejected(key: &str, by: &str, do_instead: &str) -> Value {
    json!({"status": "rejected", "key": key, "by": by,
           "retry": "never this turn; a repeat is refused without a card", "do_instead": do_instead})
}

fn no_decision(key: &str, cause: &str, by: &str, waited_s: u64, do_instead: &str) -> Value {
    json!({"status": "approval_timeout", "cause": cause, "key": key, "by": by, "waited_s": waited_s,
           "retry": "not this turn; no new card for this key",
           "card": "closed; ask again in a later turn or end the turn and name the need",
           "do_instead": do_instead})
}

fn render(tag: &str, v: &Value) -> String {
    format!("{tag} {v}")
}

/// `[NO_DECISION]` cause `unavailable`, no card (no gate for this turn, or a write failed).
pub fn unavailable(key: &str, do_instead: &str) -> String {
    render(
        NO_DECISION,
        &no_decision(key, "unavailable", "harness", 0, do_instead),
    )
}

/// The ask-tier key `run.rs` dispatch checks for `tool`: `tool:<name>` when listed. `request_tool`
/// asks from inside its own call; `merge_main` never asks in-turn (the bot's merge card).
pub fn call_key(settings: &Settings, tool: &str) -> Option<String> {
    if matches!(
        tool,
        crate::tools::merge::MERGE_MAIN | crate::tools::request_tool::REQUEST_TOOL
    ) {
        return None;
    }
    let key = format!("tool:{tool}");
    (settings.listed(&key) && !open_ended(&key)).then_some(key)
}

fn kind_id(kind: DecisionKind) -> &'static str {
    match kind {
        DecisionKind::Once => "once",
        DecisionKind::Session => "session",
        DecisionKind::Reject => "reject",
        DecisionKind::Timeout => "timeout",
        DecisionKind::Unavailable => "unavailable",
    }
}

impl Gate {
    pub fn agent(&self) -> &str {
        &self.agent
    }

    fn state(&self) -> std::sync::MutexGuard<'_, TurnState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `key` is a grant of this turn (env or an `approved_session` earlier).
    pub fn granted(&self, key: &str) -> bool {
        self.state().grants.iter().any(|g| g == key)
    }

    /// Queues the tools of bundle `key` for the next LLM step.
    pub fn unlock(&self, key: &str, tools: Vec<Box<dyn crate::tools::Tool>>) {
        let mut state = self.state();
        state.unlocked.extend(tools);
        state.bundles.push(key.to_owned());
    }

    /// `request_tool` already unlocked bundle `key` this turn.
    pub fn bundle_unlocked(&self, key: &str) -> bool {
        self.state().bundles.iter().any(|b| b == key)
    }

    /// Remembers an approved-once bundle `key` that added no tools this turn.
    pub fn remember_once_no_tools(&self, key: &str) {
        self.state().once_no_tools.push(key.to_owned());
    }

    /// [`Gate::remember_once_no_tools`] holds `key`.
    pub fn once_no_tools(&self, key: &str) -> bool {
        self.state().once_no_tools.iter().any(|k| k == key)
    }

    /// The queued bundle tools (drained).
    pub fn take_unlocked(&self) -> Vec<Box<dyn crate::tools::Tool>> {
        std::mem::take(&mut self.state().unlocked)
    }

    fn refuse(&self, key: &str, tag: &'static str, v: Value) -> Answer {
        let text = render(tag, &v);
        self.state().refused.insert(key.to_owned(), (tag, v));
        Answer::Refused(text)
    }

    /// Lifecycle step 2-6 for one call of an ask-tier `key`. `do_instead` goes into a refusal.
    pub async fn ask(
        &self,
        key: &str,
        tool: &str,
        args_preview: &str,
        reason: &str,
        do_instead: &str,
    ) -> Answer {
        {
            let state = self.state();
            if state.grants.iter().any(|g| g == key) {
                if proto::thread_wide(key) {
                    log(
                        Level::Info,
                        "approval: thread-wide grant used",
                        json!({"op": "approval.grant", "scope": "thread", "key": key, "tool": tool}),
                    );
                }
                log(
                    Level::Info,
                    "approval: granted from cache",
                    json!({"key": key, "tool": tool}),
                );
                return Answer::Granted;
            }
            if let Some((tag, v)) = state.refused.get(key) {
                let mut v = v.clone();
                v["by"] = json!("cache");
                log(
                    Level::Info,
                    "approval: refused from cache",
                    json!({"key": key, "tool": tool, "status": v["status"]}),
                );
                return Answer::Refused(render(tag, &v));
            }
        }
        if !self.settings.attended && proto::always_cards(key) {
            log(
                Level::Info,
                "approval: always-card kind, asking",
                json!({"key": key, "tool": tool, "kind": proto::key_kind(key)}),
            );
        } else if !self.settings.attended && self.settings.ordered_covers(key) {
            let kind = key.rsplit_once('-').map_or(key, |(k, _)| k);
            log(
                Level::Info,
                "approval: owner-ordered, asking",
                json!({"key": key, "tool": tool, "kind": kind}),
            );
        } else if !self.settings.attended {
            log(
                Level::Info,
                "approval: unattended",
                json!({"key": key, "tool": tool, "next": "approval_timeout cause unattended"}),
            );
            let v = no_decision(key, "unattended", "harness", 0, do_instead);
            return Answer::Refused(render(NO_DECISION, &v));
        }
        let timeout_s = self.settings.timeout.as_secs();
        let req = Request {
            id: proto::new_id(),
            key: key.to_owned(),
            tool: tool.to_owned(),
            args_preview: args_preview.to_owned(),
            reason: reason.to_owned(),
            role: self.role.clone(),
            agent: self.agent.clone(),
            created: proto::now_ms(),
            timeout_s,
            kind: "tool".into(),
            payload: None,
        };
        let id = req.id.clone();
        if let Err(e) = proto::write_request(&self.session, &req) {
            log(
                Level::Error,
                "approval: request not written",
                json!({"id": id, "key": key, "tool": tool, "session": self.session.display().to_string(),
                       "error": e.to_string(), "next": "approval_timeout cause unavailable"}),
            );
            return self.refuse(
                key,
                NO_DECISION,
                no_decision(key, "unavailable", "harness", 0, do_instead),
            );
        }
        (self.settings.sink)(&ApprovalEvent::ApprovalRequest {
            id: id.clone(),
            key: key.to_owned(),
            tool: tool.to_owned(),
            timeout_s,
        });
        log(
            Level::Info,
            "approval: request",
            json!({"id": id, "key": key, "tool": tool, "role": self.role, "timeout_s": timeout_s}),
        );
        let start = Instant::now();
        let decided = self.wait(&id, start, self.settings.timeout).await;
        let waited = start.elapsed();
        let waited_s = waited.as_secs();
        let d = match decided {
            Ok(d) => d,
            Err(e) => {
                log(
                    Level::Error,
                    "approval: decision unreadable",
                    json!({"id": id, "key": key, "path": proto::dir(&self.session).join(format!("{id}.decision.json")).display().to_string(),
                           "error": e, "next": "treat as reject"}),
                );
                (self.settings.sink)(&ApprovalEvent::ApprovalDecision {
                    id: id.clone(),
                    decision: "reject".into(),
                    by: "harness".into(),
                });
                return self.refuse(key, REJECTED, rejected(key, "harness", do_instead));
            }
        };
        (self.settings.sink)(&ApprovalEvent::ApprovalDecision {
            id: id.clone(),
            decision: kind_id(d.decision).into(),
            by: d.by.clone(),
        });
        log(
            Level::Info,
            "approval: decision",
            json!({"id": id, "key": key, "decision": kind_id(d.decision), "by": d.by, "waited_ms": waited.as_millis() as u64}),
        );
        match d.decision {
            DecisionKind::Once => Answer::Approved {
                session: false,
                by: d.by,
                waited_s,
            },
            DecisionKind::Session => {
                self.state().grants.push(key.to_owned());
                Answer::Approved {
                    session: true,
                    by: d.by,
                    waited_s,
                }
            }
            DecisionKind::Reject => self.refuse(key, REJECTED, rejected(key, &d.by, do_instead)),
            DecisionKind::Timeout => self.refuse(
                key,
                NO_DECISION,
                no_decision(key, "timeout", &d.by, waited_s, do_instead),
            ),
            DecisionKind::Unavailable => self.refuse(
                key,
                NO_DECISION,
                no_decision(key, "unavailable", &d.by, waited_s, do_instead),
            ),
        }
    }

    /// One `sub_agent_models` card (`kind` [`crate::tools::sub_agent_models::KIND`], `payload` =
    /// proposal/active/parent): request file + `approval_request` event, then [`Gate::wait`].
    /// Never cached (no grant, no refusal memo: each call is its own card). The caller handles
    /// unattended. `None` = no decision could be had (request write or decision read failed,
    /// logged ERROR): the caller treats it as unavailable.
    pub async fn ask_models(
        &self,
        key: &str,
        tool: &str,
        args_preview: &str,
        reason: &str,
        payload: Value,
    ) -> Option<Decision> {
        let timeout_s = self.settings.models_timeout.as_secs();
        let req = Request {
            id: proto::new_id(),
            key: key.to_owned(),
            tool: tool.to_owned(),
            args_preview: args_preview.to_owned(),
            reason: reason.to_owned(),
            role: self.role.clone(),
            agent: self.agent.clone(),
            created: proto::now_ms(),
            timeout_s,
            kind: crate::tools::sub_agent_models::KIND.into(),
            payload: Some(payload),
        };
        let id = req.id.clone();
        if let Err(e) = proto::write_request(&self.session, &req) {
            log(
                Level::Error,
                "approval: request not written",
                json!({"id": id, "key": key, "tool": tool, "kind": req.kind, "session": self.session.display().to_string(),
                       "error": e.to_string(), "next": "no_decision cause unavailable"}),
            );
            return None;
        }
        (self.settings.sink)(&ApprovalEvent::ApprovalRequest {
            id: id.clone(),
            key: key.to_owned(),
            tool: tool.to_owned(),
            timeout_s,
        });
        log(
            Level::Info,
            "approval: request",
            json!({"id": id, "key": key, "tool": tool, "kind": req.kind, "role": self.role, "timeout_s": timeout_s}),
        );
        let start = Instant::now();
        let d = match self.wait(&id, start, self.settings.models_timeout).await {
            Ok(d) => d,
            Err(e) => {
                log(
                    Level::Error,
                    "approval: decision unreadable",
                    json!({"id": id, "key": key, "error": e, "next": "no_decision cause unavailable"}),
                );
                return None;
            }
        };
        (self.settings.sink)(&ApprovalEvent::ApprovalDecision {
            id: id.clone(),
            decision: kind_id(d.decision).into(),
            by: d.by.clone(),
        });
        log(
            Level::Info,
            "approval: decision",
            json!({"id": id, "key": key, "decision": kind_id(d.decision), "by": d.by, "waited_ms": start.elapsed().as_millis() as u64}),
        );
        Some(d)
    }

    /// Polls every `poll`, heartbeats every `heartbeat`; at the deadline `create_new`s the
    /// timeout, and a decision already there (the owner won the race) is the answer.
    async fn wait(&self, id: &str, start: Instant, timeout: Duration) -> Result<Decision, String> {
        let s = &self.settings;
        let mut next_beat = s.heartbeat;
        loop {
            tokio::time::sleep(s.poll).await;
            let waited = start.elapsed();
            if waited >= next_beat {
                (s.sink)(&ApprovalEvent::ApprovalWait {
                    id: id.to_owned(),
                    waited_s: waited.as_secs(),
                });
                next_beat += s.heartbeat;
            }
            if waited >= timeout {
                let mine = Decision {
                    decision: DecisionKind::Timeout,
                    by: "harness".into(),
                    at: proto::now_ms(),
                    payload: None,
                };
                return match proto::decide(&self.session, id, mine.clone()) {
                    Ok(Decided::Written) => Ok(mine),
                    Ok(Decided::Already(d)) => Ok(d),
                    Err(e) => Err(e.to_string()),
                };
            }
            match proto::read_decision(&self.session, id) {
                Ok(Some(d)) => return Ok(d),
                Ok(None) => {}
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}
