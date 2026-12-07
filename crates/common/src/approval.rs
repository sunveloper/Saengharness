//! Owner approval card file protocol, shared by the harness (writes requests, waits, times out)
//! and the bot (posts the card, writes the owner's click, expires leftovers at boot).
//! Design: docs/designs/anvil-soft-block-and-approval.md (Part 2, Lifecycle / Bot side).
//!
//! Layout: `<session>/approvals/<id>.request.json` and `<id>.decision.json`. The decision file is
//! written once with `create_new`: the first writer wins (owner click vs harness timeout vs boot).
//! ponytail: no sandbox; a same-user shell can forge a decision file (design Risks, forgery ceiling).

use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Seconds the harness waits for a decision; parsed by [`timeout_s_from_env`].
pub const APPROVAL_TIMEOUT_ENV: &str = "SAENGHARNESS_APPROVAL_TIMEOUT_S";
/// `attended` | `unattended` (unattended turns never raise a card).
pub const APPROVAL_MODE_ENV: &str = "SAENGHARNESS_APPROVAL_MODE";
/// JSON array of keys granted for the session; parsed by [`grants_from_env`].
pub const TOOL_GRANTS_ENV: &str = "SAENGHARNESS_TOOL_GRANTS";
/// Comma list of approval kinds the owner's message orders; an unattended turn still raises a
/// card for those kinds.
pub const ORDERED_KINDS_ENV: &str = "SAENGHARNESS_APPROVAL_ORDERED";

/// Approval kinds that always raise the owner's card, attended or unattended: an unattended turn
/// (`[orchestrator] bypass_approval_wait`) never answers them alone (design thread-settings P7).
pub const ALWAYS_CARD_KINDS: &[&str] = &["shell:push_in_place"];

/// The kind of an approval key: `<kind>-<12 hex>` (`harness::shell_guard::approval_key`) minus
/// the hash, else the key itself.
pub fn key_kind(key: &str) -> &str {
    match key.rsplit_once('-') {
        Some((kind, hash)) if hash.len() == 12 && hash.bytes().all(|c| c.is_ascii_hexdigit()) => {
            kind
        }
        _ => key,
    }
}

/// `key` (or its kind) is one of [`ALWAYS_CARD_KINDS`].
pub fn always_cards(key: &str) -> bool {
    ALWAYS_CARD_KINDS.contains(&key_kind(key))
}

/// `key` is an always-card kind with no command hash (`shell:push_in_place`): its session grant
/// holds for the whole thread until `!clear`, not one task (owner 2026-12-07).
pub fn thread_wide(key: &str) -> bool {
    ALWAYS_CARD_KINDS.contains(&key)
}

pub const TIMEOUT_DEFAULT_S: u64 = 3540;
/// Default wait of a sub-agent model card (`[anvil] models_card_timeout_s`).
pub const MODELS_TIMEOUT_DEFAULT_S: u64 = 180;
/// Seconds a `sub_agent_models` card waits; parsed by [`models_timeout_s_from_env`].
pub const MODELS_TIMEOUT_ENV: &str = "SAENGHARNESS_MODELS_CARD_TIMEOUT_S";
pub const TIMEOUT_MIN_S: u64 = 30;
pub const TIMEOUT_MAX_S: u64 = 3540;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    pub key: String,
    pub tool: String,
    pub args_preview: String,
    pub reason: String,
    pub role: String,
    pub agent: String,
    /// Unix ms.
    pub created: u64,
    pub timeout_s: u64,
    /// `tool` (a tool / bundle / shell grant card) or `sub_agent_models`; absent in older files = `tool`.
    #[serde(default = "tool_kind")]
    pub kind: String,
    /// Kind-specific data (the `sub_agent_models` proposal); `None` for `tool`.
    #[serde(default)]
    pub payload: Option<serde_json::Value>,
}

