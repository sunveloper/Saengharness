//! Drain-then-swap update (owner 2026-11-09, docs/update.md). `cargo xtask install` stages a
//! new build as `<dir>\saengharness.exe.new` while the bot runs; the bot's update loop
//! (`Bot::update_loop`) sees it, parks every new job ([`Queue`], `Jobs::begin_drain`), waits until
//! nothing is busy (`idle_restart::busy_reasons`), swaps the exe by rename ([`swap`]) and
//! self-restarts; the successor deletes `.old` ([`remove_old`]) and replays the parked jobs.
//! A running exe can be renamed but not overwritten, and `.old` only deleted once its process
//! exits (docs/spikes.md, 2026-11-09).

use common::store::Db;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use twilight_model::id::Id;

use twilight_model::channel::message::component::{ActionRow, ButtonStyle, Component};

use crate::dispatch::Job;
use crate::out::MessageRef;
use crate::t;

/// Click kind of the parked notice's ✅: `saengharness:updaterun:<queue row id>` (owner
/// 2026-11-13: one queued message can be forced through without waiting for the swap).
pub const KIND: &str = "updaterun";

/// The ✅ button's custom id for queue row `row`.
pub fn custom_id(row: i64) -> String {
    format!("{}{KIND}:{row}", crate::cards::PREFIX)
}

/// Click kind of the parked notice's ❌: `saengharness:updatedrop:<queue row id>` (owner
/// 2026-11-18: a queued message can be cancelled, never sent after the update).
pub const DROP_KIND: &str = "updatedrop";

/// The ❌ button's custom id for queue row `row`.
pub fn drop_custom_id(row: i64) -> String {
    format!("{}{DROP_KIND}:{row}", crate::cards::PREFIX)
}

fn parse_kind(id: &str, kind: &str) -> Option<i64> {
    // silent-ok: a click id whose row is not a number is not one of ours (no error to log)
    id.strip_prefix(crate::cards::PREFIX)?
        .strip_prefix(kind)?
        .strip_prefix(':')?
        .parse()
        .ok()
}

/// The queue row id of a ✅ click.
pub fn parse_click(id: &str) -> Option<i64> {
    parse_kind(id, KIND)
}

/// The queue row id of a ❌ click.
pub fn parse_drop(id: &str) -> Option<i64> {
    parse_kind(id, DROP_KIND)
}

fn button(custom_id: String, label: String, style: ButtonStyle) -> Component {
    crate::components::button(custom_id, &label, None, style, false)
}

/// The parked notice's one action row: ✅ run now, ❌ cancel.
pub fn components(row: i64) -> Vec<Component> {
    vec![Component::ActionRow(ActionRow {
        id: None,
        components: vec![
            button(
                custom_id(row),
                t!(th: "✅ ทำเลย ไม่รออัปเดต".to_owned(), en: "✅ Run now, don't wait".to_owned()),
                ButtonStyle::Success,
            ),
            button(
                drop_custom_id(row),
                t!(th: "❌ ยกเลิก ไม่ส่งข้อความนี้".to_owned(), en: "❌ Cancel, never send it".to_owned()),
                ButtonStyle::Danger,
            ),
        ],
    })]
}

/// One migration step: the jobs parked while draining, replayed by the successor.
pub const SCHEMA: &str = "CREATE TABLE update_queue (
    id INTEGER PRIMARY KEY,
    channel_id INTEGER NOT NULL,
    body TEXT NOT NULL,
    queued_at REAL NOT NULL
);";

/// One migration step (owner 2026-11-18): the main-channel draining notice, so the successor
/// deletes it and says which version it runs now.
pub const NOTICE_SCHEMA: &str = "CREATE TABLE update_notice (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    channel_id INTEGER NOT NULL,
    message_id INTEGER NOT NULL,
    from_version TEXT NOT NULL,
    to_version TEXT NOT NULL
);";

/// The draining notice as stored for the successor.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub message: MessageRef,
    /// The exe that posted it (`bot::VERSION`).
    pub from: String,
    /// The staged build's version ([`staged_version`]); `?` = unreadable.
    pub to: String,
}

/// `v2026.11.18.093142` from `saengharness --version`'s `saengharness v2026.11.18.093142`.
pub fn version_of(reply: &str) -> Option<String> {
    reply
        .split_whitespace()
        .find(|w| {
            w.len() > 1 && w.starts_with('v') && w[1..].starts_with(|c: char| c.is_ascii_digit())
        })
        .map(str::to_owned)
}

