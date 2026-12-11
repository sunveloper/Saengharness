//! `!ls` / `!explorer`: a folder browser card on this machine, with a 🚀 button that opens a new
//! thread rooted at the browsed folder (docs/terminal.md#explorer).
//!
//! The card is one Components V2 container; its state (`path`, `page`, `files`) is a `cards` row
//! of kind [`KIND`], so a click after a restart still knows the folder. Owner only: the command
//! needs `DISCORD_OWNER_ID`, and 🚀 refuses anyone else.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;
use twilight_model::channel::message::component::{ButtonStyle, Component, Container};
use twilight_model::id::Id;
use twilight_model::id::marker::{ChannelMarker, UserMarker};

use crate::cards::{Cards, PREFIX, sql_id, text_display};
use crate::dispatch::commands::JobControl;
use crate::dispatch::{Incoming, Job, Namer, leaf, repo_instruction_prompt};
use crate::out::edit_queue::EditQueue;
use crate::out::{DeleteButton, Edit, Message, MessageRef};
use crate::router::Click;
use crate::t;

/// The card's custom-id kind and its `cards.kind`: `saengharness:explorer:<action>`.
pub const KIND: &str = "explorer";

/// Entries per page (one button row each).
const PAGE: usize = 10;
/// Longest button label Discord shows whole; longer names are cut to `LABEL_CUT` + "...".
const LABEL_MAX: usize = 74;
const LABEL_CUT: usize = 71;

fn no_owner() -> &'static str {
    t!(
        th: "⛔ `!ls` ต้องตั้ง `DISCORD_OWNER_ID` ใน `.env` ก่อน — คำสั่งนี้เปิดโฟลเดอร์บนเครื่องนี้ได้",
        en: "⛔ `!ls` needs `DISCORD_OWNER_ID` set in `.env` first — this command opens folders on this machine"
    )
}

fn stranger() -> &'static str {
    t!(
        th: "⛔ คุณไม่มีสิทธิ์เปิดเธรดจากโฟลเดอร์นี้",
        en: "⛔ You are not allowed to open a thread from this folder"
    )
}

fn opening_line() -> &'static str {
    t!(
        th: "⏳ กำลังเปิด thread จากการ์ดนี้อยู่",
        en: "⏳ A thread is already being opened from this card"
    )
}

fn no_path() -> &'static str {
    t!(
        th: "❌ กรุณาเลือกโฟลเดอร์ก่อนเปิดเธรด",
        en: "❌ Pick a folder before opening a thread"
    )
}

fn no_jobs() -> &'static str {
    t!(
        th: "❌ ไม่สามารถสร้าง thread ได้: ระบบงานยังไม่พร้อม",
        en: "❌ Could not create the thread: the job system is not ready"
    )
}

/// One listed name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
}

/// The card state kept in `cards.state`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct State {
    path: String,
    page: usize,
    files: bool,
}

/// Lists `path` newest first (name tiebreak, case-insensitive); `""` lists the drives.
/// Returns the absolute path shown on the card.
pub fn list(path: &str) -> io::Result<(String, Vec<Entry>)> {
    if path.is_empty() {
        return Ok((String::new(), drives()));
    }
    let resolved = std::path::absolute(path)?;
    let mut rows: Vec<(SystemTime, String, bool)> = Vec::new();
    for item in std::fs::read_dir(&resolved)? {
        let item = item?;
        let meta = item.metadata();
        let at = meta
            .as_ref()
            .ok()
            .and_then(|m| m.modified().ok())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let is_dir = meta.map(|m| m.is_dir()).unwrap_or(false);
        rows.push((at, item.file_name().to_string_lossy().into_owned(), is_dir));
    }
    rows.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });
    let entries = rows
        .into_iter()
        .map(|(_, name, is_dir)| Entry { name, is_dir })
        .collect();
    Ok((resolved.display().to_string(), entries))
}

