//! Curated memory, owner side (M4.11). Doc: `docs/curated-memory.md` ("Owner side").
//!
//! `!memory` lists both stores, resolves staged writes and flips the runtime write-approval
//! switch; the pending card shows ✅/❌ per record (`saengharness:memory:{ok|no}:<id>`). The turn
//! hooks wrap every backend run: failed marker writes go to the turn-end fix-markers card, every
//! Nth owner turn offers the "review memory" button, and `SAENGHARNESS_MEMORY` lines are applied
//! and stripped from the reply. All
//! logic lives in `memory::curated`; this module only renders and wires it. Every method is
//! blocking (SQLite): async callers go through `spawn_blocking`.

use std::path::Path;
use std::sync::MutexGuard;

use common::store::{Db, StoreError};
use memory::curated::{
    CuratedSettings, MemoryTurns, ObservationRows, PENDING_CARD_MAX, PendingRecord, Store, Target,
    usage_line,
};
use rusqlite::Connection;
use twilight_model::channel::message::component::{ActionRow, Button, ButtonStyle};
use twilight_model::channel::message::embed::EmbedFooter;
use twilight_model::channel::message::{Component, Embed, EmojiReactionType};

use crate::cards::PREFIX;
use crate::kill_job::is_error_result;
use crate::out::Message;
use crate::t;

/// Router kind: `saengharness:memory:{ok|no}:<pending id>`.
pub const KIND: &str = "memory";
pub const COMMAND: &str = "!memory";
pub fn usage() -> &'static str {
    t!(
        th: "ใช้: `!memory` · `!memory pending` · `!memory approve <id|all>` · `!memory reject <id|all>` · `!memory approval on|off` · `!memory doctor` · `!memory forget <obs id>`",
        en: "Usage: `!memory` · `!memory pending` · `!memory approve <id|all>` · `!memory reject <id|all>` · `!memory approval on|off` · `!memory doctor` · `!memory forget <obs id>`"
    )
}
pub fn none_pending() -> &'static str {
    t!(th: "ไม่มี memory รออนุมัติ", en: "No memory awaiting approval")
}
const GOLD: u32 = 0xF1C40F;
const DARK_GREY: u32 = 0x607D8B;
/// Discord: 5 buttons per row.
const ROW_BUTTONS: usize = 5;

/// What `!memory <args>` answers.
pub enum Reply {
    Text(String),
    /// `!memory pending`: the card, posted as a normal message.
    Card(Message),
}

/// A card button's result: `error` (a `❌` line) goes to the channel, `card` replaces the card.
pub struct CardClick {
    pub error: Option<String>,
    pub card: Message,
}

/// The owner-side memory state: one DB handle and the per-channel turn state.
pub struct MemoryUi {
    conn: Db,
    /// The DB path, for the harness `memory` tool's own connection.
    db: std::path::PathBuf,
    settings: CuratedSettings,
    turns: MemoryTurns,
}

/// The memory project key of a thread's bound folder (`goal_repo_key`); `None` = no repo bound.
pub fn project_of(repo_path: Option<&str>) -> Option<String> {
    let path = repo_path.filter(|p| !p.trim().is_empty())?;
    let key = common::repo_identity::global().resolve(path).repo_key;
    (!key.is_empty()).then_some(key)
}

impl MemoryUi {
    /// Opens `db` (`Paths::db`) with the memory crate's migrations.
    pub fn open(db: &Path, settings: CuratedSettings) -> Result<Self, StoreError> {
        let conn = common::store::open(db, &[memory::MIGRATIONS])?;
        Ok(Self {
            conn: Db::new(conn),
            db: db.to_path_buf(),
            settings,
            turns: MemoryTurns::new(settings.write_approval),
        })
    }

    fn with_store<T>(&self, project: Option<&str>, f: impl FnOnce(&mut Store) -> T) -> T {
        let mut conn: MutexGuard<Connection> = self.conn.conn();
        let mut store = Store::new(&mut conn, &ObservationRows, project, &self.settings);
        f(&mut store)
    }

    /// The runtime write-approval switch (the one resolver every renderer reads).
    pub fn approval(&self) -> bool {
        self.turns.approval()
    }