fn tool_kind() -> String {
    "tool".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    Once,
    Session,
    Reject,
    Timeout,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub decision: DecisionKind,
    /// `owner` | `harness` | `boot`.
    pub by: String,
    /// Unix ms.
    pub at: u64,
    /// The owner's answer data (the `sub_agent_models` roles); `None` for a plain decision.
    #[serde(default)]
    pub payload: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decided {
    /// This call wrote the decision.
    Written,
    /// Another writer won; its decision.
    Already(Decision),
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 32 lowercase hex chars from OS randomness.
pub fn new_id() -> String {
    let mut b = [0u8; 16];
    if let Err(e) = getrandom::fill(&mut b) {
        // ponytail: no OS randomness; clock nanos keep ids distinct, not unguessable.
        tracing::error!(error = %e, next = "clock-based id", "approval: getrandom failed");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        b = nanos.to_le_bytes();
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn is_valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

/// `bundle:<name>`, `tool:<name>`, `shell:<rule>` or `models:<roles>`, name `[a-z0-9_-]+`.
pub fn is_valid_key(key: &str) -> bool {
    let Some((prefix, name)) = key.split_once(':') else {
        return false;
    };
    matches!(prefix, "bundle" | "tool" | "shell" | "models")
        && !name.is_empty()
        && name
            .bytes()
            .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

pub fn dir(session: &Path) -> PathBuf {
    session.join("approvals")
}

fn request_path(session: &Path, id: &str) -> PathBuf {
    dir(session).join(format!("{id}.request.json"))
}

fn decision_path(session: &Path, id: &str) -> PathBuf {
    dir(session).join(format!("{id}.decision.json"))
}

fn invalid(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

/// Writes the request atomically (temp file + rename); creates the approvals dir.
pub fn write_request(session: &Path, req: &Request) -> io::Result<PathBuf> {
    if !is_valid_id(&req.id) {
        tracing::error!(id = %req.id, next = "no card", "approval: request refused, invalid id");
        return Err(invalid(format!("invalid approval id {:?}", req.id)));
    }
    let path = request_path(session, &req.id);
    let tmp = dir(session).join(format!("{}.request.json.tmp", req.id));
    let res = (|| {
        fs::create_dir_all(dir(session))?;
        let body = serde_json::to_vec(req).map_err(io::Error::other)?;
        fs::write(&tmp, body)?;
        fs::rename(&tmp, &path)
    })();
    match res {
        Ok(()) => {
            tracing::info!(id = %req.id, key = %req.key, tool = %req.tool, "approval: request written");
            Ok(path)
        }
        Err(e) => {
            tracing::error!(id = %req.id, path = %path.display(), error = %e, next = "caller returns error", "approval: request write failed");
            Err(e)
        }
    }
}

pub fn read_request(session: &Path, id: &str) -> io::Result<Request> {
    if !is_valid_id(id) {
        return Err(invalid(format!("invalid approval id {id:?}")));
    }
    let path = request_path(session, id);
    let text = fs::read_to_string(&path)?;
    serde_json::from_str(&text).map_err(|e| {
        tracing::error!(id, path = %path.display(), error = %e, next = "request ignored", "approval: request unreadable");
        io::Error::new(io::ErrorKind::InvalidData, e)
    })
}

/// First writer wins: the full JSON goes to a synced temp file, then `hard_link` publishes it
/// (atomic create-if-absent on NTFS and POSIX), so a reader never sees a half-written decision.
/// If a decision already exists, return it.
/// Refuses an invalid id or one with no request file (a forged decision is never written).
pub fn decide(session: &Path, id: &str, d: Decision) -> io::Result<Decided> {
    if !is_valid_id(id) {
        tracing::warn!(id, "approval: decide refused, invalid id");
        return Err(invalid(format!("invalid approval id {id:?}")));
    }
    if !request_path(session, id).is_file() {
        tracing::warn!(id, "approval: decide refused, no request file");
        return Err(invalid(format!("no approval request {id}")));
    }
    let path = decision_path(session, id);
    let tmp = dir(session).join(format!("{id}.decision.json.{}.tmp", new_id()));
    let body = serde_json::to_vec(&d).map_err(io::Error::other)?;
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| f.write_all(&body).and_then(|()| f.sync_all()));
    let linked = written.and_then(|()| fs::hard_link(&tmp, &path));
    if let Err(e) = fs::remove_file(&tmp)
        && e.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(id, path = %tmp.display(), error = %e, next = "tmp left behind", "approval: tmp remove failed");
    }
    match linked {
        Ok(()) => {
            tracing::info!(id, decision = ?d.decision, by = %d.by, "approval: decided");
            Ok(Decided::Written)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let existing = read_decision(session, id)?
                .ok_or_else(|| io::Error::other(format!("decision {id} vanished")))?;
            tracing::warn!(id, existing = ?existing.decision, attempted = ?d.decision, "approval: decision already set");
            Ok(Decided::Already(existing))
        }
        Err(e) => {
            tracing::error!(id, path = %path.display(), tmp = %tmp.display(), error = %e, next = "caller returns error", "approval: decision write failed");
            Err(e)
        }
    }
}

/// `Ok(None)` = no decision yet; `Err` = unreadable (the caller treats it as reject).
pub fn read_decision(session: &Path, id: &str) -> io::Result<Option<Decision>> {
    if !is_valid_id(id) {
        return Err(invalid(format!("invalid approval id {id:?}")));
    }
    let path = decision_path(session, id);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            tracing::error!(id, path = %path.display(), error = %e, next = "treat as reject", "approval: decision unreadable");
            return Err(e);
        }
    };
    if text.is_empty() {
        // Only an older writer or a crash leaves this; pending, never a reject.
        tracing::warn!(id, path = %path.display(), next = "treat as pending", "approval: empty decision file");
        return Ok(None);
    }
    match serde_json::from_str(&text) {
        Ok(d) => Ok(Some(d)),
        Err(e) => {
            tracing::error!(id, path = %path.display(), error = %e, next = "treat as reject", "approval: decision unreadable");
            Err(io::Error::new(io::ErrorKind::InvalidData, e))
        }
    }
}

/// Requests with no decision file, sorted by `created`.
pub fn pending(session: &Path) -> Vec<Request> {
    let d = dir(session);
    let entries = match fs::read_dir(&d) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            tracing::error!(path = %d.display(), error = %e, next = "no pending listed", "approval: dir unreadable");
            return Vec::new();
        }
    };
    let mut out: Vec<Request> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let id = name.strip_suffix(".request.json")?.to_string();
            if !is_valid_id(&id) || decision_path(session, &id).exists() {
                return None;
            }
            match read_request(session, &id) {
                Ok(r) => Some(r),
                Err(err) => {
                    tracing::error!(id, error = %err, next = "skipped", "approval: pending request unreadable");
                    None
                }
            }
        })
        .collect();
    out.sort_by_key(|r| r.created);
    out
}

