//! The owner's sub-agent models card (docs/designs/sub-agent-model-selection.md, "Discord card").
//! An `approval_request` of kind [`REQUEST_KIND`] (the harness `set_sub_agent_models` tool, one
//! request per role, key `models:<role>`) is posted here instead of the 3-button card
//! ([`crate::approval_card::post`] routes by kind). One card = one role (the only key of
//! `payload.proposal`; several = first in sorted order, the rest WARN-ignored). The owner edits it
//! to any resolving profile and offered effort (no ceiling, no same-provider rule), then approves
//! (`Once` + payload `{roles, edited}`) or resets to the proposal. No click (timeout / unavailable)
//! = the orchestrator's proposal runs; the final text says so. Old `reject` / `role` custom ids
//! parse to `None`. Draft state: `<session>/approvals/<id>.draft.json`. Rows: provider, model,
//! effort, buttons Approve / Reset. The shown effort options and the approve check read one
//! resolver ([`crate::profiles::offered_efforts`]).
//! Design: docs/designs/sub-agent-models-per-role-cards.md.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use common::approval::{self, Decided, Decision, DecisionKind, Request};
use common::config::profiles::{self, Catalog};
use serde::{Deserialize, Serialize};
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{ButtonStyle, SelectMenuOption};

use crate::backend_taxonomy::{effort_label, model_name, provider_name, provider_rank};
use crate::cards::PREFIX;
use crate::components::{button, option, row, select};
use crate::out::{DeleteButton, Edit, Message};
use crate::profiles::{
    Resolved, offered_efforts, provider_pick, sub_agent_profile, sub_agent_rows,
};
use crate::t;

/// Custom id kind: `saengharness:models:<id>:<field>`.
pub const KIND: &str = "models";
/// `common::approval::Request.kind` of a sub-agent models request.
pub const REQUEST_KIND: &str = "sub_agent_models";
/// Options per page when a list needs paging: Discord's 25 minus the `More…` option.
const PAGE: usize = 24;
const MAX_OPTIONS: usize = 25;
/// The `More…` option value: the next page, wrapping to the first.
pub const MORE: &str = "__more__";
/// The one disabled option of an effort select with nothing offered.
const NO_EFFORT: &str = "__none__";
const REASON_CHARS: usize = 500;

/// One role's model: a profile key and the effort it runs (`None` = no effort dimension).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub profile: String,
    pub effort: Option<String>,
}

/// The card's edit state, saved beside the request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub roles: BTreeMap<String, Choice>,
    pub selected_role: String,
    #[serde(default)]
    pub provider_page: usize,
    #[serde(default)]
    pub model_page: usize,
    /// The `config.toml` the catalog is read from (the bot's, set at post).
    pub config: PathBuf,
}

/// A click's field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Provider,
    Model,
    Effort,
    Approve,
    Reset,
}

const ACTIONS: [(Action, &str); 5] = [
    (Action::Provider, "provider"),
    (Action::Model, "model"),
    (Action::Effort, "effort"),
    (Action::Approve, "approve"),
    (Action::Reset, "reset"),
];

/// `req` is a sub-agent models request.
pub fn is_models(req: &Request) -> bool {
    req.kind == REQUEST_KIND
}

/// `saengharness:models:<id>:<field>`.
pub fn custom_id(id: &str, action: Action) -> String {
    let field = ACTIONS
        .iter()
        .find(|(a, _)| *a == action)
        .map_or("", |(_, f)| f); // silent-ok: every Action is in ACTIONS
    format!("{PREFIX}{KIND}:{id}:{field}")
}

/// `saengharness:models:<id>:<field>` -> (id, action); an invalid id or field = `None`.
pub fn click_action(custom_id: &str) -> Option<(String, Action)> {
    let rest = custom_id.strip_prefix(PREFIX)?.strip_prefix(KIND)?;
    let (id, field) = rest.strip_prefix(':')?.split_once(':')?;
    let action = ACTIONS.iter().find(|(_, f)| *f == field)?.0;
    approval::is_valid_id(id).then(|| (id.to_string(), action))
}

fn draft_path(session: &Path, id: &str) -> PathBuf {
    approval::dir(session).join(format!("{id}.draft.json"))
}

