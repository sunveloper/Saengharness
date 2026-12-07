//! The owner approval card (docs/designs/anvil-soft-block-and-approval.md Part 2, Bot side).
//! [`Watch`] tails the main harness turn's stdout for `approval_request` lines and hands each new
//! one to [`run_loop`], which posts the card ([`post`]) in the turn's thread. A click (router arm
//! [`KIND`]) runs [`answer`]: a `session` choice persists the grant first (a `bundle:<name>` key
//! in `tools.txt` via `SessionStore::set_tools`, any other key in `<session>/approvals/grants.json`
//! tagged with the task's `base_sha`), then `common::approval::decide` writes the decision once.
//! [`turn_grants`] is the one resolver of the grants a turn starts with. Boot answers leftovers
//! `unavailable` ([`expire_at_boot`]) and edits their cards ([`edit_expired`]).
//! The file protocol lives in `common::approval`; nothing here writes a decision another way.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use common::approval::{self, Decided, Decision, DecisionKind, Request};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use twilight_model::channel::message::Component;
use twilight_model::channel::message::component::{ActionRow, Button, ButtonStyle};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, MessageMarker};

use crate::cards::PREFIX;
use crate::out::{DeleteButton, Edit, Message, MessageRef, Out};
use crate::runner::{RunHooks, Tick, Verdict};
use crate::session::SessionStore;
use crate::t;

/// Custom id kind: `saengharness:approve:<id>:once|session|reject`.
pub const KIND: &str = "approve";
/// `<session>/approvals/grants.json`: session grants of non-bundle keys.
pub const GRANTS_FILE: &str = "grants.json";
/// A stdout line longer than this with no newline is dropped (an event line is ~200 bytes).
const MAX_PARTIAL: usize = 64 * 1024;
const REASON_CHARS: usize = 500;

/// One card job for request `id` under `session`, in thread `channel`: `close` `None` = post the
/// card; `Some(kind)` = the harness closed the request (`approval_decision`, by not `owner`), so
/// the posted card is edited to that state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Posting {
    pub session: PathBuf,
    pub channel: u64,
    pub id: String,
    pub close: Option<DecisionKind>,
}

impl Posting {
    /// A card to post.
    pub fn open(session: PathBuf, channel: u64, id: String) -> Self {
        Self {
            session,
            channel,
            id,
            close: None,
        }
    }
}

/// The run hook of the main harness turn: every new `approval_request` id goes to the sink once.
/// A line split across polls is joined before it is parsed.
pub struct Watch {
    session: PathBuf,
    channel: u64,
    sink: UnboundedSender<Posting>,
    partial: String,
    seen: HashSet<String>,
}

impl Watch {
    pub fn new(session: PathBuf, channel: u64, sink: UnboundedSender<Posting>) -> Self {
        Self {
            session,
            channel,
            sink,
            partial: String::new(),
            seen: HashSet::new(),
        }
    }

    fn line(&mut self, line: &str) {
        if !line.contains("approval_request") && !line.contains("approval_decision") {
            return;
        }
        // silent-ok: a non-JSON stdout line is plain output, not an event
        let Ok(event) = serde_json::from_str::<Value>(line.trim()) else {
            return;
        };
        let close = match event["type"].as_str() {
            Some("approval_request") => None,
            // The owner's click already edits its own card.
            Some("approval_decision") if event["by"] == "owner" => return,
            Some("approval_decision") => {
                match serde_json::from_value::<DecisionKind>(event["decision"].clone()) {
                    Ok(kind) => Some(kind),
                    Err(e) => {
                        tracing::warn!(channel = self.channel, error = %e, reason = "unknown decision", "approval: decision event ignored");
                        return;
                    }
                }
            }
            _ => return,
        };
        let id = event["id"].as_str().unwrap_or_default(); // silent-ok: no id is refused just below
        if !approval::is_valid_id(id) {
            tracing::warn!(
                channel = self.channel,
                reason = "invalid id",
                "approval: request event ignored"
            );
            return;
        }
        if close.is_none() && !self.seen.insert(id.to_string()) {
            return;
        }
        let posting = Posting {
            session: self.session.clone(),
            channel: self.channel,
            id: id.to_string(),
            close,
        };
        if self.sink.send(posting).is_err() {
            // The poster is gone (shutdown): the harness times the request out itself.
            tracing::error!(
                id,
                channel = self.channel,
                error = "poster closed",
                next = "harness times out",
                "approval: card post failed"
            );
        }
    }
}

