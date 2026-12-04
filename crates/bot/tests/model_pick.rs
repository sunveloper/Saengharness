//! Model picker cases, plus the picker half of the Claude profile accounts (Fable follows the effective account's plan; `is_offered`
//! stays table-wide).

use crate::models_fake;

use bot::claude::profile::{CLAUDE_MODEL_CHOICES, account_key, claude_effort_choices};
use bot::model_pick::{
    DEFAULT_VALUE, apply_to_thread, choice_label, default_label, effort_options, has_model_choices,
    is_offered, model_choices, model_options, parse_choice, select_options,
};
use bot::model_resolve::ThreadStore;
use models_fake::{AGY_LADDER, blank};

fn values(e: &models_fake::Env, backend: &str) -> Vec<String> {
    model_choices(&e.models, backend)
        .into_iter()
        .map(|c| c.value)
        .collect()
}

#[test]
fn claude_gets_one_entry_per_model_and_effort() {
    let e = blank();
    let expected: Vec<String> = CLAUDE_MODEL_CHOICES
        .iter()
        .flat_map(|s| {
            claude_effort_choices(s.key)
                .iter()
                .map(move |eff| format!("{}|{eff}", s.key))
        })
        .collect();
    assert_eq!(values(&e, "claude"), expected);
}

#[test]
fn agy_effort_only_for_a_model_with_a_ladder() {
    let e = blank();
    let v = values(&e, "agy");
    assert!(v.contains(&"gemini-3.8-flash|high".to_string()));
    assert!(v.contains(&"Gemini 4 Argon|".to_string()));
    assert!(
        !v.iter()
            .any(|x| x.starts_with("Gemini 4 Argon|") && x != "Gemini 4 Argon|")
    );
    assert_eq!(v.len(), AGY_LADDER.len() + 1);
}

#[test]
fn other_backends_get_no_select() {
    let e = blank();
    // M10.4e: harness picks a profile (its own select), never a model from a table.
    for backend in ["codex", "cursor", "copilot", "anvil", "openai"] {
        assert!(model_choices(&e.models, backend).is_empty(), "{backend}");
        assert!(!has_model_choices(&e.models, backend), "{backend}");
        assert!(
            select_options(&e.models, backend, None, None).is_empty(),
            "{backend}"
        );
    }
}

#[test]
fn select_options_lead_with_default_and_mark_current() {
    let e = blank();
    let options = select_options(&e.models, "claude", Some("opus"), Some("high"));
    assert_eq!(options[0].value, DEFAULT_VALUE);
    assert!(!options[0].default);
    let picked: Vec<_> = options.iter().filter(|o| o.default).collect();
    assert_eq!(
        picked.iter().map(|o| o.value.as_str()).collect::<Vec<_>>(),
        ["opus|high"]
    );
    assert_eq!(picked[0].label, "Opus 5.5 · high");
    assert!(options.len() <= 25);
    assert!(select_options(&e.models, "claude", None, None)[0].default);
}

#[test]
fn parse_choice_round_trips_and_rejects_foreign_values() {
    let e = blank();
    let m = &e.models;
    assert_eq!(
        parse_choice(m, "claude", "opus|xhigh").unwrap(),
        (Some("opus".into()), Some("xhigh".into()))
    );
    assert_eq!(
        parse_choice(m, "agy", "Gemini 4 Argon|").unwrap(),
        (Some("Gemini 4 Argon".into()), None)
    );
    assert_eq!(
        parse_choice(m, "claude", DEFAULT_VALUE).unwrap(),
        (None, None)
    );
    assert_eq!(
        parse_choice(m, "agy", "opus|high").unwrap_err(),
        "model choice 'opus|high' is not offered for backend 'agy'"
    );
    assert!(parse_choice(m, "codex", "opus|high").is_err());
}

#[test]
fn choice_label_reads_the_table() {
    let e = blank();
    let m = &e.models;
    assert_eq!(
        choice_label(m, "claude", Some("sonnet"), Some("low")),
        "Sonnet 5.5 · low"
    );
    assert_eq!(
        choice_label(m, "agy", Some("Gemini 4 Argon"), None),
        "Gemini 4 Argon (Ultra)"
    );
    assert_eq!(choice_label(m, "claude", None, None), default_label());
    assert_eq!(
        choice_label(m, "claude", Some("custom"), Some("hi")),
        "custom · hi"
    );
}

#[test]
fn apply_to_thread_writes_and_clears_files() {
    let e = blank();
    let t = &e.threads;
    apply_to_thread(&e.models, 42, Some("opus"), Some("high"));
    assert_eq!(t.thread_model(42).as_deref(), Some("opus"));
    assert_eq!(t.thread_effort(42).as_deref(), Some("high"));
    apply_to_thread(&e.models, 42, Some("gemini-3.8-flash"), None);
    assert_eq!(t.thread_model(42).as_deref(), Some("gemini-3.8-flash"));
    assert_eq!(t.thread_effort(42), None);
    apply_to_thread(&e.models, 42, None, None);
    assert_eq!(t.thread_model(42), None);
}

#[test]
fn is_offered_checks_the_table() {
    let e = blank();
    let m = &e.models;
    assert!(is_offered(m, "claude", Some("opus"), Some("high")));
    assert!(is_offered(m, "agy", None, None));
    assert!(!is_offered(m, "agy", Some("opus"), Some("high")));
    assert!(!is_offered(m, "claude", Some("opus"), None));
}

#[test]
fn claude_picker_follows_the_effective_accounts_plan_but_validation_stays_table_wide() {
    let e = blank();
    let fable = |e: &models_fake::Env| {
        model_choices(&e.models, "claude")
            .iter()
            .any(|c| c.model == "fable")
    };
    assert!(fable(&e));
    assert!(
        model_options(&e.models, "claude", Some("sonnet"), None)
            .iter()
            .any(|o| o.value == "fable")
    );
    e.accounts
        .plans
        .lock()
        .unwrap()
        .insert(account_key(&e.d1), "team".into());
    assert!(!fable(&e));
    assert!(
        !model_options(&e.models, "claude", Some("sonnet"), None)
            .iter()
            .any(|o| o.value == "fable")
    );
    assert!(is_offered(&e.models, "claude", Some("fable"), Some("low")));
}

#[test]
fn model_and_effort_options_mark_current_and_lead_with_default_entry() {
    let e = blank();
    let opts = model_options(
        &e.models,
        "claude",
        None,
        Some(("__default__", "default", "use the dashboard")),
    );
    assert_eq!(
        (opts[0].value.as_str(), opts[0].default),
        ("__default__", true)
    );
    assert!(opts[1..].iter().all(|o| !o.default));
    let efforts = effort_options(&e.models, "agy", Some("gemini-3.8-flash"), Some("high"));
    assert_eq!(
        efforts.iter().map(|o| o.value.as_str()).collect::<Vec<_>>(),
        AGY_LADDER
    );
    assert_eq!(
        efforts
            .iter()
            .filter(|o| o.default)
            .map(|o| o.value.as_str())
            .collect::<Vec<_>>(),
        ["high"]
    );
    assert!(effort_options(&e.models, "agy", Some("Gemini 4 Argon"), None).is_empty());
}