pub fn read_draft(session: &Path, id: &str) -> io::Result<Draft> {
    let text = fs::read_to_string(draft_path(session, id))?;
    serde_json::from_str(&text).map_err(io::Error::other)
}

fn save_draft(session: &Path, id: &str, draft: &Draft) -> io::Result<()> {
    let body = serde_json::to_vec_pretty(draft).map_err(io::Error::other)?;
    fs::write(draft_path(session, id), body)
}

/// The request's `payload.proposal`; a bad or missing one = empty (the post refuses it).
pub fn proposal(req: &Request) -> BTreeMap<String, Choice> {
    section(req, "proposal")
}

/// The card's one role: the first proposal role in sorted order (a current harness sends exactly
/// one); any other role is ignored with a WARN so the answer payload stays one valid role.
fn card_proposal(req: &Request) -> BTreeMap<String, Choice> {
    let mut all = proposal(req);
    if all.len() > 1 {
        let first = all.keys().next().cloned().unwrap_or_default(); // silent-ok: len > 1
        let ignored: Vec<String> = all.keys().filter(|r| **r != first).cloned().collect();
        tracing::warn!(op = "models_card", id = %req.id, role = %first, ?ignored, next = "card shows the first role only", "models card: proposal holds several roles");
        all.retain(|r, _| *r == first);
    }
    all
}

/// `payload.<name>` as role -> choice (extra fields such as `active.by` ignored); bad or missing =
/// empty.
fn section(req: &Request, name: &str) -> BTreeMap<String, Choice> {
    req.payload
        .as_ref()
        .and_then(|p| serde_json::from_value(p[name].clone()).ok())
        .unwrap_or_default() // silent-ok: an empty proposal is refused by `open`, logged there; no active = no marker
}

/// The effort a newly picked profile starts at: its own when offered, else the first offered,
/// else none.
fn start_effort(r: &Resolved) -> Option<String> {
    let offered = offered_efforts(&r.provider, &r.profile.model);
    r.profile
        .effort
        .as_deref()
        .filter(|e| offered.contains(e))
        .or(offered.first().copied())
        .map(str::to_string)
}

/// Every resolving profile (the offered set the harness gets), resolved, file order.
fn offered(catalog: &Catalog) -> Vec<Resolved> {
    sub_agent_rows(catalog)
        .iter()
        .filter_map(|(name, _)| sub_agent_profile(catalog, name))
        .collect()
}

/// `(key, display)` of every provider with a resolving profile, taxonomy order.
fn providers(catalog: &Catalog) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for r in offered(catalog) {
        if !out.iter().any(|(k, _)| *k == r.provider.name) {
            out.push((
                r.provider.name.clone(),
                provider_name(&r.provider).to_owned(),
            ));
        }
    }
    out.sort_by_key(|(k, _)| provider_rank(k));
    out
}

/// `(profile key, model display)` of `provider`'s resolving profiles, file order.
fn models(catalog: &Catalog, provider: &str) -> Vec<(String, String)> {
    offered(catalog)
        .into_iter()
        .filter(|r| r.provider.name == provider)
        .map(|r| {
            let label = model_name(&r.provider, &r.profile).to_owned();
            (r.profile.name, label)
        })
        .collect()
}

/// `items` as select options, `current` the default; over 25: page `page` (wrapped) of 24 plus a
/// `More…` option.
fn paged(items: &[(String, String)], page: usize, current: &str) -> Vec<SelectMenuOption> {
    let opt = |(value, label): &(String, String)| {
        let label: String = label.chars().take(100).collect();
        option(label, value.clone(), None, None, value == current)
    };
    if items.len() <= MAX_OPTIONS {
        return items.iter().map(opt).collect();
    }
    let pages = items.len().div_ceil(PAGE);
    let page = page % pages;
    let mut out: Vec<_> = items.iter().skip(page * PAGE).take(PAGE).map(opt).collect();
    out.push(option(
        t!(th: "ถัดไป…", en: "More…").to_owned(),
        MORE.to_owned(),
        Some(format!("{}/{pages}", page + 1)),
        None,
        false,
    ));
    out
}