impl RunHooks for Watch {
    fn on_poll(&mut self, tick: &Tick<'_>) -> Verdict {
        if tick.chunk.is_empty() {
            return Verdict::Continue;
        }
        self.partial.push_str(tick.chunk);
        while let Some(at) = self.partial.find('\n') {
            let line: String = self.partial.drain(..=at).collect();
            self.line(&line);
        }
        if self.partial.len() > MAX_PARTIAL {
            self.partial.clear();
        }
        Verdict::Continue
    }
}

/// Handles every card job the sink gets, one after another, for the bot's life. `config` = the
/// bot's `config.toml` (the models card reads its profiles).
pub async fn run_loop(
    out: Out,
    owner_set: bool,
    config: PathBuf,
    mut rx: UnboundedReceiver<Posting>,
) {
    while let Some(posting) = rx.recv().await {
        handle(&out, owner_set, &config, &posting).await;
    }
}

/// One card job: post the card (and close it at once when the request was decided meanwhile),
/// or edit the posted card to the harness's close.
pub async fn handle(out: &Out, owner_set: bool, config: &Path, p: &Posting) {
    if let Some(kind) = p.close {
        close_card(out, p, kind).await;
        return;
    }
    if post(out, owner_set, config, p).await.is_none() {
        return;
    }
    match approval::read_decision(&p.session, &p.id) {
        Ok(Some(d)) => close_card(out, p, d.decision).await,
        Ok(None) => {}
        Err(e) => {
            tracing::error!(id = %p.id, channel = p.channel, error = %e, next = "card stays until a click or boot", "approval: decision unreadable after post")
        }
    }
}

fn read_card_ref(session: &Path, id: &str) -> Option<MessageRef> {
    let text = fs::read_to_string(card_path(session, id)).ok()?; // silent-ok: no card ref = the card was never posted
    let c = serde_json::from_str::<CardRef>(&text).ok()?; // silent-ok: a bad ref only skips the edit
    Some(MessageRef {
        channel: Id::new_checked(c.channel)?,
        message: Id::new_checked(c.message)?,
    })
}

/// Edits the posted card of `p` to the closed state `kind` (buttons gone).
async fn close_card(out: &Out, p: &Posting, kind: DecisionKind) {
    let Some(card) = read_card_ref(&p.session, &p.id) else {
        tracing::info!(id = %p.id, channel = p.channel, reason = "no card ref (not posted yet or post failed)", "approval: close skipped");
        return;
    };
    let req = approval::read_request(&p.session, &p.id).ok(); // silent-ok: display only; read_request logs its own error
    let text = match &req {
        Some(req) if crate::models_card::is_models(req) => {
            crate::models_card::closed_text(&p.session, req, kind)
        }
        _ => answered_text(&Outcome::Written {
            key: req.map_or_else(|| p.id.clone(), |r| r.key),
            choice: kind,
            grant_lost: false,
        }),
    };
    match out.edit(card, &closed(text)).await {
        Ok(()) => {
            tracing::info!(id = %p.id, channel = p.channel, decision = choice_name(kind), "approval: card closed")
        }
        Err(error) => {
            tracing::error!(id = %p.id, channel = p.channel, %error, next = "card keeps buttons; a click answers already", "approval: card close failed")
        }
    }
}

/// The card's custom id for `choice`.
pub fn custom_id(id: &str, choice: DecisionKind) -> String {
    format!("{PREFIX}{KIND}:{id}:{}", choice_name(choice))
}

fn choice_name(choice: DecisionKind) -> &'static str {
    match choice {
        DecisionKind::Once => "once",
        DecisionKind::Session => "session",
        DecisionKind::Reject => "reject",
        DecisionKind::Timeout => "timeout",
        DecisionKind::Unavailable => "unavailable",
    }
}

