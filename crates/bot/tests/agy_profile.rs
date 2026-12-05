//! Tests of the agy profile store and the dashboard-select logic:
//! the Gemini (agy) profile, its SQLite row, the `--model` /
//! `--effort` flags and which dashboard selects show.

use bot::agy::profile::{
    self, DEFAULT_OPTION, Profile, ProfileError, SCHEMA, dashboard_selects, effort_choices,
    lower_effort, model_label,
};
use rusqlite::Connection;

fn db() -> Connection {
    let conn = Connection::open_in_memory().expect("in-memory db");
    conn.execute_batch(SCHEMA).expect("schema");
    conn
}

fn flags(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn no_pick_means_no_override() {
    let p = Profile::default();
    assert_eq!(p.model(), None);
    assert_eq!(p.cli_flags("", "", ""), (vec![], None));
    assert_eq!(
        p.cli_flags("", "Some Model", ""),
        (flags(&["--model", "Some Model"]), Some("Some Model".into()))
    );
}

#[test]
fn flash_effort_survives_reload_and_rides_effort_flag() {
    let conn = db();
    let mut p = profile::load(&conn);
    assert_eq!(p.set_model(Some("gemini-3.8-flash")).unwrap(), "medium");
    p.set_effort("high", None).unwrap();
    profile::save(&conn, &p).unwrap();

    let p = profile::load(&conn); // as after a restart
    assert_eq!(p.model(), Some("gemini-3.8-flash"));
    let (f, badge) = p.cli_flags("", "env-model", "");
    assert_eq!(
        f,
        flags(&["--model", "gemini-3.8-flash", "--effort", "high"])
    );
    assert_eq!(badge.as_deref(), Some("Gemini 3.8 Flash·high"));
}

#[test]
fn argon_sends_no_effort() {
    let mut p = Profile::default();
    p.set_model(Some("Gemini 4 Argon")).unwrap();
    let (f, badge) = p.cli_flags("", "", "");
    assert_eq!(f, flags(&["--model", "Gemini 4 Argon"]));
    assert_eq!(badge.as_deref(), Some("Gemini 4 Argon (Ultra)"));
    assert_eq!(
        p.set_effort("high", None),
        Err(ProfileError::BadEffort {
            effort: "high".into(),
            model: Some("Gemini 4 Argon".into())
        })
    );
}

#[test]
fn thread_model_wins_over_dashboard() {
    let mut p = Profile::default();
    p.set_model(Some("gemini-3.8-flash")).unwrap();
    // A suffixed/custom `!model` id gets no --effort: agy rejects the pair.
    assert_eq!(
        p.cli_flags("gemini-3.8-flash-low", "", ""),
        (
            flags(&["--model", "gemini-3.8-flash-low"]),
            Some("gemini-3.8-flash-low".into())
        )
    );
}

#[test]
fn reset_to_default_and_bad_row() {
    let conn = db();
    let mut p = Profile::default();
    p.set_model(Some("gemini-3.8-flash")).unwrap();
    p.set_model(None).unwrap();
    assert_eq!(p.model(), None);
    profile::save(&conn, &p).unwrap();

    conn.execute(
        "UPDATE agy_profile SET body = ?1 WHERE id = 1",
        [r#"{"model": "gone", "efforts": {"gemini-3.8-flash": "xhigh"}}"#],
    )
    .unwrap();
    let p = profile::load(&conn);
    assert_eq!(p.model(), None);
    assert_eq!(p.effort(Some("gemini-3.8-flash")), "medium");

    conn.execute("UPDATE agy_profile SET body = 'not json' WHERE id = 1", [])
        .unwrap();
    assert_eq!(profile::load(&conn), Profile::default());
}

#[test]
fn stored_body_round_trips_as_json() {
    let mut p = Profile::default();
    p.set_model(Some("gemini-3.8-flash")).unwrap();
    p.set_effort("low", None).unwrap();
    let body = p.to_json();
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["model"], "gemini-3.8-flash");
    assert_eq!(v["efforts"]["gemini-3.8-flash"], "low");
    assert_eq!(Profile::from_json(&body), p);
}

#[test]
fn unknown_model_rejected() {
    let mut p = Profile::default();
    let err = p.set_model(Some("gemini-9")).unwrap_err();
    assert_eq!(err, ProfileError::UnknownModel("gemini-9".into()));
    assert_eq!(err.to_string(), "unknown Gemini model: 'gemini-9'");
    assert_eq!(p.model(), None);
}

#[test]
fn lower_effort_steps_down_the_ladder() {
    let flash = Some("gemini-3.8-flash");
    assert_eq!(lower_effort(flash, "high"), Some("medium"));
    assert_eq!(lower_effort(flash, "medium"), Some("low"));
    assert_eq!(lower_effort(flash, "low"), None);
    assert_eq!(lower_effort(Some("Gemini 4 Argon"), ""), None);
    assert_eq!(lower_effort(flash, "bogus"), None);
}

#[test]
fn thread_effort_wins_over_dashboard_effort() {
    let mut p = Profile::default();
    p.set_model(Some("gemini-3.8-flash")).unwrap();
    p.set_effort("medium", None).unwrap();
    let (f, badge) = p.cli_flags("gemini-3.8-flash", "", "low");
    assert_eq!(
        f,
        flags(&["--model", "gemini-3.8-flash", "--effort", "low"])
    );
    assert_eq!(badge.as_deref(), Some("Gemini 3.8 Flash·low"));
    // Off the model's ladder (Claude-only xhigh, or a model without one): ignored.
    assert_eq!(
        p.cli_flags("gemini-3.8-flash", "", "xhigh")
            .0
            .last()
            .unwrap(),
        "medium"
    );
    assert_eq!(
        p.cli_flags("Gemini 4 Argon", "", "low").0,
        flags(&["--model", "Gemini 4 Argon"])
    );
}

#[test]
fn labels_ladders_and_summary() {
    assert_eq!(model_label(None), "ค่า default (config)");
    assert_eq!(model_label(Some("custom-id")), "custom-id");
    assert_eq!(
        effort_choices(Some("gemini-3.8-flash")),
        ["low", "medium", "high"]
    );
    assert!(effort_choices(Some("Gemini 4 Argon")).is_empty());
    assert!(effort_choices(None).is_empty());

    let mut p = Profile::default();
    assert_eq!(p.summary(), "`ค่า default (config)`");
    p.set_model(Some("gemini-3.8-flash")).unwrap();
    assert_eq!(p.summary(), "`Gemini 3.8 Flash` · effort `medium`");
    p.set_model(Some("Gemini 4 Argon")).unwrap();
    assert_eq!(p.summary(), "`Gemini 4 Argon (Ultra)`");
}

// --- dashboard selects (logic parts) ---

#[test]
fn dashboard_no_pick_shows_model_dropdown_only() {
    let s = dashboard_selects(&Profile::default());
    assert_eq!(s.model_default, DEFAULT_OPTION);
    assert!(s.effort.is_none());
    assert_eq!(
        s.model_placeholder,
        "♊ Gemini Model (ปัจจุบัน: ค่า default (config))"
    );
}

#[test]
fn dashboard_flash_shows_its_effort_ladder() {
    let mut p = Profile::default();
    p.set_model(Some("gemini-3.8-flash")).unwrap();
    p.set_effort("high", None).unwrap();
    let s = dashboard_selects(&p);
    assert_eq!(s.model_default, "gemini-3.8-flash");
    let effort = s.effort.expect("effort select");
    assert_eq!(effort.model, "gemini-3.8-flash");
    assert_eq!(effort.choices, ["low", "medium", "high"]);
    assert_eq!(effort.default, "high");
    assert_eq!(
        effort.placeholder,
        "🎚️ Gemini Effort (Gemini 3.8 Flash: high)"
    );
}

#[test]
fn dashboard_argon_has_no_effort_dropdown() {
    let mut p = Profile::default();
    p.set_model(Some("Gemini 4 Argon")).unwrap();
    assert!(dashboard_selects(&p).effort.is_none());
}

/// The CLI's list becomes the select table in CLI order, and the dashboard select (the store's
/// table) and the job badge (`jobs::model_label`) name every model the same.
#[test]
fn discovered_models_feed_the_select_and_the_badge_alike() {
    use bot::model_resolve::ModelStore;
    let store = profile::DbStore::new(db());
    let offered: Vec<(String, String)> = [
        ("gemini-7-discovered", "Gemini 7 Discovered"),
        ("gemini-3.8-flash", "Flash (CLI name)"),
    ]
    .map(|(a, b)| (a.to_owned(), b.to_owned()))
    .into();
    store.discovered(&offered);
    let table = store.table();
    let keys: Vec<_> = table.iter().map(|m| m.key).collect();
    assert_eq!(keys, ["gemini-7-discovered", "gemini-3.8-flash"]);
    for m in &table {
        assert_eq!(
            bot::jobs::model_label("agy", m.key),
            m.label,
            "select and badge disagree on {}",
            m.key
        );
    }
    assert_eq!(
        table[1].efforts,
        profile::MODELS[0].efforts,
        "known id keeps its ladder"
    );
    store.set(Some("gemini-7-discovered"), None).unwrap();
    assert_eq!(store.model().as_deref(), Some("gemini-7-discovered"));
    store.discovered(&[]);
    assert_eq!(store.table().len(), 2, "an empty offer keeps the cache");
}

#[test]
fn db_store_is_the_gemini_model_store() {
    use bot::model_resolve::ModelStore;
    let store = profile::DbStore::new(db());
    assert_eq!(store.table().len(), profile::MODELS.len());
    assert_eq!(store.model(), None);
    let m = profile::MODELS[0];
    let effort = m.efforts.last().copied();
    store.set(Some(m.id), effort).unwrap();
    assert_eq!(store.model().as_deref(), Some(m.id));
    assert_eq!(store.effort(m.id).as_deref(), effort);
    assert!(store.set(Some("no-such-model"), None).is_err());
    store.set(None, None).unwrap();
    assert_eq!(store.model(), None);
}
