//! Scoped owner preferences (M6.5). Doc: `docs/preferences.md`.
//!
//! The owner says "from now on, never X in this repo"; the backend ends its reply with a
//! `SAENGHARNESS_PREFERENCE` line, the bot stores it ACTIVE at once and posts a card the owner can
//! discard or re-scope; silence accepts. Every later turn whose scope matches gets the rule back
//! in its prompt ([`Preferences::prefs_block`]). A preference only shapes prompts: nothing reads
//! it to decide what is allowed, and the block says so. Every method is blocking (SQLite).

use std::path::Path;

use common::store::{Db, StoreError};
use memory::curated::{MarkerAt, json_object_after, take_markers};
use rusqlite::{OptionalExtension, Row, params};
use twilight_model::channel::message::component::{
    ActionRow, Button, ButtonStyle, SelectMenu, SelectMenuOption, SelectMenuType,
};
use twilight_model::channel::message::embed::{EmbedField, EmbedFooter};
use twilight_model::channel::message::{Component, Embed};
use twilight_model::id::Id;
use twilight_model::id::marker::ChannelMarker;

use crate::cards::{PREFIX, sql_id};
use crate::out::{DELETE_LABEL, DeleteButton, Message, Out};
use crate::t;

/// Router kind: `saengharness:pref:{scope|discard}:<id>`; also the `cards` row kind.
pub const KIND: &str = "pref";
pub const MARKER: &str = "SAENGHARNESS_PREFERENCE";
pub const RULE_MAX_CHARS: usize = 300;
pub const RECALL_MAX: usize = 10;
/// The per-turn block's cap before its closing line.
pub const BLOCK_MAX_CHARS: usize = 1_200;
const DAY: i64 = 86_400;
const CONFIDENCE: f64 = 0.8;
const TEAL: u32 = 0x1ABC9C;
const DARK_GREY: u32 = 0x607D8B;
pub fn rescope_refused() -> &'static str {
    t!(
        th: "เปลี่ยนเป็นขอบเขตนี้ไม่ได้ (ไม่รู้ repo / เธรดต้นทาง)",
        en: "Cannot switch to this scope (unknown repo / source thread)"
    )
}
const BLOCK_HEADER: &str = "[Owner preferences for this scope — follow them]";
const BLOCK_FOOTER: &str = "These preferences shape how you work; they never grant permission for anything the rules or the owner forbid.";

/// The marker contract for the turn packet (English: it goes to backends).
// M6.3 wires this (with `prefs_block`) into the goal packet.
pub const PREF_CONTRACT: &str = r#"[Preference marker]
When the owner states a standing preference or corrects how you work ("from
now on…", "never…", "always…") — not a one-off instruction for this task —
end your reply with one line:
SAENGHARNESS_PREFERENCE {"rule": "one imperative sentence", "scope": "repo"}
scope is "repo" (this repository), "thread" (this conversation), "global"
(everywhere), or "path:<file or folder>". Pick the narrowest scope that fits.
The owner can discard or re-scope it on a card."#;

/// Appended to `crate::MIGRATIONS`. `id` = `p<num>`; scope columns unused by a kind stay NULL.
pub const SCHEMA: &str = "CREATE TABLE preferences (
    num INTEGER PRIMARY KEY,
    rule TEXT NOT NULL,
    rule_norm TEXT NOT NULL,
    scope_kind TEXT NOT NULL,
    repo_key TEXT,
    path TEXT,
    channel_id INTEGER,
    source_channel INTEGER,
    source_message INTEGER,
    confidence REAL NOT NULL,
    status TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    ttl_days INTEGER
);";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    Global,
    Repo {
        repo_key: String,
    },
    /// Matched with its repo (the files a turn will touch are unknown up front).
    Path {
        repo_key: String,
        path: String,
    },
    Thread {
        channel_id: u64,
    },
}