/// `saengharness:approve:<id>:<choice>` -> (id, choice); an invalid id or another choice = `None`.
pub fn click_action(custom_id: &str) -> Option<(String, DecisionKind)> {
    let rest = custom_id.strip_prefix(PREFIX)?.strip_prefix(KIND)?;
    let (id, choice) = rest.strip_prefix(':')?.split_once(':')?;
    let choice = match choice {
        "once" => DecisionKind::Once,
        "session" => DecisionKind::Session,
        "reject" => DecisionKind::Reject,
        _ => return None,
    };
    approval::is_valid_id(id).then(|| (id.to_string(), choice))
}

fn deadline(req: &Request) -> String {
    #[allow(clippy::cast_precision_loss)]
    let at = req.created as f64 / 1000.0 + req.timeout_s as f64;
    crate::live_progress::clock(at)
}

/// The pending card: who asks, the tool, key, args preview, reason, deadline; 3 buttons.
pub fn card(req: &Request, owner_set: bool) -> Message {
    let reason = common::text::clip_chars(req.reason.trim(), REASON_CHARS);
    let deadline = deadline(req);
    let mut text = t!(
        th: format!(
            "🔐 **ขออนุมัติ tool `{}`** (key `{}`)\nผู้ขอ: {} / {}\nเหตุผล: {reason}\nargs:\n```\n{}\n```\nรอถึง {deadline} · ไม่กด = timeout",
            req.tool, req.key, req.role, req.agent, req.args_preview
        ),
        en: format!(
            "🔐 **Approval asked for tool `{}`** (key `{}`)\nBy: {} / {}\nReason: {reason}\nargs:\n```\n{}\n```\nWaits until {deadline} · no click = timeout",
            req.tool, req.key, req.role, req.agent, req.args_preview
        )
    );
    if !owner_set {
        text.push_str(t!(
            th: "\n⚠️ ต้องตั้ง DISCORD_OWNER_ID ก่อน ปุ่มนี้จึงจะใช้ได้",
            en: "\n⚠️ Approval needs DISCORD_OWNER_ID; these buttons are refused without it"
        ));
    }
    let buttons = [
        (DecisionKind::Once, "Approve once", ButtonStyle::Success),
        (
            DecisionKind::Session,
            "Approve for session",
            ButtonStyle::Primary,
        ),
        (DecisionKind::Reject, "Reject", ButtonStyle::Danger),
    ]
    .into_iter()
    .map(|(choice, label, style)| {
        Component::Button(Button {
            id: None,
            custom_id: Some(custom_id(&req.id, choice)),
            disabled: false,
            emoji: None,
            label: Some(label.to_owned()),
            style,
            url: None,
            sku_id: None,
        })
    })
    .collect();
    Message {
        content: text,
        components: vec![Component::ActionRow(ActionRow {
            id: None,
            components: buttons,
        })],
        delete_button: DeleteButton::Never,
        ..Message::default()
    }
}

fn card_path(session: &Path, id: &str) -> PathBuf {
    approval::dir(session).join(format!("{id}.card.json"))
}

#[derive(Serialize, Deserialize)]
struct CardRef {
    channel: u64,
    message: u64,
}

/// Answers `id` `unavailable` by the bot; a failed write is logged (the harness times out).
fn unavailable(p: &Posting) {
    let d = Decision {
        decision: DecisionKind::Unavailable,
        by: "bot".into(),
        at: approval::now_ms(),
        payload: None,
    };
    if let Err(e) = approval::decide(&p.session, &p.id, d) {
        tracing::error!(id = %p.id, channel = p.channel, error = %e, next = "harness times out", "approval: unavailable not written");
    }
}