/// The staged build's version: `<exe>.new --version`; `None` when it cannot run or answers
/// no version (WARN). Blocking.
pub fn staged_version(exe: &Path) -> Option<String> {
    let new = staged(exe);
    let inputs = common::process::ProgramInputs {
        self_exe: Some(new.to_string_lossy().into_owned()),
        ..Default::default()
    };
    let spec = common::process::SpawnSpec {
        program: &common::process::Program::SelfExe,
        inputs: &inputs,
        args: vec!["--version".into()],
        cwd: None,
        console: common::process::ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let output = common::process::std_command(&spec)
        .map_err(|e| e.to_string())
        .and_then(|mut cmd| cmd.output().map_err(|e| e.to_string()));
    match output {
        Ok(out) => {
            let version = version_of(&String::from_utf8_lossy(&out.stdout));
            if version.is_none() {
                tracing::warn!(exe = %new.display(), status = %out.status, next = "notice without version", "update: staged version unreadable");
            }
            version
        }
        Err(error) => {
            tracing::warn!(exe = %new.display(), %error, next = "notice without version", "update: staged version not run");
            None
        }
    }
}

/// Seconds between update-loop ticks.
pub const TICK_S: u64 = 10;
/// While draining, one WARN `update: still draining` this often (no time limit, owner B).
pub const STILL_DRAINING_S: f64 = 30.0 * 60.0;

/// `<exe>` + `suffix` (`saengharness.exe.new`, `saengharness.exe.old`).
fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut name: OsString = exe.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// The staged build `cargo xtask install` drops beside the running exe.
pub fn staged(exe: &Path) -> PathBuf {
    sibling(exe, ".new")
}

/// The previous exe after a swap, deleted by the successor.
pub fn old(exe: &Path) -> PathBuf {
    sibling(exe, ".old")
}

/// The staged build's mtime; `None` = nothing staged.
pub fn staged_at(exe: &Path) -> Option<SystemTime> {
    // silent-ok: no `.new` (NotFound) is the normal nothing-staged case
    std::fs::metadata(staged(exe))
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.modified().unwrap_or(SystemTime::UNIX_EPOCH))
}

/// Swaps `.new` in: a leftover `.old` deleted, `exe` -> `.old`, `.new` -> `exe`. A failed second
/// rename moves `.old` back, so `exe` always exists afterwards.
pub fn swap(exe: &Path) -> io::Result<()> {
    let (new, old) = (staged(exe), old(exe));
    match std::fs::remove_file(&old) {
        Ok(()) => tracing::info!(path = %old.display(), "update: leftover old removed"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", old.display()))),
    }
    std::fs::rename(exe, &old).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("{} -> {}: {e}", exe.display(), old.display()),
        )
    })?;
    if let Err(e) = std::fs::rename(&new, exe) {
        let undo = std::fs::rename(&old, exe);
        tracing::error!(
            new = %new.display(),
            exe = %exe.display(),
            error = %e,
            undo = ?undo.as_ref().err().map(ToString::to_string),
            "update: swap rename failed; old exe moved back"
        );
        return Err(io::Error::new(
            e.kind(),
            format!("{} -> {}: {e}", new.display(), exe.display()),
        ));
    }
    tracing::info!(exe = %exe.display(), "update: swapped");
    Ok(())
}

/// Successor boot, after the old pid exited: deletes `.old`; a failure only warns (retried at
/// the next boot or swap).
pub fn remove_old(exe: &Path) {
    let old = old(exe);
    match std::fs::remove_file(&old) {
        Ok(()) => tracing::info!(path = %old.display(), "update: old exe removed"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(path = %old.display(), %error, reason = "retried next boot", "update: old exe not removed")
        }
    }
}

/// The update loop's state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Normal,
    /// `since` = unix seconds draining began; `warned` = the last still-draining WARN.
    Draining {
        since: f64,
        warned: f64,
    },
}

/// What one tick does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    BeginDrain,
    /// Draining, still busy; `warn` = time for the still-draining WARN.
    Wait {
        warn: bool,
    },
    Swap,
    /// `.new` gone while draining (deleted by hand): parked jobs start, no swap.
    Cancel,
}