/// Answers every pending request `unavailable` by `by`; returns the ids this call decided.
pub fn expire_pending(session: &Path, by: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for r in pending(session) {
        let d = Decision {
            decision: DecisionKind::Unavailable,
            by: by.to_string(),
            at: now_ms(),
            payload: None,
        };
        match decide(session, &r.id, d) {
            Ok(Decided::Written) => {
                tracing::info!(id = %r.id, by, "approval: expired");
                ids.push(r.id);
            }
            Ok(Decided::Already(_)) => {}
            Err(e) => {
                tracing::error!(id = %r.id, error = %e, next = "left pending", "approval: expire failed")
            }
        }
    }
    ids
}

/// Timeout seconds: unset/invalid = `default` (+ WARN naming `env`), clamped to 30..=3540.
fn parse_clamped_s(raw: Option<&str>, env: &str, default: u64) -> u64 {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => default,
        Some(s) => match s.parse::<u64>() {
            Ok(n) => n.clamp(TIMEOUT_MIN_S, TIMEOUT_MAX_S),
            Err(e) => {
                tracing::warn!(env, value = s, error = %e, default, "approval: bad timeout, using default");
                default
            }
        },
    }
}

/// Card timeout seconds: unset/invalid = 3540, clamped to 30..=3540.
pub fn parse_timeout_s(raw: Option<&str>) -> u64 {
    parse_clamped_s(raw, APPROVAL_TIMEOUT_ENV, TIMEOUT_DEFAULT_S)
}

/// Sub-agent model card seconds: unset/invalid = 180, clamped to 30..=3540.
pub fn parse_models_timeout_s(raw: Option<&str>) -> u64 {
    parse_clamped_s(raw, MODELS_TIMEOUT_ENV, MODELS_TIMEOUT_DEFAULT_S)
}

/// Grant keys from a JSON array; bad JSON = empty + WARN.
pub fn parse_grants(raw: Option<&str>) -> Vec<String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    match serde_json::from_str::<Vec<String>>(s) {
        Ok(v) => v
            .into_iter()
            .filter(|k| {
                let ok = is_valid_key(k);
                if !ok {
                    tracing::warn!(env = TOOL_GRANTS_ENV, key = %k, "approval: invalid grant key dropped");
                }
                ok
            })
            .collect(),
        Err(e) => {
            tracing::warn!(env = TOOL_GRANTS_ENV, error = %e, next = "no grants", "approval: bad grants json");
            Vec::new()
        }
    }
}

pub fn timeout_s_from_env() -> u64 {
    parse_timeout_s(std::env::var(APPROVAL_TIMEOUT_ENV).as_deref().ok()) // silent-ok: unset = default
}

pub fn models_timeout_s_from_env() -> u64 {
    parse_models_timeout_s(std::env::var(MODELS_TIMEOUT_ENV).as_deref().ok()) // silent-ok: unset = default
}

pub fn grants_from_env() -> Vec<String> {
    parse_grants(std::env::var(TOOL_GRANTS_ENV).as_deref().ok()) // silent-ok: unset = no grants
}