/// Posts the card of `p`; the message id is kept beside the request so boot can expire it. A
/// [`crate::models_card::REQUEST_KIND`] request gets the models card (profiles from `config`),
/// every other kind the 3-button [`card`]. No readable request, no models card or a failed send =
/// decision `unavailable` (the harness stops waiting).
pub async fn post(
    out: &Out,
    owner_set: bool,
    config: &Path,
    p: &Posting,
) -> Option<Id<MessageMarker>> {
    let req = match approval::read_request(&p.session, &p.id) {
        Ok(req) => req,
        Err(e) => {
            tracing::error!(id = %p.id, channel = p.channel, error = %e, next = "decision unavailable", "approval: card post failed");
            unavailable(p);
            return None;
        }
    };
    let Some(channel) = Id::<ChannelMarker>::new_checked(p.channel) else {
        tracing::error!(id = %p.id, channel = p.channel, error = "channel 0", next = "decision unavailable", "approval: card post failed");
        unavailable(p);
        return None;
    };
    let message = if crate::models_card::is_models(&req) {
        match crate::models_card::open(&p.session, &req, config, owner_set) {
            Ok(message) => message,
            Err(e) => {
                tracing::error!(op = "models_card", outcome = "post_failed", id = %p.id, channel = p.channel, error = %e, next = "decision unavailable", "models card: post failed");
                unavailable(p);
                return None;
            }
        }
    } else {
        card(&req, owner_set)
    };
    match out.send(channel, &message).await {
        Ok(message) => {
            tracing::info!(id = %p.id, channel = p.channel, key = %req.key, message_id = message.get(), "approval: card posted");
            if crate::models_card::is_models(&req) {
                tracing::info!(op = "models_card", outcome = "posted", id = %p.id, channel = p.channel, message_id = message.get(), "models card: posted");
            }
            let body = serde_json::to_vec(&CardRef {
                channel: p.channel,
                message: message.get(),
            })
            .map_err(io::Error::other);
            let path = card_path(&p.session, &p.id);
            if let Err(e) = body.and_then(|b| fs::write(&path, b)) {
                tracing::error!(id = %p.id, path = %path.display(), error = %e, next = "boot cannot edit this card", "approval: card ref not saved");
            }
            Some(message)
        }
        Err(e) => {
            if crate::models_card::is_models(&req) {
                tracing::error!(op = "models_card", outcome = "post_failed", id = %p.id, channel = p.channel, key = %req.key, error = %e, next = "decision unavailable", "models card: send failed");
            }
            tracing::error!(id = %p.id, channel = p.channel, error = %e, next = "decision unavailable", "approval: card post failed");
            unavailable(p);
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Grant {
    key: String,
    base_sha: String,
    at: u64,
}

fn grants_path(session: &Path) -> PathBuf {
    approval::dir(session).join(GRANTS_FILE)
}

fn read_grants(session: &Path) -> Vec<Grant> {
    let path = grants_path(session);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            tracing::error!(path = %path.display(), error = %e, next = "no task grants", "approval: grants unreadable");
            return Vec::new();
        }
    };
    serde_json::from_str(&text).unwrap_or_else(|e| {
        tracing::error!(path = %path.display(), error = %e, next = "no task grants", "approval: grants unreadable");
        Vec::new()
    })
}

fn base_sha(session: &Path) -> String {
    common::orchestrator_turn::read(session)
        .map(|t| t.base_sha)
        .unwrap_or_default() // silent-ok: no task file = no task, grants tagged ""
}

fn add_grant(session: &Path, key: &str) -> io::Result<()> {
    let sha = base_sha(session);
    let mut grants = read_grants(session);
    if grants
        .iter()
        .any(|g| g.key == key && (g.base_sha == sha || approval::thread_wide(key)))
    {
        return Ok(());
    }
    grants.push(Grant {
        key: key.to_string(),
        base_sha: sha,
        at: approval::now_ms(),
    });
    let path = grants_path(session);
    let tmp = path.with_extension(format!("json.{}.tmp", approval::new_id()));
    let body = serde_json::to_vec_pretty(&grants).map_err(io::Error::other)?;
    let written = fs::create_dir_all(approval::dir(session))
        .and_then(|()| fs::write(&tmp, body))
        .and_then(|()| fs::rename(&tmp, &path));
    if written.is_err() {
        let _ = fs::remove_file(&tmp); // silent-ok: best-effort temp cleanup; the write error is returned
    }
    written
}

/// The one resolver of the grants a thread's next turn starts with (`SAENGHARNESS_TOOL_GRANTS`):
/// the `tools.txt` bundles as `bundle:<name>`, then the `grants.json` keys of the current task,
/// plus a thread-wide key (`approval::thread_wide`, the push card) of any task: it lasts until
/// `!clear` removes the session dir (owner 2026-12-07).
pub fn turn_grants(sessions: &SessionStore, channel: u64) -> Vec<String> {
    let session = sessions.dir(channel);
    let mut keys: Vec<String> = sessions
        .get_tools(channel)
        .into_iter()
        .map(|b| format!("bundle:{b}"))
        .collect();
    let sha = base_sha(&session);
    for g in read_grants(&session) {
        let live = g.base_sha == sha || approval::thread_wide(&g.key);
        if live && approval::is_valid_key(&g.key) && !keys.contains(&g.key) {
            keys.push(g.key);
        }
    }
    keys
}

/// Persists a session grant of `key` for thread `channel`; the store name for the log.
fn persist_grant(sessions: &SessionStore, channel: u64, key: &str) -> Result<&'static str, String> {
    if let Some(bundle) = key.strip_prefix("bundle:") {
        if crate::session::unlockable(bundle).is_empty() {
            return Err(format!("unknown bundle {bundle}"));
        }
        let mut tools = sessions.get_tools(channel);
        if !tools.iter().any(|t| t == bundle) {
            tools.push(bundle.to_string());
        }
        return if sessions.set_tools(channel, &tools) {
            Ok("tools.txt")
        } else {
            Err("tools.txt not written".into())
        };
    }
    add_grant(&sessions.dir(channel), key)
        .map(|()| GRANTS_FILE)
        .map_err(|e| e.to_string())
}