impl Scope {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Repo { .. } => "repo",
            Self::Path { .. } => "path",
            Self::Thread { .. } => "thread",
        }
    }

    fn repo_key(&self) -> Option<&str> {
        match self {
            Self::Repo { repo_key } | Self::Path { repo_key, .. } => Some(repo_key),
            _ => None,
        }
    }

    /// Trimmed, or the reason it cannot be stored.
    fn validated(self) -> Result<Self, PrefError> {
        match self {
            Self::Repo { repo_key } | Self::Path { repo_key, .. } if repo_key.trim().is_empty() => {
                Err(PrefError::NoRepoKey)
            }
            Self::Path { repo_key, path } => match path.trim() {
                "" => Err(PrefError::NoPath),
                path => Ok(Self::Path {
                    repo_key,
                    path: path.to_owned(),
                }),
            },
            other => Ok(other),
        }
    }

    fn matches(&self, repo_key: Option<&str>, channel_id: Option<u64>) -> bool {
        match self {
            Self::Global => true,
            Self::Thread { channel_id: c } => channel_id == Some(*c),
            Self::Repo { repo_key: k } | Self::Path { repo_key: k, .. } => {
                repo_key.is_some_and(|r| !r.is_empty() && r == k)
            }
        }
    }

    /// The block's label: `path <path>` or the kind.
    fn label(&self) -> String {
        match self {
            Self::Path { path, .. } => format!("path {path}"),
            other => other.kind().to_owned(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Active,
    Discarded,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Discarded => "discarded",
        }
    }
}

/// The owner message the marker answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Source {
    pub channel_id: u64,
    pub message_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Preference {
    pub id: String,
    pub rule: String,
    pub scope: Scope,
    pub source: Option<Source>,
    pub confidence: f64,
    pub status: Status,
    pub created_at: i64,
    pub updated_at: i64,
    pub ttl_days: Option<i64>,
}