    /// The env of the harness `memory` tool for a thread whose project key is `project`: the
    /// DB, the project (`""` = no repo), the resolved approval switch, the limits.
    pub fn harness_env(&self, project: Option<&str>) -> Vec<(String, String)> {
        crate::memory_tool::harness_env(&self.db, project, &self.settings, self.approval())
    }

    /// The system-prompt memory block for a thread (`Store::session_block`); for the M4.10
    /// prompt injection.
    pub fn session_block(&self, project: Option<&str>) -> String {
        self.with_store(project, |s| s.session_block())
    }

    // ── turn hooks ─────────────────────────────────────────────────────────

    /// The channel's failed `SAENGHARNESS_MEMORY` writes as one note (header, one JSON line per
    /// failure, the marker form), taken once; `None` = none waiting. Design prompt-injections
    /// step 3 (B): no longer prepended to the next prompt; `Jobs` puts it in the turn-end
    /// fix-markers card (`marker_feedback`).
    pub fn take_failures(&self, channel: u64) -> Option<String> {
        let note = self.turns.inject_feedback("", channel);
        let note = note.trim();
        (!note.is_empty()).then(|| note.to_owned())
    }

    /// A turn the owner's "review memory" button started (its text holds the review tag): a
    /// replace/remove written in it is staged.
    pub fn review_turn(prompt: &str) -> bool {
        prompt.contains(crate::memory_tool::NUDGE_TAG)
    }