/// What a click did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// This click wrote `choice`; `grant_lost` = a session click whose grant could not be saved,
    /// so `choice` is `once`.
    Written {
        key: String,
        choice: DecisionKind,
        grant_lost: bool,
    },
    /// Another writer won; `granted` = this click's session grant was still persisted.
    Already {
        key: String,
        existing: DecisionKind,
        granted: bool,
    },
    /// No request, or the decision could not be written (logged).
    Failed { error: String },
}

/// The owner's click `choice` on request `id` of thread `channel` (blocking file io). A `session`
/// choice persists the grant before the decision; a decide error is a failure, never retried.
pub fn answer(
    sessions: &SessionStore,
    channel: u64,
    id: &str,
    choice: DecisionKind,
    user: u64,
) -> Outcome {
    let session = sessions.dir(channel);
    tracing::info!(id, choice = choice_name(choice), user, "approval: click");
    let req = match approval::read_request(&session, id) {
        Ok(r) => r,
        Err(e) => {
            tracing::error!(id, channel, error = %e, next = "card shows the failure", "approval: click request unreadable");
            return Outcome::Failed {
                error: e.to_string(),
            };
        }
    };
    let mut granted = false;
    let mut grant_lost = false;
    let mut choice = choice;
    if choice == DecisionKind::Session {
        match persist_grant(sessions, channel, &req.key) {
            Ok(store) => {
                granted = true;
                tracing::info!(id, key = %req.key, store, "approval: grant persisted");
            }
            Err(e) => {
                // Never tell the model "session" without the grant: approve this call only.
                let store = if req.key.starts_with("bundle:") {
                    "tools.txt"
                } else {
                    GRANTS_FILE
                };
                tracing::error!(id, key = %req.key, store, channel, error = %e, next = "decided once", "approval: session grant not saved");
                grant_lost = true;
                choice = DecisionKind::Once;
            }
        }
    }
    let d = Decision {
        decision: choice,
        by: "owner".into(),
        at: approval::now_ms(),
        payload: None,
    };
    match approval::decide(&session, id, d) {
        Ok(Decided::Written) => Outcome::Written {
            key: req.key,
            choice,
            grant_lost,
        },
        Ok(Decided::Already(existing)) => Outcome::Already {
            key: req.key,
            existing: existing.decision,
            granted,
        },
        Err(e) => {
            tracing::error!(id, channel, error = %e, next = "card shows the failure; harness times out", "approval: decision write failed");
            Outcome::Failed {
                error: e.to_string(),
            }
        }
    }
}

fn state_label(kind: DecisionKind) -> &'static str {
    match kind {
        DecisionKind::Once => "✅ Approve once",
        DecisionKind::Session => "✅ Approve for session",
        DecisionKind::Reject => "❌ Reject",
        DecisionKind::Timeout => t!(th: "⌛ หมดเวลา (timed out)", en: "⌛ timed out"),
        DecisionKind::Unavailable => {
            t!(th: "⌛ หมดอายุ (expired)", en: "⌛ expired (the turn ended)")
        }
    }
}

