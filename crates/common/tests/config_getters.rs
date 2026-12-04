//! Typed getters: bool, int and float parsing.

use std::collections::HashMap;

use common::config::keys::{self, BoolKey, FloatKey, IntKey, ListKey, StrKey};
use common::config::{self, Settings};

fn settings(pairs: &[(&str, &str)]) -> Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    config::load(&dir.path().join("config.toml"), move |key: &str| {
        map.get(key).cloned()
    })
    .unwrap()
}

#[test]
fn bool_falsy_set_and_default() {
    let s = settings(&[
        ("F0", "0"),
        ("F1", "false"),
        ("F2", " NO "),
        ("F3", "Off"),
        ("F4", ""),
        ("F5", "  "),
        ("T0", "1"),
        ("T1", "true"),
        ("T2", "yes"),
        ("T3", "anything"),
    ]);
    for key in ["F0", "F1", "F2", "F3", "F4", "F5"] {
        assert!(!s.bool(BoolKey::new(key, true)), "{key}");
    }
    for key in ["T0", "T1", "T2", "T3"] {
        assert!(s.bool(BoolKey::new(key, false)), "{key}");
    }
    assert!(s.bool(BoolKey::new("UNSET", true)));
    assert!(!s.bool(BoolKey::new("UNSET", false)));
}

#[test]
fn int_clamps_and_bad_value_is_default_unclamped() {
    let s = settings(&[
        ("BIG", "9"),
        ("SMALL", "-9"),
        ("PADDED", " 2 "),
        ("PLUS", "+2"),
        ("EMPTY", ""),
        ("BAD", "x"),
        ("FLOAT", "1.5"),
    ]);
    let int = |key, default| s.int(IntKey::new(key, default), 1, 3);
    assert_eq!(int("BIG", 2), 3);
    assert_eq!(int("SMALL", 2), 1);
    assert_eq!(int("PADDED", 1), 2);
    assert_eq!(int("PLUS", 1), 2);
    // `int(raw or default)`: empty or unset falls back to the default, still clamped.
    assert_eq!(int("EMPTY", 10), 3);
    assert_eq!(int("UNSET", 10), 3);
    // A bad value returns the default as given, unclamped.
    assert_eq!(int("BAD", 10), 10);
    assert_eq!(int("FLOAT", 10), 10);
}

#[test]
fn float_floors_and_bad_value_is_default_unfloored() {
    let s = settings(&[
        ("LOW", "-1"),
        ("OK", " 2.5 "),
        ("INT", "3"),
        ("EXP", "1e3"),
        ("INF", "inf"),
        ("NAN", "nan"),
        ("EMPTY", ""),
        ("BAD", "x"),
    ]);
    let float = |key, default| s.float(FloatKey::new(key, default), 0.5);
    assert_eq!(float("LOW", 1.0), 0.5);
    assert_eq!(float("OK", 1.0), 2.5);
    assert_eq!(float("INT", 1.0), 3.0);
    assert_eq!(float("EXP", 1.0), 1000.0);
    assert_eq!(float("INF", 1.0), f64::INFINITY);
    // `max(minimum, nan)` keeps the minimum.
    assert_eq!(float("NAN", 1.0), 0.5);
    assert_eq!(float("EMPTY", 0.1), 0.5);
    assert_eq!(float("UNSET", 0.1), 0.5);
    assert_eq!(float("BAD", 0.1), 0.1);
}

#[test]
fn list_splits_trims_and_drops_empties() {
    let s = settings(&[("ITEMS", " a, b,,c ,"), ("EMPTY", ""), ("BLANK", " , ")]);
    let list = |key, default| s.list(ListKey::new(key, default));
    assert_eq!(list("ITEMS", &["d"]), ["a", "b", "c"]);
    assert!(list("EMPTY", &["d"]).is_empty());
    assert!(list("BLANK", &["d"]).is_empty());
    assert_eq!(list("UNSET", &["d", "e"]), ["d", "e"]);
}

