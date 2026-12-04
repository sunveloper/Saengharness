//! Sub-agent model selection (docs/orchestrator.md#sub-agent-models,
//! docs/designs/sub-agent-model-selection.md). [`options`] is the capability ceiling: one pure
//! function the tool schema, the proposal check and the per-turn prompt section all read. The
//! orchestrator-only tool `set_sub_agent_models` asks the owner through the approval file
//! protocol ([`crate::approval::Gate::ask_models`]) and merges the owner's answer into
//! `<session>/sub_agents.json`, which `agent` spawns read ([`super::agents`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use common::approval::DecisionKind;
use common::config::profiles::effort_rank;
use common::llm::ToolDef;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::agents::{PARENT_PROFILE_ENV, PROFILES_ENV, Profile, parse_profiles};
use super::{Tool, ToolCtx, ToolError, log};
use crate::log::Level;

pub const SET_SUB_AGENT_MODELS: &str = "set_sub_agent_models";
/// The approval request `kind` of this tool (the bot routes it to its models card).
pub const KIND: &str = "sub_agent_models";
/// The roles a mapping may name (D5): the `agent` value of an orchestrator child.
pub const ROLES: [&str; 5] = ["scout", "coder", "reviewer", "writer", "browser"];
/// `<session>/sub_agents.json`.
pub const STORE_FILE: &str = "sub_agents.json";

/// One candidate profile and the efforts the ceiling leaves it (`None` = no effort dimension).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub profile: String,
    pub efforts: Vec<Option<String>>,
}

/// The ceiling: same provider as the parent, `tier <= parent tier`, `effort <= parent effort`
/// (`common::config::profiles::EFFORT_ORDER`). The parent is always a candidate; an untiered
/// non-parent never is. A parent missing from `offered` = `[]` (bypass).
pub fn options(
    parent: &str,
    parent_effort: Option<&str>,
    offered: &BTreeMap<String, Profile>,
) -> Vec<Choice> {
    let Some(p) = offered.get(parent) else {
        // once per process: options() runs on every turn, the cause does not change within one
        static NO_PARENT_LOGGED: std::sync::Once = std::sync::Once::new();
        NO_PARENT_LOGGED.call_once(|| {
            log(
                Level::Warn,
                "sub_agent_models: parent profile not offered",
                json!({"op": "sub_agent_models", "outcome": "no_parent", "parent": parent, "next": "bypass"}),
            );
        });
        return Vec::new();
    };
    let cap = parent_effort.and_then(effort_rank);
    offered
        .iter()
        .filter(|(name, c)| {
            name.as_str() == parent
                || matches!((p.tier, c.tier), (Some(t), Some(tc)) if tc <= t && c.provider == p.provider)
        })
        .filter_map(|(name, c)| {
            let efforts: Vec<Option<String>> = match cap {
                Some(cap) if !c.efforts.is_empty() => c
                    .efforts
                    .iter()
                    .filter(|e| effort_rank(e).is_some_and(|r| r <= cap))
                    .map(|e| Some(e.clone()))
                    .collect(),
                _ => vec![None],
            };
            (!efforts.is_empty()).then(|| Choice {
                profile: name.clone(),
                efforts,
            })
        })
        .collect()
}

/// The number of `(profile, effort)` combinations; `<= 1` = bypass.
pub fn count(options: &[Choice]) -> usize {
    options.iter().map(|c| c.efforts.len()).sum()
}

/// The ceiling of one orchestrator turn: the parent, the offered profiles and [`options`].
#[derive(Debug, Clone)]
pub struct Ceiling {
    pub parent: String,
    pub parent_effort: Option<String>,
    pub offered: BTreeMap<String, Profile>,
    pub options: Vec<Choice>,
}

impl Ceiling {
    pub fn new(
        parent: &str,
        parent_effort: Option<&str>,
        offered: BTreeMap<String, Profile>,
    ) -> Self {
        let options = options(parent, parent_effort, &offered);
        Ceiling {
            parent: parent.to_owned(),
            parent_effort: parent_effort.map(str::to_owned),
            offered,
            options,
        }
    }