// ponytail: probes A:..Z: with `exists`; a dead network drive can stall that probe for seconds.
// Upgrade: `GetLogicalDrives` (no probe) if it ever bites.
#[cfg(windows)]
fn drives() -> Vec<Entry> {
    (b'A'..=b'Z')
        .map(|letter| format!("{}:\\", letter as char))
        .filter(|root| Path::new(root).exists())
        .map(|name| Entry { name, is_dir: true })
        .collect()
}

/// Off Windows there are no drive letters: the root view lists `/`, `/home` and the removable /
/// extra disks mounted under `/run/media`, `/media` or `/mnt` (read from `/proc/self/mounts`).
/// Each name is an absolute path, so a click joins it the same way as a Windows `C:\`.
#[cfg(not(windows))]
fn drives() -> Vec<Entry> {
    // silent-ok: no /proc (e.g. macOS) still lists `/`
    let table = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    mount_roots(&table)
        .into_iter()
        .filter(|root| Path::new(root).is_dir())
        .map(|name| Entry { name, is_dir: true })
        .collect()
}

/// The root-view folders from a `/proc/self/mounts` table: `/` first, then `/home`, then disks
/// mounted under `/run/media`, `/media` or `/mnt` in table order, without duplicates. System
/// subvolumes (`/var/log`, `/boot`, ...) and pseudo filesystems (no `/dev/` source) are left out.
pub fn mount_roots(table: &str) -> Vec<String> {
    let mut roots = vec!["/".to_owned()];
    for line in table.lines() {
        let mut fields = line.split_whitespace();
        let (Some(source), Some(target)) = (fields.next(), fields.next()) else {
            continue;
        };
        if !source.starts_with("/dev/") || source.starts_with("/dev/loop") {
            continue;
        }
        let target = unescape_mount(target);
        let wanted = target == "/home"
            || ["/run/media/", "/media/", "/mnt/"]
                .iter()
                .any(|base| target.starts_with(base))
            || target == "/mnt";
        if wanted && !roots.contains(&target) {
            roots.push(target);
        }
    }
    roots
}