/// The pure tick decision. `staged` = `.new` exists and is not the build a swap already failed
/// on; `busy` = `busy_reasons` now.
pub fn decide(phase: Phase, staged: bool, busy: bool, now: f64) -> Action {
    match phase {
        Phase::Normal if staged => Action::BeginDrain,
        Phase::Normal => Action::None,
        Phase::Draining { .. } if !staged => Action::Cancel,
        Phase::Draining { .. } if !busy => Action::Swap,
        Phase::Draining { warned, .. } => Action::Wait {
            warn: now - warned >= STILL_DRAINING_S,
        },
    }
}

/// The update loop's memory between ticks (`Bot::update_tick`).
#[derive(Debug)]
pub struct Tick {
    pub phase: Phase,
    /// The staged build (mtime) a swap failed on: not retried until install stages another.
    pub failed: Option<SystemTime>,
    /// `Jobs::started_total` at the last tick (`busy_reasons` `job-started`).
    pub started: u64,
}

impl Tick {
    pub fn new(started: u64) -> Self {
        Self {
            phase: Phase::Normal,
            failed: None,
            started,
        }
    }
}

/// A parked [`Job`] as stored (`Job` holds ids and a `&'static` backend key).
#[derive(Debug, Serialize, Deserialize)]
struct Body {
    channel: u64,
    prompt: String,
    message: Option<(u64, u64)>,
    new_thread: bool,
    repo: Option<PathBuf>,
    backend: Option<String>,
    attempt: u32,
    /// Older rows have none: they replay as an owner turn.
    #[serde(default)]
    kind: crate::dispatch::TurnKind,
}

impl Body {
    fn of(job: &Job, attempt: u32) -> Self {
        Self {
            channel: job.channel.get(),
            prompt: job.prompt.clone(),
            message: job.message.map(|m| (m.channel.get(), m.message.get())),
            new_thread: job.new_thread,
            repo: job.repo.clone(),
            backend: job.backend.map(str::to_owned),
            attempt,
            kind: job.kind,
        }
    }

    fn job(self) -> Option<(Job, u32)> {
        let backend = match self.backend {
            Some(key) => Some(
                crate::dispatch::BACKENDS
                    .iter()
                    .copied()
                    .find(|b| *b == key)?,
            ),
            None => None,
        };
        let message = match self.message {
            Some((c, m)) => Some(MessageRef {
                channel: Id::new_checked(c)?,
                message: Id::new_checked(m)?,
            }),
            None => None,
        };
        Some((
            Job {
                channel: Id::new_checked(self.channel)?,
                prompt: self.prompt,
                message,
                new_thread: self.new_thread,
                repo: self.repo,
                backend,
                kind: self.kind,
            },
            self.attempt,
        ))
    }
}

/// The `update_queue` table.
pub struct Queue {
    db: Db,
}

impl Queue {
    /// `conn` must carry [`crate::MIGRATIONS`].
    pub fn new(conn: Connection) -> Self {
        Self { db: Db::new(conn) }
    }

    /// Stores a parked job; its row id (the ✅ button's key).
    pub fn push(&self, job: &Job, attempt: u32) -> Result<i64, String> {
        let body = serde_json::to_string(&Body::of(job, attempt)).map_err(|e| e.to_string())?;
        let channel = i64::try_from(job.channel.get()).map_err(|e| e.to_string())?;
        common::store::write(&mut self.db.conn(), |tx| {
            tx.execute(
                "INSERT INTO update_queue (channel_id, body, queued_at) VALUES (?1, ?2, ?3)",
                params![channel, body, crate::session::pending::now()],
            )?;
            Ok(tx.last_insert_rowid())
        })
        .map_err(|e| e.to_string())
    }

    /// One stored job by row id, the row deleted; `Ok(None)` = no such row (already replayed,
    /// forced, or never ours) or an unreadable body (WARN).
    pub fn take(&self, row: i64) -> Result<Option<(Job, u32)>, String> {
        let body: Option<String> = common::store::write(&mut self.db.conn(), |tx| {
            let body = tx
                .query_row(
                    "SELECT body FROM update_queue WHERE id = ?1",
                    params![row],
                    |r| r.get(0),
                )
                .optional()?;
            tx.execute("DELETE FROM update_queue WHERE id = ?1", params![row])?;
            Ok(body)
        })
        .map_err(|e| e.to_string())?;
        Ok(body.and_then(|body| {
            let job = serde_json::from_str::<Body>(&body).ok().and_then(Body::job);
            if job.is_none() {
                tracing::warn!(
                    row,
                    len = body.len(),
                    "update: parked job unreadable; dropped"
                );
            }
            job
        }))
    }

