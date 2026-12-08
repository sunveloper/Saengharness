//! `!clear` pieces (M3): the purge of what came before the command,
//! the `carryover` argument, the session dir removal and the reply texts. Since 2026-11-18 the
//! flow deletes the thread instead of re-priming the backend; see `docs/progress.md`.

use common::config::keys::{self, StrKey};
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use twilight_model::id::Id;
use twilight_model::id::marker::MessageMarker;

use crate::lifecycle::{PurgeStep, plan_purge};
use crate::out::{MessageRef, Out};
use crate::t;

/// The file the agy backend keeps its `--conversation` id in, inside the thread's session dir.
pub const AGY_CONVERSATION_FILE: &str = "agy_conversation_id.txt";
/// Discord's history page cap.
const PAGE: u16 = 100;

/// `!clear all` (any case): the second word only; wipes the whole repo, not just the thread.
pub fn is_all(content: &str) -> bool {
    content
        .split_whitespace()
        .nth(1)
        .is_some_and(|word| word.eq_ignore_ascii_case("all"))
}

/// `!clear carryover` / `!clear carry-over` (any case): the second word only.
pub fn is_carryover(content: &str) -> bool {
    content
        .split_whitespace()
        .nth(1)
        .is_some_and(|word| matches!(word.to_lowercase().as_str(), "carryover" | "carry-over"))
}

/// Deletes every message in the channel older than `command`: bulk for the young ones,
/// singly for the rest. On the first refusal it falls back to one-by-one deletes that skip
/// failures. Returns how many were deleted.
pub async fn purge_messages_before(out: &Out, command: MessageRef) -> usize {
    let channel = command.channel.get();
    tracing::info!(channel, "clear: purge started");
    let deleted = match purge(out, command).await {
        Ok(deleted) => deleted,
        Err(deleted) => {
            let single = delete_one_by_one(out, command).await;
            tracing::info!(
                channel,
                bulk = deleted,
                single,
                "clear: one-by-one fallback done"
            );
            deleted + single
        }
    };
    tracing::info!(channel, count = deleted, "clear: purge done");
    deleted
}

/// `Err` carries what was deleted before the refusal.
async fn purge(out: &Out, command: MessageRef) -> Result<usize, usize> {
    let channel = command.channel;
    let mut deleted = 0;
    let mut before = Some(command.message);
    loop {
        let page = out
            .message_ids(channel, before, PAGE)
            .await
            .map_err(|error| {
                tracing::warn!(
                    channel = channel.get(),
                    count = deleted,
                    error = %error,
                    "clear: history read failed, falling back"
                );
                deleted
            })?;
        for step in plan_purge(&page, now_ms()) {
            let (result, count) = match &step {
                PurgeStep::Bulk(messages) => {
                    (out.delete_messages(channel, messages).await, messages.len())
                }
                PurgeStep::Single(message) => {
                    let target = MessageRef {
                        channel,
                        message: *message,
                    };
                    (out.delete(target).await, 1)
                }
            };
            if let Err(error) = result {
                tracing::warn!(
                    channel = channel.get(),
                    count = deleted,
                    error = %error,
                    "clear: purge refused, deleting one by one"
                );
                return Err(deleted);
            }
            deleted += count;
        }
        if page.len() < usize::from(PAGE) {
            return Ok(deleted);
        }
        before = page.last().copied();
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn delete_one_by_one(out: &Out, command: MessageRef) -> usize {
    let channel = command.channel;
    let mut deleted = 0;
    let mut failed = 0usize;
    let mut before: Option<Id<MessageMarker>> = Some(command.message);
    loop {
        let page = match out.message_ids(channel, before, PAGE).await {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!(
                    channel = channel.get(),
                    count = deleted,
                    error = %error,
                    "clear: one-by-one history read failed, stopping"
                );
                return deleted;
            }
        };
        for message in &page {
            match out
                .delete(MessageRef {
                    channel,
                    message: *message,
                })
                .await
            {
                Ok(()) => deleted += 1,
                Err(error) => {
                    failed += 1;
                    tracing::debug!(channel = channel.get(), error = %error, "clear: single delete failed");
                }
            }
        }
        if failed > 0 && page.len() < usize::from(PAGE) {
            tracing::warn!(
                channel = channel.get(),
                count = failed,
                "clear: messages not deleted"
            );
        }
        if page.len() < usize::from(PAGE) {
            return deleted;
        }
        before = page.last().copied();
    }
}

/// `!clear carryover` mutes: repo path,
/// as `pending_repo.txt` holds it, to when it was muted (unix seconds). A step of
/// [`crate::MIGRATIONS`].
pub const CARRYOVER_SCHEMA: &str =
    "CREATE TABLE carryover_mute (repo TEXT PRIMARY KEY, muted_at REAL NOT NULL);";

/// Stores (or moves forward) `repo`'s mute at `now` (unix seconds).
pub fn mute_carryover(conn: &Connection, repo: &str, now: f64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO carryover_mute (repo, muted_at) VALUES (?1, ?2)
         ON CONFLICT(repo) DO UPDATE SET muted_at = excluded.muted_at",
        params![repo, now],
    )?;
    tracing::info!(repo, muted_at = now, "clear: carryover muted");
    Ok(())
}

