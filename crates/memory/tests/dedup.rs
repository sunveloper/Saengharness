//! P8 title dedup (normalizer, identity guard, backfill) and P9 reinforcement helpers.

use memory::dedup::{
    act_r_score, appended, backfill_title_keys, backfill_with_cap, exact_title_match,
    normalize_title, title_key,
};
use rusqlite::Connection;

fn db() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().unwrap();
    let conn = common::store::open(&dir.path().join("memory.db"), &[memory::MIGRATIONS]).unwrap();
    (dir, conn)
}

fn raw_row(conn: &Connection, title: &str, n: i64) {
    conn.execute(
        "INSERT INTO observations (memory_session_id, project, type, title, content_hash, created_at, created_at_epoch)
         VALUES ('s', 'p', 'change', ?1, ?2, 't', 1)",
        rusqlite::params![title, format!("h{n}")],
    )
    .unwrap();
}

#[test]
fn normalizer_keeps_thai_marks_and_folds_nfkc() {
    // Same base letters, different tone mark: must not collapse.
    assert_ne!(
        title_key("p", "ข้าว"),
        title_key("p", "ข่าว"),
        "tone marks are \\p{{M}} and must stay"
    );
    assert_eq!(normalize_title("ＦＩＸ  Build!"), "fix build");
    assert_eq!(title_key("p", "Fix, build"), title_key("p", "fix build"));
    assert_ne!(title_key("p", "fix"), title_key("q", "fix"));
}

#[test]
fn punctuation_only_title_has_no_key() {
    assert_eq!(normalize_title("?!... --"), "");
    assert_eq!(title_key("p", "?!..."), None);
}

#[test]
fn identity_guard_separates_technical_titles() {
    assert!(exact_title_match("Fix build", "fix: build!"));
    assert!(!exact_title_match("Port to C++", "Port to C"));
    assert!(!exact_title_match("check a>0", "check a<0"));
    assert!(!exact_title_match("bump to v1.2", "bump to v1.3"));
    assert!(!exact_title_match("edit src/a.rs", "edit src/b.rs"));
}

#[test]
fn backfill_stamps_once() {
    let (_d, mut conn) = db();
    raw_row(&conn, "Fix build", 1);
    raw_row(&conn, "?!", 2);
    assert_eq!(backfill_title_keys(&mut conn).unwrap(), 1);
    let key: Option<String> = conn
        .query_row(
            "SELECT title_key FROM observations WHERE title = 'Fix build'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(key, title_key("p", "Fix build"));
    raw_row(&conn, "Another", 3);
    assert_eq!(
        backfill_title_keys(&mut conn).unwrap(),
        0,
        "stamp matches: no-op"
    );
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM observations WHERE title = 'Another' AND title_key IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1);
}

#[test]
fn backfill_over_the_cap_is_skipped() {
    let (_d, mut conn) = db();
    raw_row(&conn, "a one", 1);
    raw_row(&conn, "b two", 2);
    assert_eq!(backfill_with_cap(&mut conn, 1).unwrap(), 0);
    let stamped: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM memory_meta WHERE key = 'title_key_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stamped, 0, "a skipped pass leaves no stamp");
}

#[test]
fn reinforcement_is_one_per_utc_day_and_capped() {
    assert_eq!(appended(&[], 100), Some(vec![100]));
    assert_eq!(appended(&[100], 200), None, "same UTC day");
    let day = 86_400;
    let many: Vec<i64> = (0..10).map(|i| i * day).collect();
    let next = appended(&many, 10 * day).unwrap();
    assert_eq!(next.len(), 10);
    assert_eq!(next[0], day);
}

#[test]
fn reinforced_row_scores_higher_at_equal_age() {
    let now = 100 * 86_400_000;
    let epoch = now - 30 * 86_400_000;
    let plain = act_r_score(epoch, &[], now);
    let reinforced = act_r_score(epoch, &[(now - 86_400_000) / 1000], now);
    assert!(reinforced > plain);
}