/// One role's line: role, provider, model, effort and `proposed` / `edited`, plus
/// `current: <profile>/<effort>` when the request's `active` mapping holds that role at another
/// choice than the proposal.
fn role_line(
    catalog: &Catalog,
    role: &str,
    c: &Choice,
    proposed: Option<&Choice>,
    active: Option<&Choice>,
) -> String {
    let (provider, model) = sub_agent_profile(catalog, &c.profile).map_or_else(
        || ("?".to_owned(), c.profile.clone()),
        |r| {
            (
                provider_name(&r.provider).to_owned(),
                model_name(&r.provider, &r.profile).to_owned(),
            )
        },
    );
    let effort = c
        .effort
        .as_deref()
        .map_or_else(|| "-".to_owned(), effort_label);
    let mark = if proposed == Some(c) {
        t!(th: "เสนอ", en: "proposed")
    } else {
        t!(th: "แก้แล้ว", en: "edited")
    };
    let current = match active {
        Some(a) if Some(a) != proposed => {
            let effort = a.effort.as_deref().unwrap_or("none");
            t!(
                th: format!("; ปัจจุบัน: {}/{effort}", a.profile),
                en: format!("; current: {}/{effort}", a.profile)
            )
        }
        _ => String::new(),
    };
    format!("• `{role}` — {provider} · {model} · {effort} ({mark}{current})")
}

fn lines(catalog: &Catalog, req: &Request, roles: &BTreeMap<String, Choice>) -> String {
    let proposed = proposal(req);
    let active = section(req, "active");
    roles
        .iter()
        .map(|(role, c)| role_line(catalog, role, c, proposed.get(role), active.get(role)))
        .collect::<Vec<_>>()
        .join("\n")
}

fn deadline(req: &Request) -> String {
    #[allow(clippy::cast_precision_loss)]
    let at = req.created as f64 / 1000.0 + req.timeout_s as f64;
    crate::live_progress::clock(at)
}

/// The pending card's text.
pub fn text(
    req: &Request,
    draft: &Draft,
    catalog: &Catalog,
    owner_set: bool,
    error: Option<&str>,
) -> String {
    let reason = common::text::clip_chars(req.reason.trim(), REASON_CHARS);
    let lines = lines(catalog, req, &draft.roles);
    let deadline = deadline(req);
    let role = &draft.selected_role;
    let mut text = t!(
        th: format!("🧩 **ขออนุมัติ model ของ sub-agent: {role}**\n{lines}\nเหตุผล: {reason}\nรอถึง {deadline} · ไม่กด = ใช้ค่าที่ orchestrator เสนอ"),
        en: format!("🧩 **Sub-agent model to approve: {role}**\n{lines}\nReason: {reason}\nWaits until {deadline} · no click = the orchestrator's proposal runs")
    );
    if let Some(error) = error {
        text.push_str(&t!(
            th: format!("\n❌ อนุมัติไม่ได้: {error}"),
            en: format!("\n❌ Not approved: {error}")
        ));
    }
    if !owner_set {
        text.push_str(t!(
            th: "\n⚠️ ต้องตั้ง DISCORD_OWNER_ID ก่อน ปุ่มนี้จึงจะใช้ได้",
            en: "\n⚠️ Approval needs DISCORD_OWNER_ID; these controls are refused without it"
        ));
    }
    text
}

/// The card's 4 rows: provider, model, effort selects, then Approve / Reset.
pub fn components(id: &str, draft: &Draft, catalog: &Catalog) -> Vec<Component> {
    let role = draft.selected_role.as_str();
    let current = draft.roles.get(role);
    let resolved = current.and_then(|c| sub_agent_profile(catalog, &c.profile));
    let provider = resolved
        .as_ref()
        .map_or_else(String::new, |r| r.provider.name.clone());
    let profile = current.map_or("", |c| c.profile.as_str());
    let effort = current.and_then(|c| c.effort.as_deref());
    let efforts: Vec<&str> = resolved
        .as_ref()
        .map(|r| offered_efforts(&r.provider, &r.profile.model))
        .unwrap_or_default(); // silent-ok: a profile gone from the file offers no effort
    let effort_select = if efforts.is_empty() {
        select(
            custom_id(id, Action::Effort),
            t!(th: "⚡ Effort: ไม่มี", en: "⚡ Effort: none").to_owned(),
            vec![option("default".into(), NO_EFFORT.into(), None, None, true)],
            true,
        )
    } else {
        let items: Vec<(String, String)> = efforts
            .iter()
            .map(|e| ((*e).to_owned(), effort_label(e)))
            .collect();
        select(
            custom_id(id, Action::Effort),
            "⚡ Effort".to_owned(),
            paged(&items, 0, effort.unwrap_or("")),
            false,
        )
    };
    vec![
        row(vec![select(
            custom_id(id, Action::Provider),
            "🏢 Provider".to_owned(),
            paged(&providers(catalog), draft.provider_page, &provider),
            false,
        )]),
        row(vec![select(
            custom_id(id, Action::Model),
            "🧮 Model".to_owned(),
            paged(&models(catalog, &provider), draft.model_page, profile),
            false,
        )]),
        row(vec![effort_select]),
        row(vec![
            button(
                custom_id(id, Action::Approve),
                t!(th: "อนุมัติ", en: "Approve"),
                None,
                ButtonStyle::Success,
                false,
            ),
            button(
                custom_id(id, Action::Reset),
                t!(th: "คืนค่าที่เสนอ", en: "Reset"),
                None,
                ButtonStyle::Secondary,
                false,
            ),
        ]),
    ]
}