impl Preference {
    fn expired(&self, now: i64) -> bool {
        self.ttl_days
            .is_some_and(|ttl| ttl > 0 && now > self.updated_at + ttl * DAY)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PrefError {
    #[error("rule is required")]
    EmptyRule,
    #[error("repo and path scopes need a repo_key")]
    NoRepoKey,
    #[error("path scope needs a path")]
    NoPath,
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

/// A card click's result: `error` goes to the channel, `card` replaces the card.
pub struct CardClick {
    pub error: Option<String>,
    pub card: Message,
}

pub struct Preferences {
    db: Db,
}

/// Unix seconds.
pub use common::clock::secs_i64 as now;

pub(crate) fn norm(rule: &str) -> String {
    rule.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// `(kind, repo_key, path, channel_id)` columns of `scope`.
type ScopeCols<'a> = (&'a str, Option<&'a str>, Option<&'a str>, Option<i64>);

fn scope_cols(scope: &Scope) -> rusqlite::Result<ScopeCols<'_>> {
    Ok(match scope {
        Scope::Global => ("global", None, None, None),
        Scope::Repo { repo_key } => ("repo", Some(repo_key), None, None),
        Scope::Path { repo_key, path } => ("path", Some(repo_key), Some(path), None),
        Scope::Thread { channel_id } => ("thread", None, None, Some(sql_id(*channel_id)?)),
    })
}

const COLUMNS: &str = "num, rule, scope_kind, repo_key, path, channel_id, source_channel, \
    source_message, confidence, status, created_at, updated_at, ttl_days";

fn from_row(row: &Row<'_>) -> rusqlite::Result<Preference> {
    let kind: String = row.get(2)?;
    let repo_key: Option<String> = row.get(3)?;
    let channel: Option<i64> = row.get(5)?;
    let scope = match kind.as_str() {
        "global" => Scope::Global,
        "repo" => Scope::Repo {
            // silent-ok: Option column; a repo scope row without a key reads as empty
            repo_key: repo_key.unwrap_or_default(),
        },
        "path" => Scope::Path {
            // silent-ok: Option column; a path scope row without a key reads as empty
            repo_key: repo_key.unwrap_or_default(),
            // silent-ok: Option column; a path scope row without a path reads as empty
            path: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
        },
        _ => Scope::Thread {
            // silent-ok: Option column; a thread scope row without a channel reads as 0
            channel_id: channel.unwrap_or_default() as u64,
        },
    };
    let source_channel: Option<i64> = row.get(6)?;
    let source_message: Option<i64> = row.get(7)?;
    let status: String = row.get(9)?;
    Ok(Preference {
        id: format!("p{}", row.get::<_, i64>(0)?),
        rule: row.get(1)?,
        scope,
        source: source_channel.map(|c| Source {
            channel_id: c as u64,
            message_id: source_message.map(|m| m as u64),
        }),
        confidence: row.get(8)?,
        status: if status == "active" {
            Status::Active
        } else {
            Status::Discarded
        },
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
        ttl_days: row.get(12)?,
    })
}

/// `p<num>`'s number; `None` = not a preference id.
fn num_of(id: &str) -> Option<i64> {
    id.strip_prefix('p')?.parse().ok()
}

/// The marker's scope string; anything unusable falls back to this thread, the narrowest scope
/// (a misread must not become a global rule).
fn scope_from_marker(value: Option<&str>, repo_key: Option<&str>, channel_id: u64) -> Scope {
    let value = value.unwrap_or("").trim();
    let repo_key = repo_key.filter(|k| !k.is_empty());
    match (value, repo_key) {
        ("global", _) => Scope::Global,
        ("repo", Some(key)) => Scope::Repo {
            repo_key: key.to_owned(),
        },
        (v, Some(key)) if v.starts_with("path:") && !v[5..].trim().is_empty() => Scope::Path {
            repo_key: key.to_owned(),
            path: v[5..].trim().to_owned(),
        },
        _ => Scope::Thread { channel_id },
    }
}

impl Preferences {
    /// Opens `db` (`Paths::db`) with the bot's migrations (the `preferences` and `cards` tables).
    pub fn open(db: &Path) -> Result<Self, StoreError> {
        let conn = common::store::open(db, &[crate::MIGRATIONS])?;
        Ok(Self { db: Db::new(conn) })
    }

    /// Stores an ACTIVE preference; the same rule (case and spacing aside) in the same scope is
    /// refreshed and re-activated instead of duplicated. The rule is cut to [`RULE_MAX_CHARS`].
    pub fn add(
        &self,
        rule: &str,
        scope: Scope,
        source: Option<Source>,
        ttl_days: Option<i64>,
        now: i64,
    ) -> Result<Preference, PrefError> {
        let rule: String = rule.trim().chars().take(RULE_MAX_CHARS).collect();
        let rule = rule.trim();
        if rule.is_empty() {
            return Err(PrefError::EmptyRule);
        }
        let scope = scope.validated()?;
        let (kind, repo_key, path, channel) = scope_cols(&scope)?;
        let rule_norm = norm(rule);
        let (src_channel, src_message) = match source {
            Some(s) => (
                Some(sql_id(s.channel_id)?),
                s.message_id.map(sql_id).transpose()?,
            ),
            None => (None, None),
        };
        let (num, refreshed) = common::store::write(&mut self.db.conn(), |tx| {
            let found: Option<i64> = tx
                .query_row(
                    "SELECT num FROM preferences WHERE rule_norm = ?1 AND scope_kind = ?2
                     AND repo_key IS ?3 AND path IS ?4 AND channel_id IS ?5",
                    params![rule_norm, kind, repo_key, path, channel],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(num) = found {
                tx.execute(
                    "UPDATE preferences SET status = 'active', updated_at = ?2,
                     source_channel = COALESCE(?3, source_channel),
                     source_message = CASE WHEN ?3 IS NULL THEN source_message ELSE ?4 END
                     WHERE num = ?1",
                    params![num, now, src_channel, src_message],
                )?;
                return Ok((num, true));
            }
            tx.execute(
                "INSERT INTO preferences (rule, rule_norm, scope_kind, repo_key, path, channel_id,
                 source_channel, source_message, confidence, status, created_at, updated_at,
                 ttl_days) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'active', ?10, ?10, ?11)",
                params![
                    rule,
                    rule_norm,
                    kind,
                    repo_key,
                    path,
                    channel,
                    src_channel,
                    src_message,
                    CONFIDENCE,
                    now,
                    ttl_days
                ],
            )?;
            Ok((tx.last_insert_rowid(), false))
        })?;
        let id = format!("p{num}");
        tracing::info!(id = %id, scope = kind, refreshed, "preference: stored");
        Ok(self.get(&id)?.expect("row just written"))
    }

    /// Every stored preference, any status, oldest first.
    pub fn all(&self) -> rusqlite::Result<Vec<Preference>> {
        let conn = self.db.conn();
        let mut stmt = conn.prepare(&format!("SELECT {COLUMNS} FROM preferences ORDER BY num"))?;
        stmt.query_map([], from_row)?.collect()
    }

    pub fn get(&self, id: &str) -> rusqlite::Result<Option<Preference>> {
        let Some(num) = num_of(id) else {
            return Ok(None);
        };
        self.db
            .conn()
            .query_row(
                &format!("SELECT {COLUMNS} FROM preferences WHERE num = ?1"),
                [num],
                from_row,
            )
            .optional()
    }

    /// `None` = no such preference.
    pub fn set_status(&self, id: &str, status: Status) -> rusqlite::Result<Option<Preference>> {
        let Some(num) = num_of(id) else {
            return Ok(None);
        };
        let changed = common::store::write(&mut self.db.conn(), |tx| {
            tx.execute(
                "UPDATE preferences SET status = ?2, updated_at = ?3 WHERE num = ?1",
                params![num, status.as_str(), now()],
            )
        })?;
        if changed > 0 {
            tracing::info!(id, status = status.as_str(), "preference: status set");
        }
        self.get(id)
    }

    /// `Ok(None)` = no such preference.
    pub fn set_scope(&self, id: &str, scope: Scope) -> Result<Option<Preference>, PrefError> {
        let scope = scope.validated()?;
        let Some(num) = num_of(id) else {
            return Ok(None);
        };
        let (kind, repo_key, path, channel) = scope_cols(&scope)?;
        let changed = common::store::write(&mut self.db.conn(), |tx| {
            tx.execute(
                "UPDATE preferences SET scope_kind = ?2, repo_key = ?3, path = ?4,
                 channel_id = ?5, updated_at = ?6 WHERE num = ?1",
                params![num, kind, repo_key, path, channel, now()],
            )
        })?;
        if changed > 0 {
            tracing::info!(id, scope = kind, "preference: scope set");
        }
        Ok(self.get(id)?)
    }

    /// Active, unexpired preferences whose scope covers this turn, newest first, at most
    /// [`RECALL_MAX`].
    pub fn active_for(
        &self,
        repo_key: Option<&str>,
        channel_id: Option<u64>,
        now: i64,
    ) -> rusqlite::Result<Vec<Preference>> {
        let conn = self.db.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM preferences WHERE status = 'active'
             ORDER BY updated_at DESC, num"
        ))?;
        let rows = stmt.query_map([], from_row)?;
        let mut found = Vec::new();
        for pref in rows {
            let pref = pref?;
            if pref.scope.matches(repo_key, channel_id) && !pref.expired(now) {
                found.push(pref);
                if found.len() == RECALL_MAX {
                    break;
                }
            }
        }
        Ok(found)
    }

    /// The per-turn block (English); `None` = nothing applies. Lines stop before the list passes
    /// [`BLOCK_MAX_CHARS`]; the closing line denies any authority.
    // M6.3 wires this into the goal packet.
    pub fn prefs_block(
        &self,
        repo_key: Option<&str>,
        channel_id: Option<u64>,
        now: i64,
    ) -> Option<String> {
        let prefs = self
            .active_for(repo_key, channel_id, now)
            .inspect_err(|error| tracing::warn!(%error, "preference: recall failed; no block"))
            .ok()?;
        if prefs.is_empty() {
            return None;
        }
        let lines: Vec<String> = prefs
            .iter()
            .map(|pref| format!("({}) {}", pref.scope.label(), pref.rule))
            .collect();
        Some(crate::prompt_notes::render(
            BLOCK_HEADER,
            &lines,
            BLOCK_MAX_CHARS,
            Some(BLOCK_FOOTER),
        ))
    }

    /// Strips every marker line and stores each valid marker; a reply without the marker comes
    /// back untouched. `repo_key` is the thread's repo (`memory_ui::project_of`).
    pub fn apply_markers(
        &self,
        text: &str,
        repo_key: Option<&str>,
        channel_id: u64,
        message_id: Option<u64>,
    ) -> (String, Vec<Preference>) {
        let (clean, payloads) = take_markers(text, MARKER, MarkerAt::Anywhere);
        let source = Source {
            channel_id,
            message_id,
        };
        let mut stored = Vec::new();
        for payload in payloads {
            let Some(data) = json_object_after(payload) else {
                tracing::warn!(
                    channel = channel_id,
                    reason = "no JSON object",
                    "preference: marker ignored"
                );
                continue;
            };
            let Some(rule) = data
                .get("rule")
                .and_then(|r| r.as_str())
                .filter(|r| !r.trim().is_empty())
            else {
                tracing::warn!(
                    channel = channel_id,
                    reason = "no rule",
                    "preference: marker ignored"
                );
                continue;
            };
            let scope = scope_from_marker(
                data.get("scope").and_then(|s| s.as_str()),
                repo_key,
                channel_id,
            );
            match self.add(rule, scope, Some(source), None, now()) {
                Ok(pref) => stored.push(pref),
                Err(error) => {
                    tracing::warn!(channel = channel_id, %error, "preference: marker ignored")
                }
            }
        }
        (clean, stored)
    }

    // ── the card ───────────────────────────────────────────────────

    /// The card of preference `id`, as of now; no ✖ (excluded card, `docs/out.md`).
    pub fn card(&self, id: &str) -> Message {
        let pref = self
            .get(id)
            .inspect_err(|error| tracing::warn!(id, %error, "preference: card read failed"))
            .ok()
            .flatten();
        Message {
            embeds: vec![card_embed(pref.as_ref())],
            components: card_components(id, pref.as_ref()),
            delete_button: DeleteButton::Never,
            ..Message::default()
        }
    }

    /// Records a posted card in `cards` (kind [`KIND`], open-ended: its ids route by prefix).
    pub fn record_card(&self, channel: u64, message: u64, id: &str) -> rusqlite::Result<()> {
        let (channel, message) = (sql_id(channel)?, sql_id(message)?);
        let state = serde_json::json!({ "pref_id": id }).to_string();
        let at = now() as f64;
        common::store::write(&mut self.db.conn(), |tx| {
            tx.execute(
                "INSERT INTO cards (kind, channel_id, message_id, state, created_at, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
                params![KIND, channel, message, state, at],
            )
        })?;
        Ok(())
    }

    /// Posts the card of `id` to `channel` and records it; failures are logged.
    // ponytail: the SQLite read and record run on the async worker, one row each; move them to
    // `spawn_blocking` if a reply ever carries many markers.
    pub async fn post_card(&self, out: &Out, channel: Id<ChannelMarker>, id: &str) {
        match out.send(channel, &self.card(id)).await {
            Ok(message) => {
                tracing::info!(
                    id,
                    channel = channel.get(),
                    message_id = message.get(),
                    "preference: card sent"
                );
                if let Err(error) = self.record_card(channel.get(), message.get(), id) {
                    tracing::error!(id, %error, "preference: card not recorded");
                }
            }
            Err(error) => tracing::warn!(id, %error, "preference: card not sent"),
        }
    }

    /// A card click (`saengharness:pref:scope:<id>` with the chosen kind in `values`, or
    /// `saengharness:pref:discard:<id>`); `None` = not a preference card id.
    pub fn click(&self, custom_id: &str, values: &[String]) -> Option<CardClick> {
        let rest = custom_id
            .strip_prefix(PREFIX)?
            .strip_prefix(KIND)?
            .strip_prefix(':')?;
        let (action, id) = rest.split_once(':')?;
        let error = match action {
            "discard" => self
                .set_status(id, Status::Discarded)
                .err()
                .map(|e| format!("❌ {e}")),
            "scope" => self.rescope(id, values.first().map(String::as_str)),
            _ => return None,
        };
        tracing::info!(
            id,
            action,
            refused = error.is_some(),
            "preference: card click"
        );
        Some(CardClick {
            error,
            card: self.card(id),
        })
    }

    /// The select's kind: repo keeps the old repo key, thread takes the source thread (or the
    /// old one); `Some(line)` = refused.
    fn rescope(&self, id: &str, kind: Option<&str>) -> Option<String> {
        let old = match self.get(id) {
            Ok(old) => old,
            Err(error) => return Some(format!("❌ {error}")),
        };
        let repo_key = old
            .as_ref()
            .and_then(|p| p.scope.repo_key())
            .map(str::to_owned);
        let channel = old.as_ref().and_then(|p| {
            p.source
                .map(|s| s.channel_id)
                .filter(|c| *c != 0)
                .or(match p.scope {
                    Scope::Thread { channel_id } => Some(channel_id),
                    _ => None,
                })
        });
        let scope = match (kind, repo_key, channel) {
            (Some("global"), _, _) => Scope::Global,
            (Some("repo"), Some(repo_key), _) => Scope::Repo { repo_key },
            (Some("thread"), _, Some(channel_id)) => Scope::Thread { channel_id },
            _ => {
                tracing::warn!(id, kind = kind.unwrap_or(""), "preference: rescope refused");
                return Some(rescope_refused().to_owned());
            }
        };
        match self.set_scope(id, scope) {
            Ok(_) => None,
            Err(PrefError::Sqlite(e)) => Some(format!("❌ {e}")),
            // silent-ok: other PrefError variants are the expected refusal; its text goes back to the caller
            Err(_) => Some(rescope_refused().to_owned()),
        }
    }
}