    /// From env [`PROFILES_ENV`], [`PARENT_PROFILE_ENV`] and the parent's own
    /// `SAENGHARNESS_LLM_EFFORT`; blank = unset.
    pub fn from_env() -> Self {
        let var = |k: &str| {
            std::env::var(k) // silent-ok: unset = none
                .ok()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let parent = var(PARENT_PROFILE_ENV).unwrap_or_default(); // silent-ok: no parent profile = bypass
        let effort = var(crate::run::EFFORT_ENV);
        Ceiling::new(
            &parent,
            effort.as_deref(),
            parse_profiles(var(PROFILES_ENV).as_deref()),
        )
    }

    /// Single option (or none): no tool, no section, every child runs the baseline (D7).
    pub fn bypass(&self) -> bool {
        count(&self.options) <= 1
    }

    fn choice(&self, profile: &str) -> Option<&Choice> {
        self.options.iter().find(|c| c.profile == profile)
    }

    /// `Allowed: cc: low, medium; ds: default`.
    fn allowed(&self) -> String {
        let rows: Vec<String> = self
            .options
            .iter()
            .map(|c| format!("{}: {}", c.profile, efforts_text(&c.efforts)))
            .collect();
        format!("Allowed: {}", rows.join("; "))
    }

    fn provider_of(&self, profile: &str) -> String {
        self.offered
            .get(profile)
            .map(|p| p.provider.clone())
            .unwrap_or_default() // silent-ok: Option lookup; a gone profile has no provider
    }
}

fn efforts_text(efforts: &[Option<String>]) -> String {
    efforts
        .iter()
        .map(|e| e.as_deref().unwrap_or("default"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A role's profile and effort (proposal, owner answer).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pick {
    pub profile: String,
    #[serde(default)]
    pub effort: Option<String>,
}

/// One stored role of `sub_agents.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub profile: String,
    #[serde(default)]
    pub effort: Option<String>,
    /// `owner` (the owner edited it on the card) | `proposal` (approved as proposed).
    pub by: String,
    /// Unix ms.
    #[serde(default)]
    pub at: u64,
}

/// `sub_agents.json`: `{"version":1,"roles":{role: Entry}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Store {
    pub version: u32,
    #[serde(default)]
    pub roles: BTreeMap<String, Entry>,
}

impl Default for Store {
    fn default() -> Self {
        Store {
            version: 1,
            roles: BTreeMap::new(),
        }
    }
}

pub fn store_path(session_dir: &Path) -> PathBuf {
    session_dir.join(STORE_FILE)
}

/// The stored mapping; missing = none, unreadable or bad JSON = none + WARN.
pub fn load(session_dir: &Path) -> Store {
    let path = store_path(session_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Store::default(),
        Err(e) => {
            log(
                Level::Warn,
                "sub_agent_models: mapping unreadable",
                json!({"op": "sub_agent_models", "outcome": "store_unreadable", "path": path.display().to_string(), "error": e.to_string(), "next": "baseline"}),
            );
            return Store::default();
        }
    };
    serde_json::from_str(&text).unwrap_or_else(|e| {
        log(
            Level::Warn,
            "sub_agent_models: bad mapping json",
            json!({"op": "sub_agent_models", "outcome": "store_bad_json", "path": path.display().to_string(), "error": e.to_string(), "next": "baseline"}),
        );
        Store::default()
    })
}

/// Merges `roles` into the stored mapping (other roles kept) and writes it atomically (temp +
/// rename). A role in `owner` is stored `by: owner`, else `by: proposal`.
pub fn merge(
    session_dir: &Path,
    roles: &BTreeMap<String, Pick>,
    owner: &[String],
) -> std::io::Result<Store> {
    let mut store = load(session_dir);
    let at = common::approval::now_ms();
    for (role, pick) in roles {
        let by = if owner.contains(role) {
            "owner"
        } else {
            "proposal"
        };
        store.roles.insert(
            role.clone(),
            Entry {
                profile: pick.profile.clone(),
                effort: pick.effort.clone(),
                by: by.into(),
                at,
            },
        );
    }
    let path = store_path(session_dir);
    let tmp = session_dir.join(format!("{STORE_FILE}.tmp"));
    std::fs::create_dir_all(session_dir)?;
    std::fs::write(
        &tmp,
        serde_json::to_vec_pretty(&store).map_err(std::io::Error::other)?,
    )?;
    std::fs::rename(&tmp, &path)?;
    Ok(store)
}

/// The proposal check (all or nothing). `Err` = the whole tool result.
pub fn validate_proposal(
    ceiling: &Ceiling,
    roles: &Value,
) -> Result<BTreeMap<String, Pick>, String> {
    let refuse = |role: &str, model: &Value, effort: &Value, why: String| {
        log(
            Level::Error,
            "sub_agent_models: proposal refused",
            json!({"op": "sub_agent_models", "outcome": "refused", "role": role, "model": model, "effort": effort,
                   "parent": ceiling.parent, "parent_effort": ceiling.parent_effort, "why": why, "next": "not_posted"}),
        );
        format!(
            "[BLOCKED] set_sub_agent_models: {role}: {why}. {} {}",
            ceiling.allowed(),
            crate::policy_guard::guard_route(
                common::policy::GUARD_TOOLS,
                "tools:sub_agent_models",
                Some(common::policy::Role::Orchestrator)
            )
            .text()
        )
    };
    let Some(map) = roles.as_object().filter(|m| !m.is_empty()) else {
        return Err(refuse(
            "roles",
            &Value::Null,
            &Value::Null,
            "expected an object with at least one role".into(),
        ));
    };
    let mut out = BTreeMap::new();
    for (role, entry) in map {
        let model = entry.get("model").cloned().unwrap_or(Value::Null); // silent-ok: absent = null, refused below
        let effort = entry.get("effort").cloned().unwrap_or(Value::Null); // silent-ok: absent = no effort
        let fail = |why: String| Err(refuse(role, &model, &effort, why));
        if !ROLES.contains(&role.as_str()) {
            return fail(format!("not a mappable role (roles: {})", ROLES.join(", ")));
        }
        let Some(obj) = entry.as_object() else {
            return fail("expected an object {model, effort}".into());
        };
        if let Some(key) = obj
            .keys()
            .find(|k| !matches!(k.as_str(), "model" | "effort"))
        {
            return fail(format!("unknown key `{key}`"));
        }
        let Some(name) = model.as_str() else {
            return fail("`model` (a profile key) is required".into());
        };
        let Some(choice) = ceiling.choice(name) else {
            return fail(format!("model `{name}` is not an option"));
        };
        let effort = match &effort {
            Value::Null => None,
            Value::String(e) => Some(e.clone()),
            _ => return fail("`effort` must be a string".into()),
        };
        if !choice.efforts.contains(&effort) {
            return fail(match &effort {
                None => format!("`{name}` needs an effort"),
                Some(e) if choice.efforts == [None] => {
                    format!("`{name}` takes no effort (got `{e}`)")
                }
                Some(e) => format!("effort `{e}` is not offered for `{name}`"),
            });
        }
        out.insert(
            role.clone(),
            Pick {
                profile: name.to_owned(),
                effort,
            },
        );
    }
    Ok(out)
}

/// The owner's approval payload `{"roles": {role: {profile, effort}}, "edited": [role]}`,
/// re-validated with no ceiling and no same-provider rule (G6): the profile is offered and the
/// effort is one of its `efforts` (null when it has none). `Err` = why.
pub fn validate_owner(
    offered: &BTreeMap<String, Profile>,
    payload: Option<&Value>,
) -> Result<(BTreeMap<String, Pick>, Vec<String>), String> {
    let payload = payload.ok_or("no payload")?;
    let roles = payload
        .get("roles")
        .and_then(Value::as_object)
        .filter(|m| !m.is_empty())
        .ok_or("`roles` is not a non-empty object")?;
    let mut out = BTreeMap::new();
    for (role, entry) in roles {
        if !ROLES.contains(&role.as_str()) {
            return Err(format!("{role}: not a mappable role"));
        }
        let pick: Pick =
            serde_json::from_value(entry.clone()).map_err(|e| format!("{role}: {e}"))?;
        let profile = offered
            .get(&pick.profile)
            .ok_or_else(|| format!("{role}: profile `{}` is not offered", pick.profile))?;
        let ok = match &pick.effort {
            None => profile.efforts.is_empty(),
            Some(e) => profile.efforts.contains(e),
        };
        if !ok {
            return Err(format!(
                "{role}: effort {:?} is not offered for `{}` (efforts: {:?})",
                pick.effort, pick.profile, profile.efforts
            ));
        }
        out.insert(role.clone(), pick);
    }
    let edited = payload
        .get("edited")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default(); // silent-ok: no `edited` = nothing edited
    Ok((out, edited))
}

/// The stored roles whose profile is still offered: the one source of "active" for the card
/// payload ([`active_payload`]), the tool result ([`active_json`]) and the prompt section. A
/// gone profile is left out of all three (spawn runs the baseline for it).
fn active<'a>(
    ceiling: &'a Ceiling,
    store: &'a Store,
) -> impl Iterator<Item = (&'a String, &'a Entry)> {
    store
        .roles
        .iter()
        .filter(|(_, e)| ceiling.offered.contains_key(&e.profile))
}

