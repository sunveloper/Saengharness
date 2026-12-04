//! Per-thread local context profile `sessions/<cid>/local_ctx.txt`: it overrides the compact budget and rollover threshold of
//! that one thread; every other thread keeps the config values.

use std::fs;

use bot::session::{LOCAL_CTX_PROFILES, SessionStore, local_ctx_profile};
use tempfile::TempDir;

const CID: u64 = 424_242;

fn bot_db(dir: &std::path::Path) -> rusqlite::Connection {
    common::store::open(&dir.join("bot.db"), &[bot::MIGRATIONS]).expect("open bot.db")
}

fn store() -> (TempDir, SessionStore) {
    let dir = TempDir::new().expect("tempdir");
    let store = SessionStore::new(dir.path(), "anvil", bot_db(dir.path()));
    (dir, store)
}

/// Owner 2026-11-03: llama-server `--ctx-size` 131072, so the big profile is `128K`
/// (100000 / 80000) and its budget stays below that window.
#[test]
fn profiles_fit_the_131072_llama_server_window() {
    let names: Vec<&str> = LOCAL_CTX_PROFILES.iter().map(|p| p.name).collect();
    assert_eq!(names, ["128K", "80K"]);
    let p80 = local_ctx_profile("80K").expect("80K");
    assert_eq!((p80.budget, p80.rollover), (72_000, 32_000));
    let p128 = local_ctx_profile("128K").expect("128K");
    assert_eq!((p128.budget, p128.rollover), (100_000, 80_000));
    assert!(p128.budget < 131_072);
    assert!(
        local_ctx_profile("256K").is_none(),
        "retired with the 262144 window"
    );
    assert!(
        local_ctx_profile("80k").is_none(),
        "keys are case-sensitive"
    );
}

#[test]
fn set_80k_is_stored_for_that_thread_only() {
    let (_dir, store) = store();
    assert_eq!(store.get_local_ctx(CID), None);
    assert!(store.set_local_ctx(CID, Some("80K")));
    assert_eq!(store.get_local_ctx(CID).map(|p| p.name), Some("80K"));
    assert_eq!(store.get_local_ctx(CID + 1), None);
}

#[test]
fn unknown_profile_is_refused_and_none_clears() {
    let (_dir, store) = store();
    assert!(!store.set_local_ctx(CID, Some("1M")));
    assert_eq!(store.get_local_ctx(CID), None);
    assert!(store.set_local_ctx(CID, Some("80K")));
    assert!(store.set_local_ctx(CID, None));
    assert_eq!(store.get_local_ctx(CID), None);
}

#[test]
fn a_hand_edited_unknown_value_reads_as_none() {
    let (_dir, store) = store();
    fs::create_dir_all(store.dir(CID)).expect("mkdir");
    fs::write(store.dir(CID).join("local_ctx.txt"), "1M").expect("write");
    assert_eq!(store.get_local_ctx(CID), None);
    fs::write(store.dir(CID).join("local_ctx.txt"), " 128K\n").expect("write");
    assert_eq!(store.get_local_ctx(CID).map(|p| p.name), Some("128K"));
}