/// `/proc/self/mounts` writes space, tab, newline and backslash as `\040`, `\011`, `\012`,
/// `\134`; anything else passes through unchanged.
fn unescape_mount(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let octal = bytes
            .get(i + 1..i + 4)
            .filter(|d| bytes[i] == b'\\' && d.iter().all(|c| (b'0'..=b'7').contains(c)));
        let value = octal.map(|d| d.iter().fold(0u16, |n, c| n * 8 + u16::from(c - b'0')));
        match value.and_then(|v| u8::try_from(v).ok()) {
            Some(byte) => {
                out.push(byte);
                i += 4;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A button label: names over 74 chars become the first 71 + "...".
pub fn entry_label(name: &str) -> String {
    if name.chars().count() <= LABEL_MAX {
        return name.to_owned();
    }
    let cut: String = name.chars().take(LABEL_CUT).collect();
    format!("{cut}...")
}

/// The path argument of `!ls ...` / `!explorer ...`, outer quotes trimmed.
pub fn arg(text: &str) -> &str {
    let text = text.trim();
    let rest = ["!explorer", "!ls"]
        .iter()
        .find_map(|name| {
            text.get(..name.len())
                .filter(|head| head.eq_ignore_ascii_case(name))
                .map(|_| &text[name.len()..])
        })
        .unwrap_or(text);
    rest.trim().trim_matches('"').trim()
}

fn is_command(text: &str) -> bool {
    let low = text.trim().to_lowercase();
    ["!ls", "!explorer"]
        .iter()
        .any(|name| low == *name || low.starts_with(&format!("{name} ")))
}

fn button(
    action: &str,
    label: &str,
    emoji: Option<&str>,
    style: ButtonStyle,
    off: bool,
) -> Component {
    crate::components::button(format!("{PREFIX}{KIND}:{action}"), label, emoji, style, off)
}

use crate::components::row;

/// The entries the card shows: folders, plus files when the toggle is on.
fn visible(entries: Vec<Entry>, files: bool) -> Vec<Entry> {
    entries.into_iter().filter(|e| files || e.is_dir).collect()
}

/// The card for `state` over `shown` (already filtered); `opening` greys 🚀.
fn components(state: &State, shown: &[Entry], opening: bool) -> Vec<Component> {
    let pages = shown.len().div_ceil(PAGE).max(1);
    let page = state.page.min(pages - 1);
    let no_path = state.path.is_empty();
    let title = if no_path {
        format!("### 📂 Explorer — {}", common::error_webhook::host_name())
    } else {
        "### 📂 Explorer".to_owned()
    };
    let folder = if no_path {
        t!(th: "เลือก drive", en: "Pick a drive")
    } else {
        &state.path
    };
    let label = t!(th: "โฟลเดอร์", en: "Folder");
    let mut inner = vec![text_display(&format!("{title}\n**{label}:** `{folder}`"))];
    for (index, entry) in shown.iter().enumerate().skip(page * PAGE).take(PAGE) {
        let emoji = if entry.is_dir { "📁" } else { "📄" };
        inner.push(row(vec![button(
            &format!("entry:{index}"),
            &entry_label(&entry.name),
            Some(emoji),
            ButtonStyle::Secondary,
            false,
        )]));
    }
    if shown.is_empty() {
        inner.push(text_display(t!(th: "-# (ว่าง)", en: "-# (empty)")));
    } else if shown.len() > PAGE {
        let (current, total) = (page + 1, shown.len());
        inner.push(text_display(&t!(
            th: format!("-# หน้า {current}/{pages} — ทั้งหมด {total} รายการ"),
            en: format!("-# Page {current}/{pages} — {total} items in total")
        )));
    }
    let open = if opening {
        t!(th: "⏳ กำลังเปิด Thread…", en: "⏳ Opening thread…")
    } else {
        t!(th: "🚀 เปิด Thread ที่นี่", en: "🚀 Open thread here")
    };
    inner.push(row(vec![
        button(
            "up",
            t!(th: "⬆ ขึ้น", en: "⬆ Up"),
            None,
            ButtonStyle::Secondary,
            no_path,
        ),
        button("open", open, None, ButtonStyle::Success, no_path || opening),
        button(
            "copy",
            "📋 Copy Path",
            None,
            ButtonStyle::Secondary,
            no_path,
        ),
    ]));
    let files = if state.files {
        t!(th: "📁 ซ่อนไฟล์", en: "📁 Hide files")
    } else {
        t!(th: "📄 แสดงไฟล์", en: "📄 Show files")
    };
    inner.push(row(vec![
        button("prev", "◀", None, ButtonStyle::Secondary, page == 0),
        button("files", files, None, ButtonStyle::Secondary, false),
        button(
            "next",
            "▶",
            None,
            ButtonStyle::Secondary,
            (page + 1) * PAGE >= shown.len(),
        ),
        button("close", "✖", None, ButtonStyle::Danger, false),
    ]));
    vec![Component::Container(Container {
        id: None,
        accent_color: None,
        spoiler: None,
        components: inner,
    })]
}

use common::clock::secs_f64 as now;

/// The `!ls` / `!explorer` handler and its card clicks.
pub struct Explorer {
    queue: EditQueue,
    cards: Arc<Cards>,
    owner: Option<Id<UserMarker>>,
    jobs: Option<Arc<dyn JobControl>>,
    jobs_tx: UnboundedSender<Job>,
    namer: Namer,
    /// Cards whose 🚀 press is in flight.
    opening: Mutex<HashSet<u64>>,
}

impl Explorer {
    pub fn new(
        queue: EditQueue,
        cards: Arc<Cards>,
        owner: Option<Id<UserMarker>>,
        jobs: Option<Arc<dyn JobControl>>,
        jobs_tx: UnboundedSender<Job>,
        namer: Namer,
    ) -> Self {
        Self {
            queue,
            cards,
            owner,
            jobs,
            jobs_tx,
            namer,
            opening: Mutex::new(HashSet::new()),
        }
    }

    /// A 🚀 press on card `message` is in flight.
    pub fn opening(&self, message: u64) -> bool {
        self.opening_set().contains(&message)
    }

    fn opening_set(&self) -> std::sync::MutexGuard<'_, HashSet<u64>> {
        self.opening.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Where the dashboard 🖥️ card opens: one folder above the
    /// last browsed one, saved as the new last, so repeated opens walk up to the drive list. A
    /// gone folder or a drive root clears the memory = `""` (drive list).
    pub fn resume_path(&self) -> String {
        let saved = self.last_path();
        let parent = Path::new(&saved)
            .parent()
            .filter(|_| Path::new(&saved).is_dir())
            .map(|p| p.display().to_string())
            // silent-ok: path without a parent (root) gives empty string, the explorer's root view
            .unwrap_or_default();
        if !saved.is_empty() {
            self.save_last_path(&parent);
        }
        parent
    }

    /// The last browsed folder: `kanban_state` key [`crate::kanban::STATE_FS_LAST_PATH`], shared
    /// with the kanban folder picker.
    fn last_path(&self) -> String {
        self.cards
            .conn()
            .query_row(
                "SELECT value FROM kanban_state WHERE key = ?1",
                [crate::kanban::STATE_FS_LAST_PATH],
                |row| row.get(0),
            )
            .optional()
            .inspect_err(|error| tracing::warn!(%error, "explorer: last path read failed"))
            .ok()
            .flatten()
            // silent-ok: read error is warned by inspect_err above; empty path means no saved folder
            .unwrap_or_default()
    }

    fn save_last_path(&self, path: &str) {
        let result = common::store::write(&mut self.cards.conn(), |tx| {
            tx.execute(
                "INSERT INTO kanban_state (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![crate::kanban::STATE_FS_LAST_PATH, path],
            )
        });
        if let Err(error) = result {
            tracing::warn!(%error, "explorer: last path not saved");
        }
    }

    /// Card `message` has a live state row.
    pub fn has_card(&self, message: u64) -> bool {
        self.load(message).is_some()
    }

    fn load(&self, message: u64) -> Option<State> {
        // silent-ok: Discord ids fit i64; a miss only means no card
        let id = sql_id(message).ok()?;
        let state: Option<String> = self
            .cards
            .conn()
            .query_row(
                "SELECT state FROM cards WHERE kind = ?1 AND message_id = ?2",
                params![KIND, id],
                |row| row.get(0),
            )
            .optional()
            .inspect_err(
                |error| tracing::warn!(%error, message_id = message, "explorer: card read failed"),
            )
            .ok()
            .flatten();
        state.and_then(|s| serde_json::from_str(&s).ok())
    }

    fn save(&self, message: u64, state: &State) {
        let Ok(id) = sql_id(message) else { return };
        // silent-ok: serializing the plain State struct cannot fail
        let json = serde_json::to_string(state).unwrap_or_default();
        let result = common::store::write(&mut self.cards.conn(), |tx| {
            tx.execute(
                "UPDATE cards SET state = ?1 WHERE kind = ?2 AND message_id = ?3",
                params![json, KIND, id],
            )
        });
        if let Err(error) = result {
            tracing::error!(%error, message_id = message, "explorer: card state not saved");
        }
    }

    fn record(&self, channel: u64, message: u64, state: &State) {
        // silent-ok: serializing the plain State struct cannot fail
        let json = serde_json::to_string(state).unwrap_or_default();
        let result = sql_id(channel).and_then(|channel| {
            let message = sql_id(message)?;
            common::store::write(&mut self.cards.conn(), |tx| {
                tx.execute(
                    "INSERT INTO cards (kind, channel_id, message_id, state, created_at, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
                    params![KIND, channel, message, json, now()],
                )
            })
        });
        if let Err(error) = result {
            tracing::error!(%error, message_id = message, "explorer: card not recorded");
        }
    }

    fn forget(&self, message: u64) {
        let Ok(id) = sql_id(message) else { return };
        let result = common::store::write(&mut self.cards.conn(), |tx| {
            tx.execute(
                "DELETE FROM cards WHERE kind = ?1 AND message_id = ?2",
                params![KIND, id],
            )
        });
        if let Err(error) = result {
            tracing::error!(%error, message_id = message, "explorer: card row not deleted");
        }
    }

    async fn say(&self, channel: Id<ChannelMarker>, text: &str) {
        let message = Message {
            content: text.to_owned(),
            ..Message::default()
        };
        if let Err(error) = self.queue.out().send(channel, &message).await {
            tracing::warn!(%error, channel = channel.get(), "explorer: reply failed");
        }
    }

    /// The card components for `state`, or the read error line.
    fn render(&self, state: &mut State, opening: bool) -> Result<Vec<Component>, String> {
        let (_, entries) = list(&state.path).map_err(|error| {
            t!(
                th: format!("❌ อ่านโฟลเดอร์ไม่ได้:\n```{error}```"),
                en: format!("❌ Cannot read the folder:\n```{error}```")
            )
        })?;
        let shown = visible(entries, state.files);
        let pages = shown.len().div_ceil(PAGE).max(1);
        state.page = state.page.min(pages - 1);
        Ok(components(state, &shown, opening))
    }

    /// `!ls [path]` / `!explorer [path]`; false = not this command.
    pub async fn command(&self, message: &Incoming) -> bool {
        if !is_command(&message.content) {
            return false;
        }
        self.open_card(message.channel, arg(&message.content)).await;
        true
    }

    /// Posts the browser card for `raw` (empty = drive roots) in `channel`, or the refusal /
    /// error line: what `!ls [raw]` does; the dashboard 🖥️ button calls it with `""`.
    pub async fn open_card(&self, channel: Id<ChannelMarker>, raw: &str) {
        if self.owner.is_none() {
            tracing::warn!(
                channel = channel.get(),
                reason = "no owner",
                "explorer: refused"
            );
            self.say(channel, no_owner()).await;
            return;
        }
        let path = if raw.is_empty() {
            String::new()
        } else {
            match std::path::absolute(raw) {
                Ok(path) => path.display().to_string(),
                Err(error) => {
                    tracing::warn!(%error, reason = "absolute path failed, raw kept", "explorer: path not resolved");
                    raw.to_owned()
                }
            }
        };
        if !path.is_empty() {
            let target = Path::new(&path);
            if target.is_file() {
                self.say(
                    channel,
                    &t!(
                        th: format!("📄 ไฟล์:\n```{path}```"),
                        en: format!("📄 File:\n```{path}```")
                    ),
                )
                .await;
                return;
            }
            if !target.exists() {
                tracing::info!(channel = channel.get(), path = %path, "explorer: path missing");
                self.say(
                    channel,
                    &t!(
                        th: format!("❌ ไม่เจอ path นี้:\n```{path}```"),
                        en: format!("❌ Path not found:\n```{path}```")
                    ),
                )
                .await;
                return;
            }
        }
        let mut state = State {
            path,
            ..State::default()
        };
        let components = match self.render(&mut state, false) {
            Ok(components) => components,
            Err(line) => {
                tracing::warn!(channel = channel.get(), path = %state.path, "explorer: list failed");
                self.say(channel, &line).await;
                return;
            }
        };
        let card = Message {
            components,
            v2: true,
            delete_button: DeleteButton::Never,
            ..Message::default()
        };
        match self.queue.out().send(channel, &card).await {
            Ok(id) => {
                tracing::info!(
                    channel = channel.get(),
                    message_id = id.get(),
                    path = %state.path,
                    "explorer: card sent"
                );
                self.record(channel.get(), id.get(), &state);
                self.save_last_path(&state.path);
            }
            Err(error) => {
                tracing::warn!(%error, channel = channel.get(), "explorer: card not sent")
            }
        }
    }

    async fn defer(&self, click: &Click) {
        if let Err(error) = self.queue.out().defer_update(&click.interaction).await {
            tracing::warn!(%error, "explorer: defer failed");
        }
    }

    fn edit(components: Vec<Component>) -> Edit {
        Edit {
            components: Some(components),
            v2: true,
            delete_button: DeleteButton::Never,
            ..Edit::default()
        }
    }

    /// A card button.
    pub async fn click(&self, mut click: Click) {
        let action = click
            .custom_id
            .strip_prefix(&format!("{PREFIX}{KIND}:"))
            .unwrap_or_default()
            .to_owned();
        let Some(card) = click.interaction.message else {
            tracing::warn!(action = %action, reason = "no message", "explorer: click acked only");
            self.defer(&click).await;
            return;
        };
        let Some(mut state) = self.load(card.message.get()) else {
            tracing::warn!(
                action = %action,
                message_id = card.message.get(),
                reason = "unknown card",
                "explorer: click acked only"
            );
            self.defer(&click).await;
            return;
        };
        tracing::info!(action = %action, message_id = card.message.get(), path = %state.path, "explorer: click");
        match action.as_str() {
            "next" => state.page += 1,
            "prev" => state.page = state.page.saturating_sub(1),
            "files" => {
                state.files = !state.files;
                state.page = 0;
            }
            "up" => {
                state.path = Path::new(&state.path)
                    .parent()
                    .map(|p| p.display().to_string())
                    // silent-ok: root path has no parent; empty path is the explorer's root view
                    .unwrap_or_default();
                state.page = 0;
            }
            "copy" => {
                self.defer(&click).await;
                if !state.path.is_empty() {
                    self.say(card.channel, &format!("```{}```", state.path))
                        .await;
                }
                return;
            }
            "close" => {
                self.defer(&click).await;
                self.queue.close(card.message);
                if let Err(error) = self.queue.out().delete(card).await {
                    tracing::warn!(%error, "explorer: card delete failed");
                }
                self.forget(card.message.get());
                return;
            }
            "open" => return self.open(click, card, state).await,
            other => {
                let Some(index) = other
                    .strip_prefix("entry:")
                    .and_then(|i| i.parse::<usize>().ok())
                else {
                    tracing::warn!(
                        action = other,
                        reason = "unknown action",
                        "explorer: click acked only"
                    );
                    self.defer(&click).await;
                    return;
                };
                let entry = list(&state.path)
                    .ok()
                    .map(|(_, entries)| visible(entries, state.files))
                    .and_then(|shown| shown.into_iter().nth(index));
                let Some(entry) = entry else {
                    tracing::warn!(index, reason = "entry gone", "explorer: click acked only");
                    self.defer(&click).await;
                    return;
                };
                let full = if state.path.is_empty() {
                    PathBuf::from(&entry.name)
                } else {
                    Path::new(&state.path).join(&entry.name)
                };
                if !entry.is_dir {
                    self.defer(&click).await;
                    let shown = full.display();
                    self.say(
                        card.channel,
                        &t!(
                            th: format!("📄 ไฟล์:\n```{shown}```"),
                            en: format!("📄 File:\n```{shown}```")
                        ),
                    )
                    .await;
                    return;
                }
                state.path = full.display().to_string();
                state.page = 0;
            }
        }
        let opening = self.opening(card.message.get());
        match self.render(&mut state, opening) {
            Ok(components) => {
                self.save(card.message.get(), &state);
                self.save_last_path(&state.path);
                self.queue
                    .respond_edit(&mut click.interaction, Self::edit(components))
                    .await;
            }
            Err(line) => {
                tracing::warn!(path = %state.path, "explorer: list failed");
                self.defer(&click).await;
                self.say(card.channel, &line).await;
            }
        }
    }

    /// 🚀: ping the backend the new thread gets, then open a thread at the browsed folder.
    async fn open(&self, mut click: Click, card: MessageRef, mut state: State) {
        let refusal = if state.path.is_empty() {
            Some(no_path().to_owned())
        } else if !Path::new(&state.path).is_dir() {
            Some(t!(
                th: format!("❌ path นี้ไม่ใช่โฟลเดอร์:\n```{}```", state.path),
                en: format!("❌ This path is not a folder:\n```{}```", state.path)
            ))
        } else if self.owner.is_some() && click.user != self.owner {
            Some(stranger().to_owned())
        } else if !self.opening_set().insert(card.message.get()) {
            Some(opening_line().to_owned())
        } else {
            None
        };
        if let Some(line) = refusal {
            tracing::warn!(message_id = card.message.get(), reason = %line, "explorer: open refused");
            self.defer(&click).await;
            self.say(card.channel, &line).await;
            return;
        }
        match self.render(&mut state, true) {
            Ok(components) => {
                self.queue
                    .respond_edit(&mut click.interaction, Self::edit(components))
                    .await;
            }
            Err(reason) => {
                tracing::warn!(message_id = card.message.get(), %reason, "explorer: open render failed");
                self.defer(&click).await;
            }
        }
        self.open_thread(&click, card, &state.path).await;
        self.opening_set().remove(&card.message.get());
        match self.render(&mut state, false) {
            Ok(components) => self.queue.flush_edit(card, Self::edit(components)).await,
            Err(reason) => {
                tracing::warn!(message_id = card.message.get(), %reason, "explorer: open repaint skipped");
            }
        }
    }

    async fn open_thread(&self, click: &Click, card: MessageRef, path: &str) {
        let Some(jobs) = self.jobs.clone() else {
            tracing::warn!(reason = "no jobs", "explorer: open failed");
            self.say(card.channel, no_jobs()).await;
            return;
        };
        let target = click.parent.or(click.channel).unwrap_or(card.channel);
        let backend = jobs.backend(target.get());
        let open = Open {
            out: self.queue.out().clone(),
            display: jobs.display_name(&backend),
            title: (self.namer)(target.get(), leaf(path)),
            jobs: jobs.clone(),
            jobs_tx: self.jobs_tx.clone(),
            channel: card.channel,
            target,
            backend,
            path: path.to_owned(),
        };
        // The GE readiness check (docs/ge-web.md#thread-open-check): signed out = the `Logged in`
        // card holds this open and its press runs it.
        if jobs.new_thread_on_ge_web(&open.backend, target.get()) {
            use crate::ge_web::login_card::{self, Gate};
            let (out, channel) = (open.out.clone(), card.channel);
            let held = open.clone();
            match login_card::gate(&out, channel, Box::new(move || Box::pin(held.run()))).await {
                Gate::Go => {}
                Gate::Held => return,
                Gate::Refused(text) => {
                    tracing::warn!(
                        op = "ge_web.open_check",
                        path,
                        outcome = "refused",
                        "explorer: open refused"
                    );
                    self.say(channel, &text).await;
                    return;
                }
            }
        }
        open.run().await;
    }
}

/// One 🚀 open, owned so the GE `Logged in` card can run it later.
#[derive(Clone)]
struct Open {
    out: crate::out::Out,
    jobs: Arc<dyn JobControl>,
    jobs_tx: UnboundedSender<Job>,
    /// The card's channel (wait card, replies).
    channel: Id<ChannelMarker>,
    /// The channel whose backend the thread gets.
    target: Id<ChannelMarker>,
    backend: String,
    display: String,
    title: String,
    path: String,
}

impl Open {
    /// Ping, thread, first job.
    async fn run(self) {
        let (path, target) = (self.path.as_str(), self.target);
        tracing::info!(backend = %self.backend, target = target.get(), path, "explorer: ping before thread");
        let ping = {
            let (jobs, backend) = (self.jobs.clone(), self.backend.clone());
            async move {
                tokio::task::spawn_blocking(move || jobs.ping_new_thread(&backend, target.get()))
                    .await
                    .unwrap_or_else(|error| format!("❌ ping panicked: {error}"))
            }
        };
        // ROADMAP3 M2: the thread-opening body is shared with `!work` (`card_job::open_repo_thread`).
        let Some(thread) = crate::card_job::open_repo_thread(
            &self.out,
            self.channel,
            &self.display,
            path,
            &self.title,
            ping,
        )
        .await
        else {
            return;
        };
        tracing::info!(thread = thread.get(), path, "explorer: thread opened");
        let job = Job {
            channel: thread,
            prompt: repo_instruction_prompt(path),
            message: None,
            new_thread: true,
            repo: Some(PathBuf::from(path)),
            backend: None,
            kind: crate::dispatch::TurnKind::Bot,
        };
        if self.jobs_tx.send(job).is_err() {
            tracing::error!(thread = thread.get(), "explorer: job queue closed");
        }
    }
}