    /// At the start of an owner message turn (`owner_turn` false = a card turn: never due):
    /// whether this turn's end card gets the "review memory" button (design prompt-injections
    /// step 3 B; it replaced the nudge text, same count). Interval 0 = off. CLI backends count
    /// with `MemoryTurns::review_nudge` (reset by a marker write, and when due). Harness backends
    /// read the saved session in `session_dir`: `memory_tool::turns_since_memory` over its
    /// history, reset by a `memory` call or a pressed review (its tag), so an unpressed button
    /// comes back next turn; needs a store that is on.
    pub fn review_due(
        &self,
        channel: u64,
        owner_turn: bool,
        backend: &str,
        session_dir: &Path,
        project: Option<&str>,
    ) -> bool {
        let interval = self.settings.nudge_interval;
        if !owner_turn || interval == 0 {
            return false;
        }
        if crate::harness::backend_profile(backend).is_none() {
            return self.turns.review_nudge("", channel, interval).1;
        }
        let store_on =
            (project.is_some() && self.settings.memory_enabled) || self.settings.user_enabled;
        if !store_on {
            return false;
        }
        let file = session_dir.join(format!("{}.json", crate::harness::SESSION_ID));
        let read = match std::fs::read_to_string(&file) {
            // No session yet: no history, the count starts at this turn.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            read => read.map_err(|e| e.to_string()).and_then(|text| {
                let v: serde_json::Value =
                    serde_json::from_str(&text).map_err(|e| e.to_string())?;
                serde_json::from_value::<Vec<common::llm::Message>>(v["messages"].clone())
                    .map_err(|e| e.to_string())
            }),
        };
        let history = match read {
            Ok(history) => history,
            Err(error) => {
                tracing::warn!(op = "memory_nudge.button", channel, path = %file.display(), %error, next = "no review button this turn", "memory: session history unreadable");
                return false;
            }
        };
        // The count includes this turn, not yet in the history (the harness hook's own rule).
        crate::memory_tool::turns_since_memory(&history) >= interval
    }

    /// After a run: applies and strips the `SAENGHARNESS_MEMORY` lines of a non-error reply and
    /// appends the owner notices.
    pub fn after_turn(
        &self,
        result: &str,
        channel: u64,
        project: Option<&str>,
        review_turn: bool,
    ) -> String {
        if is_error_result(result) {
            return result.to_owned();
        }
        let (clean, notices) = self.with_store(project, |store| {
            self.turns
                .apply_markers(result, channel, store, review_turn)
        });
        if notices.is_empty() {
            clean
        } else {
            format!("{clean}\n\n{}", notices.join("\n"))
        }
    }

    // ── !memory ────────────────────────────────────────────────────────────

    /// `!memory <args>` for a thread whose project key is `project`.
    pub fn command(&self, project: Option<&str>, args: &str) -> Reply {
        let parts: Vec<&str> = args.split_whitespace().collect();
        let sub = parts
            .first()
            .map_or("list".to_owned(), |s| s.to_lowercase());
        match (sub.as_str(), parts.len()) {
            ("list", 0 | 1) => Reply::Text(self.list_text(project)),
            ("pending", 1) => Reply::Card(self.card()),
            ("doctor", 1) => Reply::Text(self.doctor_text(project)),
            ("forget", 2) => match parts[1].parse::<i64>().ok() {
                Some(id) => Reply::Text(self.forget_text(project, id)),
                None => Reply::Text(usage().to_owned()),
            },
            (verb @ ("approve" | "reject"), 2) => {
                Reply::Text(self.resolve(parts[1], verb == "approve").join("\n"))
            }
            ("approval", 2) if matches!(parts[1].to_lowercase().as_str(), "on" | "off") => {
                self.turns.set_approval(parts[1].eq_ignore_ascii_case("on"));
                Reply::Text(
                    if self.approval() {
                        t!(
                            th: "🔒 memory write ทุกครั้งต้องรออนุมัติ (จนกว่าจะ restart)",
                            en: "🔒 every memory write needs approval (until restart)"
                        )
                    } else {
                        t!(
                            th: "🔓 memory write เขียนทันที ยกเว้น replace/remove ในรอบ review (จนกว่าจะ restart)",
                            en: "🔓 memory writes land at once, except replace/remove in a review round (until restart)"
                        )
                    }
                    .to_owned(),
                )
            }
            _ => Reply::Text(usage().to_owned()),
        }
    }

    /// `!memory forget <id>`: [`crate::forget::forget_observation`] rendered.
    pub fn forget_text(&self, project: Option<&str>, id: i64) -> String {
        use crate::forget::{ForgetOne, forget_observation};
        match forget_observation(&mut self.conn.conn(), project, id) {
            Ok(ForgetOne::Deleted(title)) => t!(
                th: format!("🗑️ ลบ memory #{id} แล้ว: {title}"),
                en: format!("🗑️ Deleted memory #{id}: {title}"),
            ),
            Ok(ForgetOne::NotFound) => t!(
                th: format!("❌ ไม่พบ memory #{id} ใน repo นี้"),
                en: format!("❌ Memory #{id} not found in this repo"),
            ),
            Ok(ForgetOne::NoRepo) => t!(
                th: "❌ thread นี้ยังไม่ผูก repo — ลบ memory ไม่ได้".to_owned(),
                en: "❌ This thread has no repo bound: cannot forget a memory".to_owned(),
            ),
            Err(error) => t!(
                th: format!("❌ ลบ memory #{id} ไม่สำเร็จ: {error}"),
                en: format!("❌ Forgetting memory #{id} failed: {error}"),
            ),
        }
    }

    /// `!memory doctor`: [`memory::doctor::report`] rendered.
    pub fn doctor_text(&self, project: Option<&str>) -> String {
        let report = memory::doctor::report(&self.conn.conn(), project);
        match report {
            Ok(report) => render_doctor(&report),
            Err(error) => {
                tracing::error!(op = "memory.doctor", project = project.unwrap_or("-"), err = %error, "memory-ui: doctor report failed");
                format!("❌ memory doctor: {error}")
            }
        }
    }

    /// Both stores, user first: off, unbound, or the usage head plus numbered entries.
    pub fn list_text(&self, project: Option<&str>) -> String {
        self.with_store(project, |store| {
            [Target::User, Target::Memory]
                .map(|target| {
                    let name = target.store_name();
                    let (enabled, limit) = match target {
                        Target::User => (self.settings.user_enabled, self.settings.user_limit),
                        Target::Memory => {
                            (self.settings.memory_enabled, self.settings.memory_limit)
                        }
                    };
                    if !enabled {
                        return t!(
                            th: format!("**{name}** — ปิดอยู่"),
                            en: format!("**{name}** — off")
                        );
                    }
                    if target == Target::Memory && project.is_none() {
                        return t!(
                            th: format!("**{name}** — เธรดนี้ยังไม่ได้ผูก repo"),
                            en: format!("**{name}** — this thread is not bound to a repo")
                        );
                    }
                    let entries = store.entries(target);
                    let head = format!("**{name}** ({})", usage_line(&entries, limit));
                    if entries.is_empty() {
                        return format!("{head}\n{}", t!(th: "(ว่าง)", en: "(empty)"));
                    }
                    let lines: Vec<String> = entries
                        .iter()
                        .enumerate()
                        .map(|(i, e)| format!("{}. {e}", i + 1))
                        .collect();
                    format!("{head}\n{}", lines.join("\n"))
                })
                .join("\n\n")
        })
    }

    /// Approves or rejects one record or `all`; one `✅`/`❌` line each. Approve applies in the
    /// repo the record was staged for, so no thread project is needed.
    fn resolve(&self, id: &str, approve: bool) -> Vec<String> {
        let lines = self.with_store(None, |store| {
            let ids: Vec<String> = if id == "all" {
                store.list_pending().into_iter().map(|r| r.id).collect()
            } else {
                vec![id.to_owned()]
            };
            ids.iter()
                .map(|pid| {
                    let error = if approve {
                        let outcome = store.approve(pid);
                        (!outcome.success).then(|| outcome.error.unwrap_or_default()) // silent-ok: failed approve without error text shows an empty reason, Option
                    } else {
                        (!store.reject(pid)).then(|| format!("No pending memory write '{pid}'."))
                    };
                    match error {
                        None => format!("✅ `{pid}`"),
                        Some(error) => format!("❌ `{pid}`: {error}"),
                    }
                })
                .collect::<Vec<_>>()
        });
        tracing::info!(
            count = lines.len(),
            outcome = if approve { "approve" } else { "reject" },
            "memory: pending resolved"
        );
        if lines.is_empty() {
            vec![none_pending().to_owned()]
        } else {
            lines
        }
    }

    // ── the pending card ───────────────────────────────────────────────────

    /// The pending card over every staged record, as of now.
    pub fn card(&self) -> Message {
        let records = self.with_store(None, |store| store.list_pending());
        Message {
            embeds: vec![pending_embed(&records)],
            components: pending_buttons(&records),
            ..Message::default()
        }
    }

    /// A card button; `None` = not a memory card id.
    pub fn click(&self, custom_id: &str) -> Option<CardClick> {
        let rest = custom_id.strip_prefix(PREFIX)?.strip_prefix(KIND)?;
        let (action, id) = rest.strip_prefix(':')?.split_once(':')?;
        let approve = match action {
            "ok" => true,
            "no" => false,
            _ => return None,
        };
        let line = self.resolve(id, approve).swap_remove(0);
        Some(CardClick {
            error: line.starts_with('❌').then_some(line),
            card: self.card(),
        })
    }
}