/// The request payload's `active`: `{role: {profile, effort, by}}` of [`active`].
pub fn active_payload(ceiling: &Ceiling, store: &Store) -> Value {
    Value::Object(
        active(ceiling, store)
            .map(|(r, e)| {
                (
                    r.clone(),
                    json!({"profile": e.profile, "effort": e.effort, "by": e.by}),
                )
            })
            .collect(),
    )
}

/// `{"coder":{"provider","model","effort"},...,"*":{baseline}}`: what the orchestrator reads.
pub fn active_json(ceiling: &Ceiling, store: &Store) -> String {
    let mut map = Map::new();
    for (role, e) in active(ceiling, store) {
        map.insert(
            role.clone(),
            json!({"provider": ceiling.provider_of(&e.profile), "model": e.profile, "effort": e.effort}),
        );
    }
    map.insert(
        "*".into(),
        json!({"provider": ceiling.provider_of(&ceiling.parent), "model": ceiling.parent, "effort": ceiling.parent_effort}),
    );
    Value::Object(map).to_string()
}

/// The tool for `agent_id`: the orchestrator only, and only when the ceiling leaves 2+ options.
pub fn tool_for(agent_id: &str, ceiling: Ceiling) -> Option<SetSubAgentModels> {
    (crate::roles::Role::of(agent_id) == Some(crate::roles::Role::Orchestrator)
        && !ceiling.bypass())
    .then_some(SetSubAgentModels { ceiling })
}

