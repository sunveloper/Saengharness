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
    assert_eq!(p.set_model(Some("gemini-4-carbon")).unwrap(), "medium");
    p.set_effort("high", None).unwrap();
    profile::save(&conn, &p).unwrap();

    let p = profile::load(&conn); // as after a restart
    assert_eq!(p.model(), Some("gemini-4-carbon"));
    let (f, badge) = p.cli_flags("", "env-model", "");
    assert_eq!(
        f,
        flags(&["--model", "gemini-4-carbon", "--effort", "high"])
    );
    assert_eq!(badge.as_deref(), Some("Gemini 4 Carbon·high"));
}

/// A model without a ladder: registered the way a CLI list registers one (no fallback has one).
const NO_LADDER: &str = "gemini-pro-orchestrator";
fn no_ladder() -> &'static str {
    profile::discovered_specs(&[(NO_LADDER.into(), "Orchestrator (Carbon)".into())]);
    NO_LADDER
}

#[test]
fn models_fallback_is_the_offered_gemini_list() {
    let ids: Vec<_> = profile::MODELS.iter().map(|m| m.id).collect();
    assert_eq!(
        ids,
        ["gemini-4-neon", "gemini-4-carbon", "gemini-4-hydrogen"]
    );
    assert_eq!(
        effort_choices(Some("gemini-4-neon")),
        ["low", "medium", "high", "xhigh"]
    );
}