const ROUND_MARKER_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// Deletes `round-*.ping` markers in `dir` older than `max_age`; a failure is logged and skipped.
pub fn prune_round_markers(dir: &Path, max_age: std::time::Duration) {
    let Ok(entries) = fs::read_dir(dir) else {
        return; // silent-ok: no approval dir yet = nothing to prune
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with("round-") && name.ends_with(".ping")) {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > max_age));
        if old && let Err(e) = fs::remove_file(entry.path()) {
            tracing::error!(op = "models_card", outcome = "prune_failed", path = %entry.path().display(), error = %e, next = "marker kept", "models card: old round marker not removed");
        }
    }
}

/// True for the first card of a round (`payload.round`, one `set_sub_agent_models` call): that
/// card pings the owner, later ones stay quiet. An atomic marker file in the approval dir keeps
/// it once across cards and restarts. No round id = always ping; an unwritable marker = ping.
fn first_of_round(session: &Path, req: &Request) -> bool {
    let Some(round) = req
        .payload
        .as_ref()
        .and_then(|p| p["round"].as_str())
        .filter(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
    else {
        return true;
    };
    let dir = common::approval::dir(session);
    prune_round_markers(&dir, ROUND_MARKER_MAX_AGE);
    let made = std::fs::create_dir_all(&dir).and_then(|()| {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(format!("round-{round}.ping")))
    });
    match made {
        Ok(_) => true,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
        Err(e) => {
            tracing::error!(op = "models_card", outcome = "round_marker_failed", id = %req.id, round, error = %e, next = "card pings the owner", "models card: round marker not written");
            true
        }
    }
}

/// The card to post for `req` (blocking file io): the draft starts as the proposal and is saved.
/// `Err` = the reason no card can be posted (no proposal, unreadable config, draft not saved).
pub fn open(
    session: &Path,
    req: &Request,
    config: &Path,
    owner_set: bool,
) -> Result<Message, String> {
    let roles = card_proposal(req);
    let Some(first) = roles.keys().next().cloned() else {
        return Err("request has no proposal".into());
    };
    let catalog = profiles::read(config).map_err(|e| e.to_string())?;
    let draft = Draft {
        roles,
        selected_role: first,
        config: config.to_path_buf(),
        ..Draft::default()
    };
    save_draft(session, &req.id, &draft).map_err(|e| format!("draft not saved: {e}"))?;
    let notify = owner_set && first_of_round(session, req);
    if notify {
        tracing::info!(op = "models_card", outcome = "owner_mention", id = %req.id, key = %req.key, "models card: first card of the round pings the owner");
    }
    Ok(Message {
        content: text(req, &draft, &catalog, owner_set, None),
        components: components(&req.id, &draft, &catalog),
        delete_button: DeleteButton::Never,
        notify,
        ..Message::default()
    })
}

/// The roles whose draft differs from the proposal.
fn edited(req: &Request, roles: &BTreeMap<String, Choice>) -> Vec<String> {
    let proposed = proposal(req);
    roles
        .iter()
        .filter(|(role, c)| proposed.get(*role) != Some(*c))
        .map(|(role, _)| role.clone())
        .collect()
}

