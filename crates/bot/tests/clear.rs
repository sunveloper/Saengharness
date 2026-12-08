//! `!clear` pieces: the purge before the command, the argument
//! split, the agy reset, the re-prime wait and the reply texts.

use crate::fake;

use std::time::{SystemTime, UNIX_EPOCH};

use bot::clear;
use bot::out::MessageRef;
use fake::*;
use twilight_model::id::Id;

/// A snowflake made `age_s` seconds ago, plus `n` to keep ids apart.
fn snowflake(age_s: u64, n: u64) -> u64 {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    ((now_ms - age_s * 1000 - 1_420_070_400_000) << 22) + n
}

fn command(id: u64) -> MessageRef {
    MessageRef {
        channel: channel(),
        message: Id::new(id),
    }
}

#[tokio::test(start_paused = true)]
async fn purge_deletes_only_what_came_before_the_command() {
    let fake = Fake::new();
    let young = [snowflake(60, 3), snowflake(60, 2), snowflake(60, 1)];
    let old = snowflake(20 * 86_400, 0);
    let cmd = snowflake(10, 0);
    let after = snowflake(5, 0);
    fake.lock()
        .history
        .insert(CHANNEL, vec![after, cmd, young[0], young[1], young[2], old]);
    assert_eq!(
        clear::purge_messages_before(&out(&fake), command(cmd)).await,
        4
    );
    let state = fake.lock();
    assert_eq!(state.bulk_deletes, [young.to_vec()]);
    assert_eq!(state.deletes, [old], "older than 14 days goes one by one");
}

#[tokio::test(start_paused = true)]
async fn purge_falls_back_to_single_deletes_and_counts_only_successes() {
    let fake = Fake::new();
    let old = [snowflake(30 * 86_400, 2), snowflake(30 * 86_400, 1)];
    let cmd = snowflake(10, 0);
    fake.lock()
        .history
        .insert(CHANNEL, vec![cmd, old[0], old[1]]);
    fake.lock().delete_fail = Some(http(403));
    assert_eq!(
        clear::purge_messages_before(&out(&fake), command(cmd)).await,
        0
    );
    // Purge stopped at the first refusal; the fallback tried each message once more.
    assert_eq!(fake.lock().delete_attempts, 3);
}

#[test]
fn all_argument_is_the_second_word_any_case() {
    for content in ["!clear all", "!clear  ALL ", "!clear All"] {
        assert!(clear::is_all(content), "{content}");
    }
    for content in ["!clear", "!clear carryover", "!clear allx", "!clearall"] {
        assert!(!clear::is_all(content), "{content}");
    }
}

#[test]
fn carryover_argument_is_case_insensitive_and_needs_the_word() {
    for content in [
        "!clear carryover",
        "!clear  Carry-Over ",
        "!clear CARRYOVER",
    ] {
        assert!(clear::is_carryover(content), "{content}");
    }
    for content in ["!clear", "!clear carry", "!clearcarryover"] {
        assert!(!clear::is_carryover(content), "{content}");
    }
}

#[test]
fn reply_texts() {
    assert_eq!(
        clear::confirmation_text("Claude", 0),
        "🧹 รีเซ็ต memory ของ `Claude` แล้ว — ลบเธรดไม่ได้ เธรดนี้ไม่มี session แล้ว"
    );
    assert_eq!(
        clear::confirmation_text("agy", 12),
        "🧹 รีเซ็ต memory ของ `agy` แล้ว — ลบข้อความก่อนหน้าในเธรดแล้ว 12 ข้อความ — ลบเธรดไม่ได้ เธรดนี้ไม่มี session แล้ว"
    );
    assert_eq!(
        clear::carryover_text(Some("C:/r"), true),
        "🧹 เธรดใหม่บน `C:/r` จะไม่ได้รับบริบทเก่าอีก — ประวัติยังอยู่ครบใน experience store"
    );
    assert_eq!(
        clear::carryover_text(Some("C:/r"), false),
        "ล้าง carry-over ไม่สำเร็จ — ดู log"
    );
    assert_eq!(
        clear::carryover_text(None, true),
        "เธรดนี้ยังไม่ได้ผูกกับ repo — ไม่มี carry-over ให้ล้าง"
    );
    assert_eq!(
        clear::busy_text(),
        "❌ ยังล้างเธรดนี้ไม่ได้ — มีงานรันอยู่ (ใช้ `!kill` ก่อน)"
    );
}

/// `!clear` (owner 2026-11-18) removes the whole session dir, bindings included; gone already
/// is fine; a path that is a file cannot be removed as a dir and is reported, not panicked.
#[test]
fn clear_removes_the_whole_session_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("42");
    std::fs::create_dir_all(dir.join("agents")).unwrap();
    std::fs::write(dir.join("pending_repo.txt"), "C:/r").unwrap();
    std::fs::write(dir.join("claude_session_id.txt"), "sid").unwrap();
    assert!(clear::remove_session_dir(&dir));
    assert!(!dir.exists());
    assert!(clear::remove_session_dir(&dir), "already gone");
    let file = tmp.path().join("not-a-dir");
    std::fs::write(&file, "x").unwrap();
    assert!(!clear::remove_session_dir(&file));
}