/// The per-turn `## Sub-agent models` section; `None` on bypass.
pub fn section(session_dir: &Path, ceiling: &Ceiling) -> Option<String> {
    if ceiling.bypass() {
        return None;
    }
    let effort = ceiling.parent_effort.as_deref().unwrap_or("default");
    let mut lines = vec![
        "## Sub-agent models".to_string(),
        format!(
            "Children run your own model ({}, effort {effort}) unless a mapping is active. Before your first `agent` call, and whenever the work changes, call `set_sub_agent_models` once with every role you will start: the cheapest option that fits each role's work. The owner gets one card per role and may change any of them; the call waits until every card is approved or times out and returns the active mapping, which is final: an unanswered role runs your proposal.",
            ceiling.parent
        ),
        "Options (model = profile key: efforts):".into(),
    ];
    for c in &ceiling.options {
        let p = &ceiling.offered[&c.profile];
        let display = if p.display.is_empty() {
            &p.model
        } else {
            &p.display
        };
        let tier = p.tier.map(|t| format!(", tier {t}")).unwrap_or_default(); // silent-ok: untiered = no tier text
        lines.push(format!(
            "- {} ({display}{tier}): {}",
            c.profile,
            efforts_text(&c.efforts)
        ));
    }
    let store = load(session_dir);
    let rows: Vec<String> = active(ceiling, &store)
        .map(|(role, e)| {
            format!(
                "{role} -> {}/{} ({})",
                e.profile,
                e.effort.as_deref().unwrap_or("default"),
                e.by
            )
        })
        .collect();
    lines.push(if rows.is_empty() {
        "Active: none; every role -> baseline.".into()
    } else {
        format!("Active: {}; other roles -> baseline.", rows.join(", "))
    });
    Some(lines.join("\n"))
}