/// Every draft role valid for the owner: the profile resolves; the effort is one of its offered
/// efforts, or none when it offers none. No ceiling and no same-provider rule (owner is free).
pub fn validate(catalog: &Catalog, roles: &BTreeMap<String, Choice>) -> Result<(), String> {
    for (role, c) in roles {
        let Some(r) = sub_agent_profile(catalog, &c.profile) else {
            return Err(format!(
                "{role}: profile `{}` is not in config.toml",
                c.profile
            ));
        };
        let offered = offered_efforts(&r.provider, &r.profile.model);
        let ok = match c.effort.as_deref() {
            None => offered.is_empty(),
            Some(e) => offered.contains(&e),
        };
        if !ok {
            let effort = c.effort.as_deref().unwrap_or("none");
            let allowed = if offered.is_empty() {
                "none".to_owned()
            } else {
                offered.join(", ")
            };
            return Err(format!(
                "{role}: effort `{effort}` is not offered by `{}` (allowed: {allowed})",
                c.profile
            ));
        }
    }
    Ok(())
}

fn state(kind: DecisionKind) -> &'static str {
    match kind {
        DecisionKind::Once | DecisionKind::Session => t!(th: "✅ อนุมัติแล้ว", en: "✅ Approved"),
        // `Reject` cannot come from this card any more (an old card's decision): the proposal runs.
        DecisionKind::Reject | DecisionKind::Timeout | DecisionKind::Unavailable => t!(
            th: "⌛ หมดเวลา: ใช้ค่าที่ orchestrator เสนอ",
            en: "⌛ timed out: the proposal runs"
        ),
    }
}

