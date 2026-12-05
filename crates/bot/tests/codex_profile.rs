//! The `codex` backend's model store (`codex::profile::DbStore`): the offline list (the recorded
//! `model/list`), the listed-model cache and its refresh age, effort checks, and one resolver for
//! every renderer (AGENTS.md "UI state comes from one source").

use bot::codex::app_server::CodexModel;
use bot::codex::profile::{self, DbStore, EFFORTS, MODELS, SCHEMA};
use bot::model_resolve::ModelStore;
use rusqlite::Connection;
use serde_json::Value;

fn db() -> Connection {
    let conn = Connection::open_in_memory().expect("in-memory db");
    conn.execute_batch(SCHEMA).expect("schema");
    conn
}

/// The ids `model/list` answered in the recorded handshake, in order.
fn recorded_ids() -> Vec<String> {
    let text =
        include_str!("../../../tests/fixtures/codex_app_server/handshake_account_models.jsonl");
    let line = text
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|l| l["msg"]["id"] == 3 && l["msg"].get("result").is_some())
        .expect("model/list answer");
    line["msg"]["result"]["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn codex_profile_offline_models_match_the_recorded_list() {
    let ids: Vec<_> = MODELS.iter().map(|m| m.key.to_owned()).collect();
    assert_eq!(ids, recorded_ids());
    assert_eq!(profile::spec("gpt-6.2-sol").unwrap().efforts, EFFORTS);
    assert!(
        !profile::spec("gpt-6-luna")
            .unwrap()
            .efforts
            .contains(&"ultra")
    );
    let store = DbStore::new(db(), "");
    assert_eq!(store.table().len(), MODELS.len());
    assert_eq!(store.model(), None);
    assert_eq!(
        store.effort("gpt-6.2-sol"),
        None,
        "no CODEX_EFFORT: the CLI decides"
    );
    assert_eq!(
        DbStore::new(db(), " High ")
            .effort("gpt-6.2-sol")
            .as_deref(),
        Some("high"),
        "CODEX_EFFORT is the default effort"
    );
}

#[test]
fn codex_profile_set_validates_model_and_effort() {
    let store = DbStore::new(db(), "");
    store.set(Some("gpt-6-luna"), Some("max")).unwrap();
    assert_eq!(store.model().as_deref(), Some("gpt-6-luna"));
    assert_eq!(store.effort("gpt-6-luna").as_deref(), Some("max"));
    assert!(store.set(Some("gpt-0"), None).is_err());
    assert!(store.set(Some("gpt-6-luna"), Some("ultra")).is_err());
}

/// An effort the model does not list is dropped (the CLI decides); a listed one passes.
#[test]
fn codex_profile_unlisted_effort_is_dropped() {
    assert_eq!(
        profile::checked_effort(Some("gpt-6-luna"), Some("ultra")),
        None
    );
    assert_eq!(
        profile::checked_effort(Some("gpt-6-luna"), Some("max")).as_deref(),
        Some("max")
    );
    assert_eq!(profile::checked_effort(Some("gpt-6-luna"), Some(" ")), None);
    assert_eq!(
        profile::checked_effort(None, Some("high")).as_deref(),
        Some("high"),
        "no model: the CLI checks"
    );
}

/// `model/list` becomes the select table in CLI order (a new id keeps its listed ladder); the
/// cache is due for a refresh only before the first list; the dashboard select (the store's
/// table) and the job badge (`jobs::model_label`) name every model the same.
#[test]
fn codex_profile_listed_models_feed_the_select_and_the_badge_alike() {
    let store = DbStore::new(db(), "");
    assert!(store.refresh_due(), "nothing listed yet");
    let listed = vec![
        CodexModel {
            id: "gpt-7-preview".into(),
            display_name: "GPT-7 Preview".into(),
            efforts: vec!["low".into(), "high".into()],
            default_effort: Some("low".into()),
            is_default: false,
        },
        CodexModel {
            id: "gpt-6.2-sol".into(),
            display_name: "renamed by the CLI".into(),
            efforts: vec!["low".into()],
            default_effort: None,
            is_default: true,
        },
    ];
    profile::listed_specs(&listed);
    let offered: Vec<(String, String)> = listed
        .iter()
        .map(|m| (m.id.clone(), m.display_name.clone()))
        .collect();
    store.discovered(&offered);
    assert!(!store.refresh_due(), "fresh list");
    let table = store.table();
    let keys: Vec<_> = table.iter().map(|m| m.key).collect();
    assert_eq!(keys, ["gpt-7-preview", "gpt-6.2-sol"]);
    assert_eq!(table[0].efforts, ["low", "high"]);
    assert_eq!(table[1].efforts, EFFORTS, "a known id keeps its row");
    for m in &table {
        assert_eq!(bot::jobs::model_label("codex", m.key), m.label, "{}", m.key);
    }
    store.set(Some("gpt-7-preview"), Some("high")).unwrap();
    assert_eq!(store.model().as_deref(), Some("gpt-7-preview"));
    store.discovered(&[]);
    assert_eq!(store.table().len(), 2, "an empty offer keeps the cache");
}