/// `prompt` headed by the [`section`] in a `<system>` block; unchanged on bypass.
pub fn turn_prompt(session_dir: &Path, ceiling: &Ceiling, prompt: String) -> String {
    match section(session_dir, ceiling) {
        Some(s) => format!("<system>{s}</system>\n\n{prompt}"),
        None => prompt,
    }
}

pub struct SetSubAgentModels {
    ceiling: Ceiling,
}

impl SetSubAgentModels {
    fn result(&self, head: &str, session_dir: &Path) -> String {
        format!(
            "{head} - active: {}",
            active_json(&self.ceiling, &load(session_dir))
        )
    }

    /// One card's decision: `Ok((pick, edited))` = the owner approved with a valid payload;
    /// `Err(cause)` = the role's proposal runs (P1: timeout, unavailable, reject, bad payload).
    fn owner_pick(
        &self,
        role: &str,
        key: &str,
        d: Option<common::approval::Decision>,
    ) -> Result<(Pick, bool), &'static str> {
        let Some(d) = d else {
            return Err("unavailable");
        };
        match d.decision {
            DecisionKind::Once | DecisionKind::Session => {}
            DecisionKind::Reject => return Err("reject"),
            DecisionKind::Timeout => return Err("timeout"),
            DecisionKind::Unavailable => return Err("unavailable"),
        }
        let checked = validate_owner(&self.ceiling.offered, d.payload.as_ref()).and_then(
            |(mut roles, edited)| {
                roles
                    .remove(role)
                    .map(|p| (p, edited.iter().any(|e| e == role)))
                    .ok_or_else(|| format!("{role}: no pick in the payload"))
            },
        );
        checked.map_err(|why| {
            log(
                Level::Error,
                "sub_agent_models: owner payload invalid",
                json!({"op": "sub_agent_models", "outcome": "owner_payload_invalid", "key": key, "payload": d.payload, "why": why, "next": "proposal applied for this role"}),
            );
            "owner_payload_invalid"
        })
    }
}