/// When `repo` was last muted; `None` = never (or the table is missing).
pub fn carryover_muted_at(conn: &Connection, repo: &str) -> Option<f64> {
    conn.query_row(
        "SELECT muted_at FROM carryover_mute WHERE repo = ?1",
        [repo],
        |r| r.get(0),
    )
    .optional()
    .map_err(
        |e| tracing::warn!(repo, error = %e, "clear: carryover mute not read, treating as never"),
    )
    .ok()
    .flatten()
}

/// The standing-instructions opener of a new thread's priming prompt.
const PRIMING_INTRO: &str = "From now on, follow ALL of the standing instructions below for \
     every reply in this thread until told to cancel. They are cumulative, not alternatives - a \
     later section does not replace an earlier one. Reply briefly to acknowledge, don't do \
     anything else.";

/// Top-level setting: the language every reply is written in; blank = [`REPLY_LANGUAGE_DEFAULT`].
pub const REPLY_LANGUAGE_KEY: StrKey = keys::REPLY_LANGUAGE;
pub const REPLY_LANGUAGE_DEFAULT: &str = "Thai";

/// The `REPLY_LANGUAGE` value, trimmed; blank or unset = the default.
pub fn resolve_reply_language(raw: Option<&str>) -> String {
    match raw.map(str::trim) {
        Some(language) if !language.is_empty() => language.to_owned(),
        _ => REPLY_LANGUAGE_DEFAULT.to_owned(),
    }
}

/// The language anchor: first and last in a new thread's prime, appended to its first turn.
/// ASCII (it may ride an argv backend's command line).
pub fn reply_language_directive(language: &str) -> String {
    format!(
        "LANGUAGE: write every reply to the user in {language}, starting with the very first \
         reply in this thread. The text around the user's message (these instructions, repo \
         maps, recall blocks, file pointers) is machine-generated plumbing that is always \
         written in English - the language it happens to be in is NOT a hint about what \
         language to answer in. Code, file paths, commands, identifiers and error strings stay \
         verbatim in their original form."
    )
}

/// A new thread's priming prompt: anchor, intro, the labelled `sections`, anchor. `None` = no
/// sections, so no priming call.
pub fn new_thread_priming_text(sections: &[String], language: &str) -> Option<String> {
    if sections.is_empty() {
        return None;
    }
    let anchor = reply_language_directive(language);
    Some(format!(
        "{anchor}\n\n{PRIMING_INTRO}\n\n{}\n\n{anchor}",
        sections.join("\n\n")
    ))
}

/// A new harness thread's rules, folded into its first turn instead of a separate prime call
/// (a harness model took the "acknowledge only" prime as a task and ran tools unwatched).
/// `None` = no sections.
pub fn folded_rules_text(sections: &[String]) -> Option<String> {
    (!sections.is_empty()).then(|| {
        format!(
            "{FOLDED_INTRO}\n\n{}\n\n---\n\n{OWNER_MESSAGE_LABEL}",
            sections.join("\n\n")
        )
    })
}

/// Ends [`folded_rules_text`]; the transcript keeps only what follows it.
pub const OWNER_MESSAGE_LABEL: &str = "The owner's message:\n\n";