    /// Stores the draining notice (replaces an earlier one).
    pub fn save_notice(&self, notice: &Notice) -> Result<(), String> {
        let channel = i64::try_from(notice.message.channel.get()).map_err(|e| e.to_string())?;
        let message = i64::try_from(notice.message.message.get()).map_err(|e| e.to_string())?;
        common::store::write(&mut self.db.conn(), |tx| {
            tx.execute(
                "INSERT OR REPLACE INTO update_notice (id, channel_id, message_id, from_version, to_version) VALUES (1, ?1, ?2, ?3, ?4)",
                params![channel, message, notice.from, notice.to],
            )
            .map(drop)
        })
        .map_err(|e| e.to_string())
    }

    /// The stored draining notice, the row deleted; `Ok(None)` = none.
    pub fn take_notice(&self) -> Result<Option<Notice>, String> {
        let row: Option<(i64, i64, String, String)> =
            common::store::write(&mut self.db.conn(), |tx| {
                let row = tx
                .query_row(
                    "SELECT channel_id, message_id, from_version, to_version FROM update_notice",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
                tx.execute("DELETE FROM update_notice", [])?;
                Ok(row)
            })
            .map_err(|e| e.to_string())?;
        Ok(row.and_then(|(c, m, from, to)| {
            Some(Notice {
                message: MessageRef {
                    // silent-ok: a stored id <= 0 is no message; nothing to delete
                    channel: Id::new_checked(u64::try_from(c).ok()?)?,
                    // silent-ok: a stored id <= 0 is no message; nothing to delete
                    message: Id::new_checked(u64::try_from(m).ok()?)?,
                },
                from,
                to,
            })
        }))
    }

    /// Every stored job, oldest first, and the rows deleted; an unreadable row is dropped
    /// with a WARN.
    pub fn take_all(&self) -> Result<Vec<(Job, u32)>, String> {
        let bodies: Vec<(i64, String)> = common::store::write(&mut self.db.conn(), |tx| {
            let rows = tx
                .prepare("SELECT id, body FROM update_queue ORDER BY id")?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            tx.execute("DELETE FROM update_queue", [])?;
            Ok(rows)
        })
        .map_err(|e| e.to_string())?;
        Ok(bodies
            .into_iter()
            .filter_map(|(id, body)| {
                let job = serde_json::from_str::<Body>(&body).ok().and_then(Body::job);
                if job.is_none() {
                    tracing::warn!(
                        row = id,
                        len = body.len(),
                        "update: parked job unreadable; dropped"
                    );
                }
                job
            })
            .collect())
    }
}

/// Main channel, when draining begins: `from` = this exe's version, `to` = the staged one.
pub fn draining_notice(busy: &[&str], from: &str, to: &str) -> String {
    let busy = busy.join(", ");
    t!(
        th: format!("🚀📦 มีเวอร์ชันใหม่รออยู่: `{from}` ➡️ `{to}` 🆕 (`saengharness.exe.new`)\n⏳ งานใหม่จะเข้าคิวไว้ 📥 รอจนงานที่รันอยู่เสร็จ ({busy}) 🔧 แล้วบอทจะเปลี่ยน exe และ restart เอง 🔄\n👉 กด 🔁 Restart บน dashboard เพื่อเปลี่ยนทันที ⚡"),
        en: format!("🚀📦 A new version is staged: `{from}` ➡️ `{to}` 🆕 (`saengharness.exe.new`)\n⏳ New jobs are queued 📥 until the running work ends ({busy}) 🔧, then the bot swaps the exe and restarts itself 🔄\n👉 Press 🔁 Restart on the dashboard to swap now ⚡"),
    )
}

/// Main channel, from the successor, in place of the deleted draining notice.
pub fn updated_notice(from: &str, to: &str) -> String {
    t!(
        th: format!("✅🎉 อัปเดตสำเร็จ! ตอนนี้บอทเป็นเวอร์ชัน `{to}` 🚀✨ (จาก `{from}`)"),
        en: format!("✅🎉 Update done! The bot now runs `{to}` 🚀✨ (was `{from}`)"),
    )
}

/// The thread of a job parked while draining; ✅ runs the job on this exe, ❌ drops it.
pub fn parked_notice() -> String {
    t!(
        th: "⏸️ ข้อความนี้เข้าคิวไว้ จะเริ่มทำหลังบอทอัปเดตและ restart เสร็จ — กด ✅ เพื่อทำเลยบน exe เดิม หรือ ❌ เพื่อยกเลิก".to_owned(),
        en: "⏸️ Queued: this runs once the bot has updated and restarted — press ✅ to run it now on the current exe, or ❌ to cancel it.".to_owned(),
    )
}

/// Main channel, when the swap failed and the parked jobs start on the old exe.
pub fn failed_notice(error: &str) -> String {
    t!(
        th: format!("⚠️ เปลี่ยน exe ไม่สำเร็จ ({error}) — บอทใช้ exe เดิมต่อ งานที่เข้าคิวเริ่มแล้ว"),
        en: format!("⚠️ The exe swap failed ({error}) — the bot keeps the old exe; queued jobs started."),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_parse_and_the_notice_round_trips() {
        assert_eq!(
            version_of(
                "saengharness v2026.11.18.093142 
"
            )
            .as_deref(),
            Some("v2026.11.18.093142")
        );
        assert_eq!(version_of("usage: saengharness [OPTIONS]"), None);
        assert_eq!(version_of("v"), None);
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(staged_version(&dir.path().join("none.exe")), None);
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(NOTICE_SCHEMA).unwrap();
        let queue = Queue::new(conn);
        assert_eq!(queue.take_notice().unwrap(), None);
        let notice = Notice {
            message: MessageRef {
                channel: Id::new(5),
                message: Id::new(6),
            },
            from: "v1".into(),
            to: "v2".into(),
        };
        queue.save_notice(&notice).unwrap();
        assert_eq!(queue.take_notice().unwrap(), Some(notice.clone()));
        assert_eq!(queue.take_notice().unwrap(), None, "read once");
        let none = Queue::new(Connection::open_in_memory().unwrap());
        assert!(none.take_notice().is_err());
        assert!(none.save_notice(&notice).is_err());
        assert_eq!(parse_drop(&drop_custom_id(9)), Some(9));
        assert_eq!(parse_drop(&custom_id(9)), None);
        assert_eq!(parse_click(&drop_custom_id(9)), None);
        let text = draining_notice(&["job"], "v1", "v2");
        assert!(text.contains("`v1` ➡️ `v2`"), "{text}");
        assert!(updated_notice("v1", "v2").contains("`v2`"));
    }

    #[test]
    fn decide_drains_waits_swaps_and_cancels() {
        let draining = Phase::Draining {
            since: 0.0,
            warned: 0.0,
        };
        assert_eq!(decide(Phase::Normal, false, true, 0.0), Action::None);
        assert_eq!(decide(Phase::Normal, true, true, 0.0), Action::BeginDrain);
        assert_eq!(decide(draining, true, false, 5.0), Action::Swap);
        assert_eq!(decide(draining, false, true, 5.0), Action::Cancel);
        assert_eq!(
            decide(draining, true, true, 60.0),
            Action::Wait { warn: false }
        );
        assert_eq!(
            decide(draining, true, true, STILL_DRAINING_S),
            Action::Wait { warn: true }
        );
    }

    #[test]
    fn swap_renames_old_then_new_and_clears_a_leftover() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("saengharness.exe");
        std::fs::write(&exe, "v1").unwrap();
        std::fs::write(staged(&exe), "v2").unwrap();
        std::fs::write(old(&exe), "v0").unwrap();
        assert!(staged_at(&exe).is_some());
        swap(&exe).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "v2");
        assert_eq!(std::fs::read_to_string(old(&exe)).unwrap(), "v1");
        assert!(staged_at(&exe).is_none());
        remove_old(&exe);
        assert!(!old(&exe).exists());
        remove_old(&exe);
    }

