//! Claude profile store, and the profile half of the profile accounts cases (the two dashboard
//! renderers are the dashboard's).
//! Accounts come from a fake `AccountSource` (M3.5 implements the real one).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use bot::claude::profile::{
    AccountSource, BootDefaults, CLAUDE_EFFORTS, CLAUDE_MODEL_CHOICES, DEFAULT_CLAUDE_MODEL,
    EFFORT_LABELS, PROFILE_FILE, ProfileStore, account_key, claude_effort_choices,
};
use serde_json::Value;

#[derive(Default)]
pub struct FakeAccounts {
    pub effective: Mutex<String>,
    pub default: String,
    pub plans: Mutex<HashMap<String, String>>,
}

impl AccountSource for FakeAccounts {
    fn effective_dir(&self) -> String {
        self.effective.lock().unwrap().clone()
    }
    fn default_dir(&self) -> String {
        self.default.clone()
    }
    fn plan_of(&self, dir: &str) -> String {
        self.plans
            .lock()
            .unwrap()
            .get(&account_key(dir))
            .cloned()
            .unwrap_or_default()
    }
    fn thread_dir(&self, _channel_id: u64) -> String {
        self.effective_dir()
    }
    fn thread_pin(&self, _channel_id: u64) -> Option<String> {
        None
    }
}

fn boot() -> BootDefaults {
    BootDefaults {
        model: "sonnet".into(),
        effort: "medium".into(),
    }
}

/// `~/.claude` = max plan, `c2` = team plan; effective = d1.
fn two(root: &Path) -> (Arc<FakeAccounts>, String, String) {
    let d1 = root.join("home").join(".claude").display().to_string();
    let d2 = root.join("c2").display().to_string();
    let plans = HashMap::from([
        (account_key(&d1), "max".to_string()),
        (account_key(&d2), "team".to_string()),
    ]);
    let accounts = Arc::new(FakeAccounts {
        effective: Mutex::new(d1.clone()),
        default: d1.clone(),
        plans: Mutex::new(plans),
    });
    (accounts, d1, d2)
}

fn store(root: &Path) -> (ProfileStore, Arc<FakeAccounts>, String, String) {
    let (accounts, d1, d2) = two(root);
    let sessions = root.join("sessions");
    (
        ProfileStore::new(&sessions, boot(), accounts.clone()),
        accounts,
        d1,
        d2,
    )
}

// ── profile ────────────────────────────────────────────────────────────

#[test]
fn haiku_takes_xhigh_and_keeps_it_after_reload() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, ..) = store(tmp.path());
    assert_eq!(p.set_claude_model("haiku", None).unwrap(), "medium");
    p.set_claude_effort("xhigh", None, None).unwrap();
    p.reload();
    assert_eq!(p.get_claude_model(None), "haiku");
    assert_eq!(p.get_claude_effort(None, None), "xhigh");
}

#[test]
fn sonnet_takes_xhigh() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, ..) = store(tmp.path());
    p.set_claude_effort("xhigh", Some("sonnet"), None).unwrap();
    assert_eq!(p.get_claude_effort(Some("sonnet"), None), "xhigh");
}

#[test]
fn unknown_effort_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, ..) = store(tmp.path());
    let err = p
        .set_claude_effort("ultra", Some("sonnet"), None)
        .unwrap_err();
    assert_eq!(err, "effort 'ultra' is not valid for sonnet");
    assert!(p.set_claude_effort("low", Some("gpt"), None).is_err());
}

#[test]
fn saved_opus_1m_pick_loads_as_opus() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, ..) = store(tmp.path());
    std::fs::create_dir_all(tmp.path().join("sessions")).unwrap();
    std::fs::write(
        tmp.path().join("sessions").join(PROFILE_FILE),
        r#"{"model": "opus[1m]", "efforts": {"opus[1m]": "xhigh"}}"#,
    )
    .unwrap();
    assert_eq!(p.get_claude_model(None), "opus");
    assert_eq!(p.get_claude_effort(None, None), "xhigh");
}

#[test]
fn every_model_takes_max_on_every_ladder() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, ..) = store(tmp.path());
    for spec in &CLAUDE_MODEL_CHOICES {
        assert!(
            claude_effort_choices(spec.key).contains(&"max"),
            "{}",
            spec.key
        );
        p.set_claude_effort("max", Some(spec.key), None).unwrap();
        assert_eq!(p.get_claude_effort(Some(spec.key), None), "max");
    }
    assert!(EFFORT_LABELS.iter().any(|(e, ..)| *e == "max"));
    assert!(CLAUDE_EFFORTS.contains(&"max"));
}

// ── profile accounts ───────────────────────────────────────────────────

#[test]
fn legacy_single_profile_loads_as_account_one() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, _, d1, d2) = store(tmp.path());
    std::fs::create_dir_all(tmp.path().join("sessions")).unwrap();
    std::fs::write(
        tmp.path().join("sessions").join(PROFILE_FILE),
        r#"{"model": "opus", "efforts": {"opus": "xhigh"}}"#,
    )
    .unwrap();
    assert_eq!(p.get_claude_model(Some(&d1)), "opus");
    assert_eq!(p.get_claude_effort(Some("opus"), Some(&d1)), "xhigh");
    assert_eq!(p.get_claude_model(Some(&d2)), boot().model);
}