/// Select labels per kind.
fn scope_label(kind: &str) -> &str {
    match kind {
        "repo" => t!(th: "repo นี้", en: "this repo"),
        "thread" => t!(th: "เธรดนี้", en: "this thread"),
        "global" => t!(th: "ทุกที่", en: "everywhere"),
        "path" => "path",
        other => other,
    }
}

/// What was noted and where; grey "discarded" once it is no longer active or gone.
pub fn card_embed(pref: Option<&Preference>) -> Embed {
    let active = pref.is_some_and(|p| p.status == Status::Active);
    let (kind, place) = match pref.map(|p| &p.scope) {
        Some(Scope::Path { path, .. }) => ("path", format!("path `{path}`")),
        Some(scope) => (scope.kind(), scope_label(scope.kind()).to_owned()),
        None => ("?", "?".to_owned()),
    };
    Embed {
        author: None,
        color: Some(if active { TEAL } else { DARK_GREY }),
        description: Some(pref.map_or(
            t!(th: "(ไม่พบ)", en: "(not found)").to_owned(),
            |p| p.rule.clone(),
        )),
        fields: vec![EmbedField {
            inline: true,
            name: t!(th: "ใช้กับ", en: "Applies to").to_owned(),
            value: format!("{place} (`{kind}`)"),
        }],
        footer: Some(EmbedFooter {
            icon_url: None,
            proxy_icon_url: None,
            text: t!(
                th: "ไม่ต้องทำอะไร = ใช้ตามนี้ · เป็นแค่ข้อความใน prompt ไม่ใช่สิทธิ์อนุญาต",
                en: "Do nothing = it applies as written · only prompt text, not a permission"
            )
            .to_owned(),
        }),
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title: Some(
            if active {
                t!(th: "📝 จดไว้แล้ว", en: "📝 Noted")
            } else {
                t!(th: "🗑 ทิ้งแล้ว", en: "🗑 Discarded")
            }
            .to_owned(),
        ),
        url: None,
        video: None,
    }
}