    #[test]
    fn a_failed_swap_moves_the_old_exe_back() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("saengharness.exe");
        std::fs::write(&exe, "v1").unwrap();
        // `.new` gone between the tick and the swap: `exe -> .old` works, `.new -> exe` fails.
        assert!(staged_at(&exe).is_none());
        let error = swap(&exe).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "v1");
        assert!(!old(&exe).exists());
    }

    #[test]
    fn swap_and_remove_old_report_their_errors() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("saengharness.exe");
        // No exe: the first rename fails, nothing moves.
        std::fs::write(staged(&exe), "v2").unwrap();
        let error = swap(&exe).unwrap_err().to_string();
        assert!(error.contains("saengharness.exe.old"), "{error}");
        assert!(staged_at(&exe).is_some());
        // `.old` a non-empty directory: neither the swap nor the boot cleanup can delete it.
        std::fs::create_dir(old(&exe)).unwrap();
        std::fs::write(old(&exe).join("x"), "").unwrap();
        std::fs::write(&exe, "v1").unwrap();
        assert!(swap(&exe).is_err());
        remove_old(&exe);
        assert!(old(&exe).exists());
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "v1");
    }

    #[test]
    fn the_queue_reports_store_errors_and_drops_unreadable_rows() {
        let job = Job {
            channel: Id::new(7),
            prompt: "p".into(),
            message: None,
            new_thread: false,
            repo: None,
            backend: None,
            kind: crate::dispatch::TurnKind::Owner,
        };
        let bare = Queue::new(Connection::open_in_memory().unwrap());
        assert!(bare.push(&job, 0).is_err(), "no table");
        assert!(bare.take_all().is_err(), "no table");
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        let queue = Queue::new(conn);
        let huge = Job {
            channel: Id::new(u64::MAX),
            ..job.clone()
        };
        assert!(queue.push(&huge, 0).is_err(), "channel over i64");
        queue.push(&job, 3).unwrap();
        queue
            .db
            .conn()
            .execute(
                "INSERT INTO update_queue (channel_id, body, queued_at) VALUES (1, 'not json', 0)",
                [],
            )
            .unwrap();
        assert_eq!(queue.take_all().unwrap(), [(job, 3)]);
        assert!(queue.take_all().unwrap().is_empty());
        assert_eq!(Tick::new(5).started, 5);
    }

    #[test]
    fn take_by_row_leaves_the_other_rows_and_the_button_id_round_trips() {
        let job = Job {
            channel: Id::new(7),
            prompt: "first".into(),
            message: None,
            new_thread: false,
            repo: None,
            backend: None,
            kind: crate::dispatch::TurnKind::Owner,
        };
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        let queue = Queue::new(conn);
        let a = queue.push(&job, 0).unwrap();
        let second = Job {
            prompt: "second".into(),
            ..job.clone()
        };
        let b = queue.push(&second, 2).unwrap();
        assert_ne!(a, b);
        assert_eq!(parse_click(&custom_id(b)), Some(b));
        assert_eq!(
            parse_click(&format!("{}{KIND}:x", crate::cards::PREFIX)),
            None
        );
        assert_eq!(
            parse_click(&format!("{KIND}:{b}")),
            None,
            "needs the bot prefix"
        );
        assert_eq!(queue.take(b).unwrap(), Some((second, 2)));
        assert_eq!(queue.take(b).unwrap(), None, "a second press finds nothing");
        assert_eq!(queue.take(999).unwrap(), None);
        queue
            .db.conn()
            .execute(
                "INSERT INTO update_queue (id, channel_id, body, queued_at) VALUES (50, 1, 'not json', 0)",
                [],
            )
            .unwrap();
        assert_eq!(queue.take(50).unwrap(), None, "unreadable body dropped");
        assert_eq!(queue.take_all().unwrap(), [(job, 0)]);
        assert!(
            Queue::new(Connection::open_in_memory().unwrap())
                .take(1)
                .is_err(),
            "no table"
        );
        let ids: Vec<_> = components(b)
            .iter()
            .filter_map(|c| match c {
                Component::ActionRow(row) => row.components.first().cloned(),
                _ => None,
            })
            .filter_map(|c| match c {
                Component::Button(button) => button.custom_id,
                _ => None,
            })
            .collect();
        assert_eq!(ids, [custom_id(b)]);
    }

    #[test]
    fn a_body_round_trips_and_an_unknown_backend_is_dropped() {
        let job = Job {
            channel: Id::new(7),
            prompt: "hi".into(),
            message: Some(MessageRef {
                channel: Id::new(7),
                message: Id::new(9),
            }),
            new_thread: true,
            repo: Some(PathBuf::from("C:/r")),
            backend: Some("claude"),
            kind: crate::dispatch::TurnKind::GoalLoop,
        };
        let (back, attempt) = Body::of(&job, 2).job().unwrap();
        assert_eq!((back, attempt), (job.clone(), 2));
        let mut bad = Body::of(&job, 0);
        bad.backend = Some("retired".into());
        assert!(bad.job().is_none());
    }
}