/// A profile stored before the list changed names a dropped id: it loads as no override
/// (WARN `agy: profile model dropped`), keeps no effort for it, and the id no longer validates.
#[test]
fn stored_dropped_model_falls_back_to_default() {
    let conn = db();
    profile::save(&conn, &Profile::default()).unwrap();
    for dropped in ["gemini-3.8-flash", "Gemini 4 Argon", "gemini-4-argon"] {
        let body = format!(r#"{{"model": "{dropped}", "efforts": {{"{dropped}": "high"}}}}"#);
        conn.execute("UPDATE agy_profile SET body = ?1 WHERE id = 1", [&body])
            .unwrap();
        let p = profile::load(&conn);
        assert_eq!(p.model(), None, "{dropped}");
        assert_eq!(p.effort(Some(dropped)), "", "{dropped}");
        assert_eq!(p, Profile::default());
    }
    // A thread pin on a dropped id still runs: passed through, no effort, badge = the id.
    assert_eq!(
        Profile::default().cli_flags("gemini-3.8-flash", "", "high"),
        (
            flags(&["--model", "gemini-3.8-flash"]),
            Some("gemini-3.8-flash".into())
        )
    );
}

#[test]
fn model_without_ladder_sends_no_effort() {
    let m = no_ladder();
    let mut p = Profile::default();
    p.set_model(Some(m)).unwrap();
    let (f, badge) = p.cli_flags("", "", "");
    assert_eq!(f, flags(&["--model", m]));
    assert_eq!(badge.as_deref(), Some("Orchestrator (Carbon)"));
    assert_eq!(
        p.set_effort("high", None),
        Err(ProfileError::BadEffort {
            effort: "high".into(),
            model: Some(m.into())
        })
    );
}

#[test]
fn thread_model_wins_over_dashboard() {
    let mut p = Profile::default();
    p.set_model(Some("gemini-4-carbon")).unwrap();
    // A suffixed/custom `!model` id gets no --effort: agy rejects the pair.
    assert_eq!(
        p.cli_flags("gemini-4-carbon-low", "", ""),
        (
            flags(&["--model", "gemini-4-carbon-low"]),
            Some("gemini-4-carbon-low".into())
        )
    );
}

#[test]
fn reset_to_default_and_bad_row() {
    let conn = db();
    let mut p = Profile::default();
    p.set_model(Some("gemini-4-carbon")).unwrap();
    p.set_model(None).unwrap();
    assert_eq!(p.model(), None);
    profile::save(&conn, &p).unwrap();

    conn.execute(
        "UPDATE agy_profile SET body = ?1 WHERE id = 1",
        [r#"{"model": "gone", "efforts": {"gemini-4-carbon": "xhigh"}}"#],
    )
    .unwrap();
    let p = profile::load(&conn);
    assert_eq!(p.model(), None);
    assert_eq!(p.effort(Some("gemini-4-carbon")), "medium");

    conn.execute("UPDATE agy_profile SET body = 'not json' WHERE id = 1", [])
        .unwrap();
    assert_eq!(profile::load(&conn), Profile::default());
}

#[test]
fn stored_body_round_trips_as_json() {
    let mut p = Profile::default();
    p.set_model(Some("gemini-4-carbon")).unwrap();
    p.set_effort("low", None).unwrap();
    let body = p.to_json();
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["model"], "gemini-4-carbon");
    assert_eq!(v["efforts"]["gemini-4-carbon"], "low");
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
    let flash = Some("gemini-4-carbon");
    assert_eq!(lower_effort(flash, "high"), Some("medium"));
    assert_eq!(lower_effort(flash, "medium"), Some("low"));
    assert_eq!(lower_effort(flash, "low"), None);
    assert_eq!(lower_effort(Some(no_ladder()), ""), None);
    assert_eq!(lower_effort(flash, "bogus"), None);
}

#[test]
fn thread_effort_wins_over_dashboard_effort() {
    let mut p = Profile::default();
    p.set_model(Some("gemini-4-carbon")).unwrap();
    p.set_effort("medium", None).unwrap();
    let (f, badge) = p.cli_flags("gemini-4-carbon", "", "low");
    assert_eq!(f, flags(&["--model", "gemini-4-carbon", "--effort", "low"]));
    assert_eq!(badge.as_deref(), Some("Gemini 4 Carbon·low"));
    // Off the model's ladder (Claude-only xhigh, or a model without one): ignored.
    assert_eq!(
        p.cli_flags("gemini-4-carbon", "", "xhigh")
            .0
            .last()
            .unwrap(),
        "medium"
    );
    assert_eq!(
        p.cli_flags(no_ladder(), "", "low").0,
        flags(&["--model", NO_LADDER])
    );
}

#[test]
fn labels_ladders_and_summary() {
    assert_eq!(model_label(None), "ค่า default (config)");
    assert_eq!(model_label(Some("custom-id")), "custom-id");
    assert_eq!(
        effort_choices(Some("gemini-4-carbon")),
        ["low", "medium", "high"]
    );
    assert!(effort_choices(Some(no_ladder())).is_empty());
    assert!(effort_choices(None).is_empty());

    let mut p = Profile::default();
    assert_eq!(p.summary(), "`ค่า default (config)`");
    p.set_model(Some("gemini-4-carbon")).unwrap();
    assert_eq!(p.summary(), "`Gemini 4 Carbon` · effort `medium`");
    p.set_model(Some(no_ladder())).unwrap();
    assert_eq!(p.summary(), "`Orchestrator (Carbon)`");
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
    p.set_model(Some("gemini-4-carbon")).unwrap();
    p.set_effort("high", None).unwrap();
    let s = dashboard_selects(&p);
    assert_eq!(s.model_default, "gemini-4-carbon");
    let effort = s.effort.expect("effort select");
    assert_eq!(effort.model, "gemini-4-carbon");
    assert_eq!(effort.choices, ["low", "medium", "high"]);
    assert_eq!(effort.default, "high");
    assert_eq!(
        effort.placeholder,
        "🎚️ Gemini Effort (Gemini 4 Carbon: high)"
    );
}

#[test]
fn dashboard_model_without_ladder_has_no_effort_dropdown() {
    let mut p = Profile::default();
    p.set_model(Some(no_ladder())).unwrap();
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
        ("gemini-4-carbon", "Flash (CLI name)"),
    ]
    .map(|(a, b)| (a.to_owned(), b.to_owned()))
    .into();
    store.discovered(&offered);
    let table = store.table();
    let keys: Vec<_> = table.iter().map(|m| m.key).collect();
    assert_eq!(keys, ["gemini-7-discovered", "gemini-4-carbon"]);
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
        profile::MODELS[1].efforts,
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
