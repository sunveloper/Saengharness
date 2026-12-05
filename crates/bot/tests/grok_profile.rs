//! The `grok` backend's model store (`grok::profile::DbStore`): the offline model list, the
//! discovered list, the effort ladder, and one resolver for every renderer (AGENTS.md "UI state
//! comes from one source").

use bot::grok::profile::{self, DbStore, EFFORTS, MODELS, SCHEMA};
use bot::model_resolve::ModelStore;
use rusqlite::Connection;

fn db() -> Connection {
    let conn = Connection::open_in_memory().expect("in-memory db");
    conn.execute_batch(SCHEMA).expect("schema");
    conn
}

#[test]
fn grok_profile_offline_models_and_ladder() {
    let ids: Vec<_> = MODELS.iter().map(|m| m.key).collect();
    assert_eq!(
        ids,
        ["grok-4.7", "grok-4.7-build-fast", "grok-4.6", "grok-4.5"]
    );
    assert_eq!(EFFORTS, ["low", "medium", "high", "xhigh"]);
    let store = DbStore::new(db(), "");
    assert_eq!(store.table().len(), MODELS.len());
    assert_eq!(store.model(), None);
    assert_eq!(
        store.effort("grok-4.7"),
        None,
        "no GROK_EFFORT: the CLI decides"
    );
    assert_eq!(
        DbStore::new(db(), " High ").effort("grok-4.7").as_deref(),
        Some("high"),
        "GROK_EFFORT is the default effort"
    );
}

#[test]
fn grok_profile_set_validates_model_and_effort() {
    let store = DbStore::new(db(), "");
    store.set(Some("grok-4.6"), Some("xhigh")).unwrap();
    assert_eq!(store.model().as_deref(), Some("grok-4.6"));
    assert_eq!(store.effort("grok-4.6").as_deref(), Some("xhigh"));
    assert!(store.set(Some("grok-9"), None).is_err());
    assert!(store.set(Some("grok-4.6"), Some("max")).is_err());
    store.set(None, None).unwrap();
    assert_eq!(store.model(), None);
    assert_eq!(
        store.effort("grok-4.6").as_deref(),
        Some("xhigh"),
        "kept per model"
    );
}

/// The CLI's list becomes the select table in CLI order; the dashboard select (the store's
/// table) and the job badge (`jobs::model_label`) name every model the same.
#[test]
fn grok_profile_discovered_models_feed_the_select_and_the_badge_alike() {
    let store = DbStore::new(db(), "");
    let offered: Vec<(String, String)> = [
        ("grok-5-preview", "Grok 5 Preview"),
        ("grok-4.7", "grok 4.7 (CLI name)"),
    ]
    .map(|(a, b)| (a.to_owned(), b.to_owned()))
    .into();
    store.discovered(&offered);
    let table = store.table();
    let keys: Vec<_> = table.iter().map(|m| m.key).collect();
    assert_eq!(keys, ["grok-5-preview", "grok-4.7"]);
    for m in &table {
        assert_eq!(bot::jobs::model_label("grok", m.key), m.label, "{}", m.key);
    }
    assert_eq!(table[1].efforts, EFFORTS, "a known id keeps its ladder");
    assert_eq!(profile::model_label("grok-4.7-build-fast"), "Grok 4.7 Fast");
    store.set(Some("grok-5-preview"), None).unwrap();
    assert_eq!(store.model().as_deref(), Some("grok-5-preview"));
    store.discovered(&[]);
    assert_eq!(store.table().len(), 2, "an empty offer keeps the cache");
}