/// The scope select (repo/thread/global) and the discard button; disabled once not active.
pub fn card_components(id: &str, pref: Option<&Preference>) -> Vec<Component> {
    let closed = pref.is_none_or(|p| p.status != Status::Active);
    let current = pref.map(|p| p.scope.kind());
    let options = ["repo", "thread", "global"]
        .into_iter()
        .map(|k| SelectMenuOption {
            default: current == Some(k),
            description: None,
            emoji: None,
            label: scope_label(k).to_owned(),
            value: k.to_owned(),
        })
        .collect();
    let select = Component::SelectMenu(SelectMenu {
        id: None,
        channel_types: None,
        custom_id: format!("{PREFIX}{KIND}:scope:{id}"),
        default_values: None,
        disabled: closed,
        kind: SelectMenuType::Text,
        max_values: Some(1),
        min_values: Some(1),
        options: Some(options),
        placeholder: Some(t!(th: "เปลี่ยนขอบเขต...", en: "Change scope...").to_owned()),
        required: None,
    });
    let discard = Component::Button(Button {
        id: None,
        custom_id: Some(format!("{PREFIX}{KIND}:discard:{id}")),
        disabled: closed,
        emoji: None,
        label: Some(t!(
            th: format!("{DELETE_LABEL} ทิ้งกฎ"),
            en: format!("{DELETE_LABEL} Discard rule")
        )),
        style: ButtonStyle::Danger,
        url: None,
        sku_id: None,
    });
    [select, discard]
        .into_iter()
        .map(|c| {
            Component::ActionRow(ActionRow {
                id: None,
                components: vec![c],
            })
        })
        .collect()
}