/// The card text after a click.
pub fn answered_text(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Written {
            key,
            choice,
            grant_lost,
        } => {
            let mut text = t!(
                th: format!("🔐 `{key}`: {}", state_label(*choice)),
                en: format!("🔐 `{key}`: {}", state_label(*choice))
            );
            if *grant_lost {
                text.push_str(t!(
                    th: "\n⚠️ บันทึกสิทธิ์ทั้ง session ไม่ได้ (session grant not saved) จึงอนุมัติแค่ครั้งนี้",
                    en: "\n⚠️ The session grant could not be saved, so only this call was approved"
                ));
            }
            text
        }
        Outcome::Already {
            key,
            existing,
            granted,
        } => {
            let mut text = t!(
                th: format!("🔐 `{key}` ตอบไปแล้ว (already answered): {}", state_label(*existing)),
                en: format!("🔐 `{key}` was already answered: {}", state_label(*existing))
            );
            if *granted {
                text.push_str(t!(
                    th: "\nสิทธิ์ทั้ง session บันทึกแล้ว มีผลตั้งแต่ turn ถัดไป (next turn)",
                    en: "\nThe session grant is saved; it applies from the next turn"
                ));
            }
            text
        }
        Outcome::Failed { error } => t!(
            th: format!("❌ บันทึกคำตอบไม่ได้: {error}"),
            en: format!("❌ The answer was not saved: {error}")
        ),
    }
}

/// The edit that closes a card with `text` (buttons gone).
pub fn closed(text: String) -> Edit {
    Edit {
        content: Some(text),
        components: Some(Vec::new()),
        delete_button: DeleteButton::Never,
        ..Edit::default()
    }
}

/// A request boot answered `unavailable`, and its card when one was recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expired {
    pub session: PathBuf,
    pub id: String,
    pub key: String,
    pub card: Option<MessageRef>,
}

/// Boot: every thread session under `root` (not in `live`, whose harness may still run) gets its
/// pending requests answered `unavailable` by `boot`.
pub fn expire_at_boot(root: &Path, live: &HashSet<u64>) -> Vec<Expired> {
    let entries = match fs::read_dir(root) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            tracing::error!(path = %root.display(), error = %e, next = "nothing expired", "approval: sessions unreadable at boot");
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(channel) = name.to_str().and_then(|n| n.parse::<u64>().ok()) else {
            continue; // silent-ok: a non-thread dir (ping dirs, files) holds no request
        };
        let session = entry.path();
        if live.contains(&channel) || !approval::dir(&session).is_dir() {
            continue;
        }
        let keys: Vec<(String, String)> = approval::pending(&session)
            .into_iter()
            .map(|r| (r.id, r.key))
            .collect();
        for id in approval::expire_pending(&session, "boot") {
            tracing::info!(id = %id, channel, "approval: expired at boot");
            let key = keys
                .iter()
                .find(|(i, _)| *i == id)
                .map(|(_, k)| k.clone())
                .unwrap_or_default(); // silent-ok: display only
            let card = read_card_ref(&session, &id);
            out.push(Expired {
                session: session.clone(),
                id,
                key,
                card,
            });
        }
    }
    out
}

/// Edits each expired request's card to its expired state.
pub async fn edit_expired(out: &Out, expired: &[Expired]) {
    for e in expired {
        let Some(card) = e.card else { continue };
        let req = approval::read_request(&e.session, &e.id).ok(); // silent-ok: display only; read_request logs its own error
        let text = match req {
            Some(req) if crate::models_card::is_models(&req) => {
                crate::models_card::closed_text(&e.session, &req, DecisionKind::Unavailable)
            }
            _ => t!(
                th: format!("🔐 `{}`: {} — bot restart", e.key, state_label(DecisionKind::Unavailable)),
                en: format!("🔐 `{}`: {} — bot restarted", e.key, state_label(DecisionKind::Unavailable))
            ),
        };
        if let Err(error) = out.edit(card, &closed(text)).await {
            tracing::error!(id = %e.id, channel = card.channel.get(), %error, next = "card left with buttons; clicks answer already", "approval: expired card not edited");
        }
    }
}