impl Tool for SetSubAgentModels {
    fn def(&self) -> ToolDef {
        let models: Vec<&str> = self
            .ceiling
            .options
            .iter()
            .map(|c| c.profile.as_str())
            .collect();
        let mut efforts: Vec<&str> = Vec::new();
        for e in self
            .ceiling
            .options
            .iter()
            .flat_map(|c| c.efforts.iter().flatten())
        {
            if !efforts.contains(&e.as_str()) {
                efforts.push(e);
            }
        }
        efforts.sort_by_key(|e| effort_rank(e));
        let mut entry =
            json!({"model": {"type": "string", "enum": models, "description": "profile key"}});
        if !efforts.is_empty() {
            entry["effort"] = json!({"type": "string", "enum": efforts});
        }
        ToolDef {
            name: SET_SUB_AGENT_MODELS.into(),
            description: Some("Propose the model (profile key) and effort each sub-agent role runs, all roles in one call. The owner gets one card per role and may change any of them; the call waits until every card is approved or times out, then returns the active mapping (\"*\" = the baseline for roles with no entry), which is final. A role the owner does not answer runs your proposal. It applies to the next `agent` spawn; call again when the work changes.".into()),
            parameters: json!({
                "type": "object",
                "properties": {
                    "roles": {
                        "type": "object",
                        "description": "role -> {model, effort}; roles left out keep their active entry",
                        "propertyNames": {"enum": ROLES},
                        "additionalProperties": {
                            "type": "object",
                            "properties": entry,
                            "required": ["model"],
                            "additionalProperties": false
                        },
                        "minProperties": 1
                    },
                    "reason": {"type": "string", "description": "one line per role on why; shown on the card"}
                },
                "required": ["roles"],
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
            let session = ctx.session_dir.as_path();
            let empty = Value::Null;
            let proposal =
                match validate_proposal(&self.ceiling, input.get("roles").unwrap_or(&empty)) {
                    Ok(p) => p,
                    Err(refused) => return Ok(refused),
                };
            let reason = input.get("reason").and_then(Value::as_str).unwrap_or(""); // silent-ok: no reason = blank on the card
            let roles_list: Vec<&str> = proposal.keys().map(String::as_str).collect();
            // role -> (pick to store, owner edited it); role -> why the proposal runs instead.
            let mut picks: BTreeMap<String, (Pick, bool)> = BTreeMap::new();
            let mut applied: Vec<(String, String)> = Vec::new();
            match crate::approval::gate(session) {
                None => {
                    log(
                        Level::Error,
                        "sub_agent_models: no approval gate",
                        json!({"op": "sub_agent_models", "outcome": "unavailable", "roles": roles_list, "session": session.display().to_string(), "next": "proposal applied"}),
                    );
                    for r in proposal.keys() {
                        applied.push((r.clone(), "unavailable".into()));
                    }
                }
                // Model cards ignore `attended`: an unattended turn still asks, and an
                // unanswered card times out into the proposal.
                Some(gate) => {
                    let round = common::approval::new_id();
                    let store = load(session);
                    let active = active_payload(&self.ceiling, &store);
                    let parent = self.ceiling.offered.get(&self.ceiling.parent);
                    let parent = json!({"profile": self.ceiling.parent, "provider": parent.map(|p| p.provider.clone()),
                                        "model": parent.map(|p| p.model.clone()), "effort": self.ceiling.parent_effort});
                    // One card per role, all live together; each ask has its own wait and timeout.
                    let asks = proposal.iter().map(|(role, pick)| {
                        let key = format!("models:{role}");
                        let preview = format!(
                            "{role}: {}/{}",
                            pick.profile,
                            pick.effort.as_deref().unwrap_or("none")
                        );
                        let mut act = Map::new();
                        if let Some(a) = active.get(role) {
                            act.insert(role.clone(), a.clone());
                        }
                        let payload =
                            json!({"proposal": {role: pick}, "active": act, "parent": parent, "round": round});
                        let gate = &gate;
                        async move {
                            let d = gate
                                .ask_models(&key, SET_SUB_AGENT_MODELS, &preview, reason, payload)
                                .await;
                            (role, key, d)
                        }
                    });
                    for (role, key, d) in futures_util::future::join_all(asks).await {
                        match self.owner_pick(role, &key, d) {
                            Ok(v) => {
                                picks.insert(role.clone(), v);
                            }
                            Err(cause) => applied.push((role.clone(), cause.into())),
                        }
                    }
                }
            }
            for (role, _) in &applied {
                picks.insert(role.clone(), (proposal[role].clone(), false));
            }
            let roles: BTreeMap<String, Pick> = picks
                .iter()
                .map(|(r, (p, _))| (r.clone(), p.clone()))
                .collect();
            let edited: Vec<String> = picks
                .iter()
                .filter(|(_, (_, e))| *e)
                .map(|(r, _)| r.clone())
                .collect();
            if let Err(e) = merge(session, &roles, &edited) {
                log(
                    Level::Error,
                    "sub_agent_models: mapping not written",
                    json!({"op": "sub_agent_models", "outcome": "store_write_failed", "path": store_path(session).display().to_string(), "error": e.to_string(), "next": "previous mapping kept"}),
                );
                return Ok(self.result("[NO_DECISION] unavailable", session));
            }
            let causes: Vec<String> = applied.iter().map(|(r, c)| format!("{r}: {c}")).collect();
            log(
                Level::Info,
                "sub_agent_models: approved",
                json!({"op": "sub_agent_models", "outcome": "approved", "roles": roles, "edited": edited,
                       "proposal_applied": causes}),
            );
            let mut notes = Vec::new();
            if !edited.is_empty() {
                notes.push(format!("owner edited: {}", edited.join(", ")));
            }
            let other: Vec<String> = applied
                .iter()
                .filter(|(_, c)| c != "timeout")
                .map(|(r, c)| format!("{r} {c}"))
                .collect();
            if !other.is_empty() {
                notes.push(format!("proposal applied: {}", other.join(", ")));
            }
            let timed_out: Vec<&str> = applied
                .iter()
                .filter(|(_, c)| c == "timeout")
                .map(|(r, _)| r.as_str())
                .collect();
            if !timed_out.is_empty() {
                notes.push(format!(
                    "{} auto-approved after timeout",
                    timed_out.join(", ")
                ));
            }
            let head = if notes.is_empty() {
                "[APPROVED] sub-agent models".to_string()
            } else {
                format!("[APPROVED] sub-agent models ({})", notes.join("; "))
            };
            Ok(self.result(&head, session))
        })
    }
}