#[test]
fn str_present_but_empty_stays_empty() {
    let s = settings(&[("EMPTY", ""), ("SET", "v")]);
    let str = |key| s.str(StrKey::new(key, "d"));
    assert_eq!(str("EMPTY"), "");
    assert_eq!(str("SET"), "v");
    assert_eq!(str("UNSET"), "d");
}

/// Generated keys carry the example's value and TOML type as the default (`build.rs`).
#[test]
fn example_keys_carry_typed_defaults() {
    let s = settings(&[]);
    assert_eq!(s.int(keys::CLAUDE_MAIN_WEEKLY_MAX_PCT, 0, 100), 90);
    assert!(s.bool(keys::LIVE_CLI_PROGRESS));
    assert_eq!(
        s.float(keys::SAENGHARNESS_EVAL_TARGET_TIMEOUT_S, 60.0),
        10_800.0
    );
    assert_eq!(s.str(keys::CLAUDE_MODEL), "opus");
    assert!(!s.bool(keys::AUTO_FOLLOWUP));
    assert_eq!(
        keys::CLAUDE_MAIN_WEEKLY_MAX_PCT.name,
        "CLAUDE_MAIN_WEEKLY_MAX_PCT"
    );
}

/// `Key::name` and `Display` give the setting name for every key kind, generated or `new`.
#[test]
fn every_key_kind_names_itself_through_trait_and_display() {
    use common::config::keys::Key;
    fn name_of(k: impl Key) -> &'static str {
        k.name()
    }
    assert_eq!(name_of(StrKey::new("S", "d")), "S");
    assert_eq!(name_of(BoolKey::new("B", true)), "B");
    assert_eq!(name_of(IntKey::new("I", 1)), "I");
    assert_eq!(name_of(FloatKey::new("F", 0.5)), "F");
    assert_eq!(name_of(ListKey::new("L", &["x"])), "L");
    assert_eq!(StrKey::new("S", "d").to_string(), "S");
    assert_eq!(BoolKey::new("B", true).to_string(), "B");
    assert_eq!(IntKey::new("I", 1).to_string(), "I");
    assert_eq!(FloatKey::new("F", 0.5).to_string(), "F");
    assert_eq!(ListKey::new("L", &["x"]).to_string(), "L");
    // A generated key shows its name in messages, and equal keys compare equal.
    assert_eq!(
        format!("{}", keys::CLAUDE_MAIN_WEEKLY_MAX_PCT),
        "CLAUDE_MAIN_WEEKLY_MAX_PCT"
    );
    assert_eq!(name_of(keys::CLAUDE_MODEL), "CLAUDE_MODEL");
    assert_eq!(IntKey::new("I", 1), IntKey::new("I", 1));
    assert_ne!(IntKey::new("I", 1), IntKey::new("I", 2));
    assert_ne!(ListKey::new("L", &["x"]), ListKey::new("L", &["y"]));
}

/// D1/D3 (docs/config.md): `[orchestrator]` merge keys ship with their defaults.
#[test]
fn the_orchestrator_merge_key_defaults_to_ask() {
    let s = settings(&[]);
    assert_eq!(s.str(keys::ORCHESTRATOR_MERGE_MAIN), "ask");
}

/// D1 (docs/designs/main-only-repos.md): `[orchestrator] main_only_repos` ships empty; a set list
/// is csv with items trimmed and empty items dropped.
#[test]
fn the_main_only_repos_key_defaults_empty() {
    assert!(
        settings(&[])
            .list(keys::ORCHESTRATOR_MAIN_ONLY_REPOS)
            .is_empty()
    );
    let s = settings(&[(
        "ORCHESTRATOR_MAIN_ONLY_REPOS",
        " C:/work/repo , github.com/acme/app ,",
    )]);
    assert_eq!(
        s.list(keys::ORCHESTRATOR_MAIN_ONLY_REPOS),
        ["C:/work/repo", "github.com/acme/app"]
    );
}

/// Triage item 21: the result digest ships on.
#[test]
fn the_result_digest_key_defaults_on() {
    assert!(settings(&[]).bool(keys::ORCHESTRATOR_RESULT_DIGEST));
}