/// `<role>: <profile>/<effort>` per proposal role, one per line.
fn proposal_lines(req: &Request) -> String {
    proposal(req)
        .iter()
        .map(|(role, c)| {
            format!(
                "{role}: {}/{}",
                c.profile,
                c.effort.as_deref().unwrap_or("none")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The final text of a decided card: the state, then the approved roles when approved, the
/// proposal line when nobody approved (the proposal runs).
pub fn final_text(req: &Request, decision: &Decision, catalog: Option<&Catalog>) -> String {
    let head = format!("🧩 `{}`: {}", req.key, state(decision.decision));
    let roles: Option<BTreeMap<String, Choice>> = decision
        .payload
        .as_ref()
        .and_then(|p| serde_json::from_value(p["roles"].clone()).ok());
    match (roles, catalog) {
        (Some(roles), Some(catalog)) => format!("{head}\n{}", lines(catalog, req, &roles)),
        _ if matches!(
            decision.decision,
            DecisionKind::Once | DecisionKind::Session
        ) =>
        {
            head
        }
        _ => format!("{head}\n{}", proposal_lines(req)),
    }
}

/// [`final_text`] for a close the harness made (timeout) or a decision read from the file:
/// reads the draft's catalog when it can.
pub fn closed_text(session: &Path, req: &Request, kind: DecisionKind) -> String {
    let decision = approval::read_decision(session, &req.id)
        .ok()
        .flatten() // silent-ok: display only; the kind from the event stands in
        .unwrap_or(Decision {
            decision: kind,
            by: String::new(),
            at: 0,
            payload: None,
        });
    let catalog = read_draft(session, &req.id)
        .ok() // silent-ok: no draft = the head line only
        .and_then(|d| profiles::read(&d.config).ok());
    final_text(req, &decision, catalog.as_ref())
}

fn closed(text: String) -> Edit {
    Edit {
        content: Some(text),
        components: Some(Vec::new()),
        delete_button: DeleteButton::Never,
        ..Edit::default()
    }
}

fn pending(req: &Request, draft: &Draft, catalog: &Catalog, error: Option<&str>) -> Edit {
    Edit {
        content: Some(text(req, draft, catalog, true, error)),
        components: Some(components(&req.id, draft, catalog)),
        delete_button: DeleteButton::Never,
        ..Edit::default()
    }
}

/// The owner's click `action` (select value `value`) on card `id` under `session` (blocking file
/// io): the cascade edits the draft and repaints; Approve validates then writes `Once` + payload.
/// A decided request repaints final with no components.
pub fn answer(session: &Path, id: &str, action: Action, value: Option<&str>) -> Edit {
    let failed = |error: String| {
        tracing::error!(op = "models_card", outcome = "refused", id, ?action, %error, next = "card shows the failure", "models card: click failed");
        closed(t!(
            th: format!("❌ บันทึกคำตอบไม่ได้: {error}"),
            en: format!("❌ The answer was not saved: {error}")
        ))
    };
    let req = match approval::read_request(session, id) {
        Ok(req) => req,
        Err(e) => return failed(e.to_string()),
    };
    match approval::read_decision(session, id) {
        Ok(Some(d)) => return closed(closed_text(session, &req, d.decision)),
        Ok(None) => {}
        // The decide step's create_new still refuses a second writer.
        Err(e) => {
            tracing::warn!(op = "models_card", id, error = %e, next = "treated as pending", "models card: decision unreadable")
        }
    }
    let mut draft = match read_draft(session, id) {
        Ok(d) => d,
        Err(e) => return failed(format!("draft unreadable: {e}")),
    };
    let catalog = match profiles::read(&draft.config) {
        Ok(c) => c,
        Err(e) => return failed(e.to_string()),
    };
    let value = value.unwrap_or_default(); // silent-ok: a button carries no value
    let role = draft.selected_role.clone();
    match action {
        Action::Provider if value == MORE => draft.provider_page += 1,
        Action::Model if value == MORE => draft.model_page += 1,
        Action::Provider => match provider_pick(&catalog, value)
            .ok()
            .and_then(|name| sub_agent_profile(&catalog, &name))
        {
            Some(r) => {
                draft.model_page = 0;
                draft.roles.insert(
                    role.clone(),
                    Choice {
                        effort: start_effort(&r),
                        profile: r.profile.name,
                    },
                );
            }
            None => return pending(&req, &draft, &catalog, Some(&format!("provider `{value}`"))),
        },
        Action::Model => match sub_agent_profile(&catalog, value) {
            Some(r) => {
                draft.roles.insert(
                    role.clone(),
                    Choice {
                        effort: start_effort(&r),
                        profile: r.profile.name,
                    },
                );
            }
            None => return pending(&req, &draft, &catalog, Some(&format!("model `{value}`"))),
        },
        Action::Effort => {
            if let Some(c) = draft.roles.get_mut(&role) {
                c.effort = (value != NO_EFFORT && !value.is_empty()).then(|| value.to_owned());
            }
        }
        Action::Reset => {
            draft.roles = card_proposal(&req);
            draft.provider_page = 0;
            draft.model_page = 0;
        }
        Action::Approve => return approve(session, &req, &draft, &catalog),
    }
    if let Err(e) = save_draft(session, id, &draft) {
        return failed(format!("draft not saved: {e}"));
    }
    tracing::info!(op = "models_card", outcome = "edited", id, ?action, role = %draft.selected_role, value, "models card: edited");
    pending(&req, &draft, &catalog, None)
}

fn decide(session: &Path, req: &Request, d: Decision) -> Edit {
    match approval::decide(session, &req.id, d) {
        Ok(Decided::Written) | Ok(Decided::Already(_)) => {
            closed(closed_text(session, req, DecisionKind::Unavailable))
        }
        Err(e) => {
            tracing::error!(op = "models_card", outcome = "refused", id = %req.id, error = %e, next = "harness times out", "models card: decision not written");
            closed(t!(
                th: format!("❌ บันทึกคำตอบไม่ได้: {e}"),
                en: format!("❌ The answer was not saved: {e}")
            ))
        }
    }
}

fn approve(session: &Path, req: &Request, draft: &Draft, catalog: &Catalog) -> Edit {
    if let Err(why) = validate(catalog, &draft.roles) {
        tracing::error!(op = "models_card", outcome = "refused", id = %req.id, error = %why, next = "card stays, no decision", "models card: approve refused");
        return pending(req, draft, catalog, Some(&why));
    }
    let edited = edited(req, &draft.roles);
    tracing::info!(op = "models_card", outcome = "approved", id = %req.id, roles = ?draft.roles.keys().collect::<Vec<_>>(), ?edited, "models card: approved");
    let payload = serde_json::json!({"roles": draft.roles, "edited": edited});
    decide(
        session,
        req,
        Decision {
            decision: DecisionKind::Once,
            by: "owner".into(),
            at: approval::now_ms(),
            payload: Some(payload),
        },
    )
}