#[test]
fn profiles_are_separate_per_account_and_persist() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, _, d1, d2) = store(tmp.path());
    p.set_claude_model("opus", Some(&d1)).unwrap();
    p.set_claude_effort("xhigh", Some("opus"), Some(&d1))
        .unwrap();
    p.set_claude_model("haiku", Some(&d2)).unwrap();
    p.reload();
    assert_eq!(p.get_claude_model(Some(&d1)), "opus");
    assert_eq!(p.get_claude_effort(Some("opus"), Some(&d1)), "xhigh");
    assert_eq!(p.get_claude_model(Some(&d2)), "haiku");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(p.path()).unwrap()).unwrap();
    assert_eq!(saved["accounts"].as_object().unwrap().len(), 2);
}

#[test]
fn default_account_is_the_one_new_threads_get() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, accounts, d1, d2) = store(tmp.path());
    p.set_claude_model("opus", Some(&d1)).unwrap();
    p.set_claude_model("haiku", Some(&d2)).unwrap();
    assert_eq!(p.get_claude_model(None), "opus");
    *accounts.effective.lock().unwrap() = d2;
    assert_eq!(p.get_claude_model(None), "haiku");
    assert_eq!(
        p.claude_profile_summary(None),
        "`Haiku 5.5` · effort `medium`"
    );
}

#[test]
fn allowed_models_follow_the_plan() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, _, d1, d2) = store(tmp.path());
    let all: Vec<&str> = CLAUDE_MODEL_CHOICES.iter().map(|s| s.key).collect();
    assert_eq!(p.allowed_models(Some(&d1)), all);
    let team = p.allowed_models(Some(&d2));
    assert!(!team.contains(&"fable") && team.contains(&"opus"));
}

#[test]
fn fable_cannot_be_set_on_a_team_account_and_a_stored_fable_falls_back() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, accounts, d1, d2) = store(tmp.path());
    let err = p.set_claude_model("fable", Some(&d2)).unwrap_err();
    assert_eq!(err, "fable needs plan 'max' — this account cannot run it");
    p.set_claude_model("fable", Some(&d1)).unwrap();
    assert_eq!(p.get_claude_model(Some(&d1)), "fable");
    // the plan changed under a stored pick
    accounts
        .plans
        .lock()
        .unwrap()
        .insert(account_key(&d1), "team".into());
    assert_eq!(p.get_claude_model(Some(&d1)), "opus");
    assert_eq!(p.stored_model(Some(&d1)), "fable");
    assert_eq!(
        p.get_claude_effort(None, Some(&d1)),
        p.get_claude_effort(Some("opus"), Some(&d1))
    );
}

// ── Rust-side extras ───────────────────────────────────────────────────

#[test]
fn empty_boot_model_means_no_model_flag_and_unlisted_model_keeps_boot_effort() {
    let tmp = tempfile::tempdir().unwrap();
    let (accounts, ..) = two(tmp.path());
    let p = ProfileStore::new(
        tmp.path(),
        BootDefaults {
            model: String::new(),
            effort: "HIGH".into(),
        },
        accounts,
    );
    assert_eq!(p.get_claude_model(None), "");
    assert_eq!(p.get_claude_effort(Some("sonnet"), None), "high");
    assert_eq!(p.get_claude_effort(Some("custom-model"), None), "HIGH");
    assert_eq!(
        p.claude_profile_summary(None),
        "`(ค่า default ของ CLI)` · effort `HIGH`"
    );
}

#[test]
fn corrupt_file_reads_as_boot_defaults() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, ..) = store(tmp.path());
    std::fs::create_dir_all(tmp.path().join("sessions")).unwrap();
    std::fs::write(p.path(), "{not json").unwrap();
    assert_eq!(p.get_claude_model(None), "sonnet");
    assert_eq!(p.get_claude_effort(None, None), "medium");
}

#[test]
fn account_key_folds_dots_and_case() {
    let a = account_key("C:/Users/X/./.claude/sub/..");
    let b = account_key("C:\\Users\\X\\.claude");
    if cfg!(windows) {
        assert_eq!(a, b.to_lowercase());
        assert_eq!(a, "c:\\users\\x\\.claude");
    } else {
        assert_eq!(account_key("/home/x/./.claude/sub/.."), "/home/x/.claude");
    }
}

/// Owner, 2026-10-24: a new thread defaults to opus / medium; `""` (the shipped config) is unset.
#[test]
fn boot_defaults_are_opus_medium_unless_set() {
    let load = |pairs: &[(&str, &str)]| {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let settings = common::config::load(&dir.path().join("config.toml"), move |key: &str| {
            map.get(key).cloned()
        })
        .unwrap();
        BootDefaults::from_settings(&settings)
    };
    for pairs in [&[][..], &[("CLAUDE_MODEL", ""), ("CLAUDE_EFFORT", "")][..]] {
        let boot = load(pairs);
        assert_eq!(
            (boot.model.as_str(), boot.effort.as_str()),
            ("opus", "medium"),
            "{pairs:?}"
        );
    }
    assert_eq!(load(&[("CLAUDE_MODEL", "sonnet")]).model, "sonnet");
    assert_eq!(DEFAULT_CLAUDE_MODEL, "opus");
}