/// The doctor report as chat text (pure: no DB, no clock).
pub fn render_doctor(r: &memory::doctor::DoctorReport) -> String {
    use memory::doctor::Status;
    let mut out = vec![t!(th: "🩺 สุขภาพ memory", en: "🩺 Memory doctor").to_owned()];
    let mb = r.db_bytes as f64 / 1_048_576.0;
    let first = r.first_row_epoch.map_or("-".to_owned(), |ms| {
        chrono::DateTime::from_timestamp_millis(ms)
            .map_or("-".to_owned(), |d| d.format("%Y-%m-%d").to_string())
    });
    out.push(format!(
        "{}: {} · {}: {} · {}: {} · tool_uses: {}",
        t!(th: "observations", en: "observations"),
        r.observations,
        t!(th: "summaries", en: "summaries"),
        r.summaries,
        t!(th: "prompts", en: "prompts"),
        r.user_prompts,
        r.tool_uses
    ));
    out.push(format!(
        "{} {first} · DB {mb:.1} MB · {} {}",
        t!(th: "แถวแรก", en: "first row"),
        t!(th: "รวมซ้ำ", en: "merged duplicates"),
        r.merged_duplicates
    ));
    for check in &r.checks {
        let icon = match check.status {
            Status::Ok => "✅",
            Status::Warn => "⚠️",
            Status::Fail => "❌",
        };
        let detail = match check.name {
            "fts_integrity" => {
                let bad: Vec<String> = r
                    .fts
                    .iter()
                    .filter_map(|(t, e)| e.as_ref().map(|e| format!("{t}: {e}")))
                    .collect();
                if bad.is_empty() {
                    format!("{} {}", r.fts.len(), t!(th: "ตาราง ok", en: "tables ok"))
                } else {
                    bad.join("; ")
                }
            }
            "segmenter" => r.segmenter.clone().unwrap_or_else(|| "-".into()),
            "orphans" => format!(
                "obs_files {} · tool_uses {}",
                r.orphan_obs_files, r.orphan_tool_uses
            ),
            _ => {
                if r.outcomes.is_empty() {
                    "-".into()
                } else {
                    r.outcomes
                        .iter()
                        .map(|o| {
                            format!(
                                "{}/{}: valid {} invalid {} missing {} skipped {}",
                                o.backend, o.model, o.valid, o.invalid, o.missing, o.skipped
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("; ")
                }
            }
        };
        out.push(format!("{icon} {}: {detail}", check.name));
    }
    if !r.tools.is_empty() {
        let tools: Vec<String> = r.tools.iter().map(|(n, c)| format!("{n} {c}")).collect();
        out.push(format!("tools: {}", tools.join(", ")));
    }
    if let Some(l) = &r.last_repair {
        out.push(format!(
            "{}: {} ({}) @ {}",
            t!(th: "ซ่อม FTS ล่าสุด", en: "last FTS repair"),
            l.table,
            l.reason,
            l.epoch_s
        ));
    }
    out.join("\n")
}

/// The card's embed: the first [`PENDING_CARD_MAX`] records, then an overflow line.
pub fn pending_embed(records: &[PendingRecord]) -> Embed {
    let mut lines: Vec<String> = records
        .iter()
        .take(PENDING_CARD_MAX)
        .map(|r| format!("`{}` {}", r.id, r.summary))
        .collect();
    if records.len() > PENDING_CARD_MAX {
        let more = records.len() - PENDING_CARD_MAX;
        lines.push(t!(
            th: format!("…อีก {more} รายการ — `{COMMAND} approve all` / `reject all`"),
            en: format!("…{more} more — `{COMMAND} approve all` / `reject all`")
        ));
    }
    let description = if lines.is_empty() {
        none_pending().to_owned()
    } else {
        lines.join("\n")
    };
    Embed {
        author: None,
        color: Some(if records.is_empty() { DARK_GREY } else { GOLD }),
        description: Some(description),
        fields: Vec::new(),
        footer: Some(EmbedFooter {
            icon_url: None,
            proxy_icon_url: None,
            text: t!(th: "✅ เขียนจริง · ❌ ทิ้ง", en: "✅ Write it · ❌ Discard").to_owned(),
        }),
        image: None,
        kind: "rich".to_owned(),
        provider: None,
        thumbnail: None,
        timestamp: None,
        title: Some(t!(
            th: format!("💾 Memory รออนุมัติ ({})", records.len()),
            en: format!("💾 Memory awaiting approval ({})", records.len())
        )),
        url: None,
        video: None,
    }
}

/// ✅ then ❌ per shown record, labelled with its id, five per row.
pub fn pending_buttons(records: &[PendingRecord]) -> Vec<Component> {
    let buttons: Vec<Component> = records
        .iter()
        .take(PENDING_CARD_MAX)
        .flat_map(|r| {
            [
                ("ok", "✅", ButtonStyle::Success),
                ("no", "❌", ButtonStyle::Danger),
            ]
            .map(|(action, emoji, style)| {
                Component::Button(Button {
                    id: None,
                    custom_id: Some(format!("{PREFIX}{KIND}:{action}:{}", r.id)),
                    disabled: false,
                    emoji: Some(EmojiReactionType::Unicode {
                        name: emoji.to_owned(),
                    }),
                    label: Some(r.id.clone()),
                    style,
                    url: None,
                    sku_id: None,
                })
            })
        })
        .collect();
    buttons
        .chunks(ROW_BUTTONS)
        .map(|row| {
            Component::ActionRow(ActionRow {
                id: None,
                components: row.to_vec(),
            })
        })
        .collect()
}