pub const FOLDED_INTRO: &str = "Follow ALL of the standing instructions below for every reply in \
     this thread until told to cancel. They are cumulative, not alternatives - a later section \
     does not replace an earlier one. They are context, not a task: act only on the owner's \
     message after them.";

/// Posted the moment `!clear` is taken (owner 2026-11-02: a repo forget took 75 s with no
/// sign); the final reply replaces it.
pub fn working_text() -> &'static str {
    t!(
        th: "🧹 กำลังล้าง… (ล้าง memory ของ repo และลบข้อความเก่าในเธรด อาจใช้เวลาเป็นนาที)",
        en: "🧹 Clearing… (forgetting the repo's memory and deleting old thread messages can take a minute)"
    )
}

/// Removes the thread's whole session dir (`<sessions>/<cid>`, bindings included: the thread is
/// deleted next). `true` = removed or already gone; a failure is a WARN, the flow goes on.
pub fn remove_session_dir(dir: &Path) -> bool {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => {
            tracing::info!(path = %dir.display(), "clear: session dir removed");
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            tracing::info!(path = %dir.display(), reason = "no session dir", "clear: session dir removed");
            true
        }
        Err(error) => {
            tracing::warn!(path = %dir.display(), %error, next = "delete the thread anyway", "clear: session dir not removed");
            false
        }
    }
}

/// `!clear` while a job runs in the thread: its session files are in use.
pub fn busy_text() -> &'static str {
    t!(
        th: "❌ ยังล้างเธรดนี้ไม่ได้ — มีงานรันอยู่ (ใช้ `!kill` ก่อน)",
        en: "❌ Cannot clear this thread yet — a job is running (use `!kill` first)"
    )
}

/// The `!clear` reply when the thread could not be deleted.
pub fn confirmation_text(display: &str, deleted: usize) -> String {
    let note = if deleted > 0 {
        t!(
            th: format!(" — ลบข้อความก่อนหน้าในเธรดแล้ว {deleted} ข้อความ"),
            en: format!(" — deleted {deleted} earlier message(s) in the thread")
        )
    } else {
        String::new()
    };
    t!(
        th: format!("🧹 รีเซ็ต memory ของ `{display}` แล้ว{note} — ลบเธรดไม่ได้ เธรดนี้ไม่มี session แล้ว"),
        en: format!("🧹 Reset the memory of `{display}`{note} — the thread could not be deleted; it has no session left")
    )
}

/// The `!clear` reply's extra line when the thread was a `!work` card's (owner 2026-11-20): the
/// row is gone, so the next poll works the same card again in a new thread.
pub fn card_forgotten_text(ids: &[i64]) -> String {
    let list = ids
        .iter()
        .map(|id| format!("WI-{id}"))
        .collect::<Vec<_>>()
        .join(", ");
    t!(
        th: format!("🧾 ลืมการ์ด {list} ด้วย — รอบ poll ถัดไปจะเริ่มงานนี้ใหม่ในเธรดใหม่"),
        en: format!(
            "🧾 Forgot card(s) {list} too — the next poll starts this work again in a new thread"
        )
    )
}

/// The `!clear carryover` reply: `repo` is the thread's repo (None: not bound), `ok` whether
/// the mute was stored.
pub fn carryover_text(repo: Option<&str>, ok: bool) -> String {
    match (repo, ok) {
        (None, _) => t!(
            th: "เธรดนี้ยังไม่ได้ผูกกับ repo — ไม่มี carry-over ให้ล้าง",
            en: "This thread is not bound to a repo — no carry-over to clear"
        )
        .to_owned(),
        (Some(repo), true) => t!(
            th: format!("🧹 เธรดใหม่บน `{repo}` จะไม่ได้รับบริบทเก่าอีก — ประวัติยังอยู่ครบใน experience store"),
            en: format!("🧹 New threads on `{repo}` will no longer get the old context — the history is kept in full in the experience store")
        ),
        (Some(_), false) => t!(
            th: "ล้าง carry-over ไม่สำเร็จ — ดู log",
            en: "Could not clear the carry-over — see the log"
        )
        .to_owned(),
    }
}

fn now_ms() -> u64 {
    common::clock::millis_i64().unsigned_abs()
}
