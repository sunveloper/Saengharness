//! Model resolution cases. Thread files and the agy profile
//! are in-memory fakes of `ThreadStore` / `ModelStore`; claude uses the real `ProfileStore` over a
//! fake `AccountSource`; harness reads a temp profile file (M10.4e).

use crate::models_fake;

use bot::claude::profile::account_key;
use bot::model_resolve::{
    ModelStore, Pick, SOURCE_ENV, SOURCE_NONE, SOURCE_PIN, SOURCE_PLAN_FALLBACK, SOURCE_PROFILE,
    SOURCE_THREAD, ThreadStore,
};
use models_fake::{CID, blank, env};

fn pick(backend: &str, model: Option<&str>, source: &'static str) -> Pick {
    Pick {
        backend: backend.into(),
        model: model.map(Into::into),
        effort: None,
        account: None,
        source,
    }
}

// ── env default, thread override ───────────────────────────────────────

#[test]
fn thread_override_beats_env_beats_nothing() {
    let e = blank();
    assert_eq!(
        e.models.resolve("agy", CID, true, None),
        pick("agy", None, SOURCE_NONE)
    );
    let e = env("env-agy");
    let p = e.models.resolve("agy", CID, true, None);
    assert_eq!(
        (p.model.as_deref(), p.source),
        (Some("env-agy"), SOURCE_ENV)
    );
    e.threads.set_thread_model(CID, Some("thread-model"));
    let p = e.models.resolve("agy", CID, true, None);
    assert_eq!(
        (p.model.as_deref(), p.source),
        (Some("thread-model"), SOURCE_THREAD)
    );
}

#[test]
fn unknown_backend_resolves_to_the_thread_override_only() {
    let e = blank();
    assert_eq!(
        e.models.resolve("nope", CID, true, None),
        pick("nope", None, SOURCE_NONE)
    );
    e.threads.set_thread_model(CID, Some("m"));
    assert_eq!(
        e.models.resolve("nope", CID, true, None).model.as_deref(),
        Some("m")
    );
}

// ── agy ────────────────────────────────────────────────────────────────

#[test]
fn agy_thread_then_dashboard_then_env_and_effort_only_on_a_ladder() {
    // A thread pins what its first turn ran (2026-10-27), so each dashboard step is a new
    // thread; `next()` opens one, `cid()` is the current one.
    let n = std::cell::Cell::new(CID + 100);
    let cid = || n.get();
    let next = || {
        n.set(n.get() + 1);
        n.get()
    };
    let e = env("env-agy");
    assert_eq!(
        e.models.resolve("agy", cid(), true, None).model.as_deref(),
        Some("env-agy")
    );
    let model = "gemini-3.8-flash";
    e.agy.set(Some(model), None).unwrap();
    next();
    let p = e.models.resolve("agy", cid(), true, None);
    assert_eq!(
        (p.model.as_deref(), p.source),
        (Some(model), SOURCE_PROFILE)
    );
    assert_eq!(p.effort, e.agy.effort(model));
    e.threads.set_thread_effort(next(), Some("high"));
    assert_eq!(
        e.models.resolve("agy", cid(), true, None).effort.as_deref(),
        Some("high")
    );
    e.threads.raw_write(next(), "effort", "not-on-ladder");
    assert_eq!(
        e.models.resolve("agy", cid(), true, None).effort,
        e.agy.effort(model)
    );
    // a model with no ladder sends no effort even with a thread effort set
    e.agy.set(Some("Gemini 4 Argon"), None).unwrap();
    e.threads.set_thread_effort(next(), Some("high"));
    assert_eq!(e.models.resolve("agy", cid(), true, None).effort, None);
    assert!(
        !e.threads.wrote(CID + 1),
        "only the threads it resolved were written"
    );
}

/// Owner (2026-10-27, after the harness profile bug): an agy thread keeps the model and effort
/// its first turn ran; a later dashboard change reaches new threads only. A read-only resolve
/// (`pin = false`: badges, previews) never pins.
#[test]
fn agy_thread_pins_its_first_model_and_effort() {
    let e = env("env-agy");
    let first = "gemini-3.8-flash";
    e.agy.set(Some(first), None).unwrap();
    let effort = e.agy.effort(first);
    assert!(effort.is_some(), "the fake ladder has a default effort");
    let _ = e.models.resolve("agy", CID + 1, false, None);
    assert!(!e.threads.wrote(CID + 1), "read-only resolve pinned");
    let p = e.models.resolve("agy", CID, true, None);
    assert_eq!(
        (p.model.as_deref(), p.effort.clone()),
        (Some(first), effort.clone())
    );
    assert_eq!(e.threads.file(CID, "agy_model").as_deref(), Some(first));

    e.agy.set(Some("Gemini 4 Argon"), None).unwrap();
    let p = e.models.resolve("agy", CID, true, None);
    assert_eq!(
        (p.model.as_deref(), p.effort.clone(), p.source),
        (Some(first), effort, SOURCE_PIN)
    );
    // read-only renderers see the same pin
    assert_eq!(
        e.models.resolve("agy", CID, false, None).model.as_deref(),
        Some(first)
    );
    // a new thread gets the new dashboard model
    assert_eq!(
        e.models
            .resolve("agy", CID + 2, true, None)
            .model
            .as_deref(),
        Some("Gemini 4 Argon")
    );
    // `!model` in the thread still wins over the pin
    e.threads.set_thread_model(CID, Some("thread-model"));
    assert_eq!(
        e.models.resolve("agy", CID, true, None).source,
        SOURCE_THREAD
    );
}

// ── harness: the profile file ──────────────────────────────────────────

/// M10.4e: a harness backend's model is its profile's, as the turn runs it: bare `anvil` =
/// the thread's pin else the default, `harness:<n>` / an old variant key = that profile. No
/// model store, no `<backend>_model` pin, `model.txt` never read.
#[test]
fn harness_resolves_the_profile_the_turn_runs() {
    let mut e = blank();
    models_fake::with_profiles(&mut e, &["flash", "glm", "openai"], "", "flash");
    let m = &e.models;
    assert_eq!(
        m.resolve("anvil", CID, true, None),
        pick("anvil", Some("m-flash"), SOURCE_PROFILE)
    );
    assert!(!e.threads.wrote(CID), "resolve never pins a harness model");
    assert_eq!(
        m.resolve("anvil:glm", CID, true, None).model.as_deref(),
        Some("m-glm")
    );
    m.set_thread_profile(CID, Some("glm")).unwrap();
    e.threads.set_thread_model(CID, Some("ignored"));
    assert_eq!(
        m.resolve("anvil", CID, false, None),
        pick("anvil", Some("m-glm"), SOURCE_PIN)
    );
    assert_eq!(
        m.new_thread_model("anvil"),
        (Some("m-flash".to_string()), SOURCE_PROFILE),
        "a new thread ignores this thread's pin"
    );
}

#[test]
fn harness_without_a_profile_file_sends_no_model() {
    let e = blank();
    e.threads.set_thread_model(CID, Some("ignored"));
    assert_eq!(
        e.models.resolve("anvil", CID, true, None),
        pick("anvil", None, SOURCE_NONE)
    );
    assert_eq!(e.models.new_thread_model("anvil"), (None, SOURCE_NONE));
}

// ── claude ─────────────────────────────────────────────────────────────

#[test]
fn claude_profile_then_pin_then_thread_override() {
    let e = blank();
    let (m, d1) = (&e.models, Some(e.d1.as_str()));
    m.claude.set_claude_model("opus", d1).unwrap();
    m.claude
        .set_claude_effort("xhigh", Some("opus"), d1)
        .unwrap();
    let p = m.resolve("claude", CID, true, None);
    assert_eq!(
        (
            p.model.as_deref(),
            p.effort.as_deref(),
            p.account.as_deref(),
            p.source
        ),
        (Some("opus"), Some("xhigh"), d1, SOURCE_PROFILE)
    );
    assert_eq!(e.threads.file(CID, "claude_model").as_deref(), Some("opus"));
    m.claude.set_claude_model("haiku", d1).unwrap();
    let p = m.resolve("claude", CID, true, None);
    assert_eq!((p.model.as_deref(), p.source), (Some("opus"), SOURCE_PIN));
    e.threads.set_thread_model(CID, Some("sonnet"));
    e.threads.set_thread_effort(CID, Some("low"));
    let p = m.resolve("claude", CID, true, None);
    assert_eq!(
        (p.model.as_deref(), p.effort.as_deref(), p.source),
        (Some("sonnet"), Some("low"), SOURCE_THREAD)
    );
}

#[test]
fn claude_read_only_resolve_never_pins() {
    let e = blank();
    e.models
        .claude
        .set_claude_model("opus", Some(&e.d1))
        .unwrap();
    let p = e.models.resolve("claude", CID, false, None);
    assert_eq!(
        (p.model.as_deref(), p.source),
        (Some("opus"), SOURCE_PROFILE)
    );
    assert!(!e.threads.wrote(CID));
}

#[test]
fn claude_plan_fallback_is_reported() {
    let e = blank();
    e.models
        .claude
        .set_claude_model("fable", Some(&e.d1))
        .unwrap();
    e.accounts
        .plans
        .lock()
        .unwrap()
        .insert(account_key(&e.d1), "team".into());
    let p = e.models.resolve("claude", CID, false, None);
    assert_eq!(
        (p.model.as_deref(), p.source),
        (Some("opus"), SOURCE_PLAN_FALLBACK)
    );
}

#[test]
fn claude_empty_profile_means_no_model_flag() {
    let e = blank();
    let p = e.models.resolve("claude", CID, false, None);
    assert_eq!(
        (p.model, p.source, p.account.as_deref()),
        (None, SOURCE_NONE, Some(e.d1.as_str()))
    );
}

#[test]
fn claude_forced_account_ignores_this_channels_pins() {
    let e = blank();
    let other = e.tmp.path().join("c2").display().to_string();
    e.models
        .claude
        .set_claude_model("opus", Some(&e.d1))
        .unwrap();
    e.models
        .claude
        .set_claude_model("haiku", Some(&other))
        .unwrap();
    e.models.resolve("claude", CID, true, None); // pins opus on CID
    let p = e.models.resolve("claude", CID, true, Some(&other));
    assert_eq!(
        (p.model.as_deref(), p.account.as_deref(), p.source),
        (Some("haiku"), Some(other.as_str()), SOURCE_PROFILE)
    );
}

// ── store facade ───────────────────────────────────────────────────────

#[test]
fn profile_facade_dispatches_per_backend() {
    let e = blank();
    let m = &e.models;
    let d1 = Some(e.d1.as_str());
    assert_eq!(
        m.profile_set("anvil", Some("m"), None, None).unwrap_err(),
        "backend 'anvil' has no model profile store",
        "M10.4e: the harness model lives in the profile file"
    );
    assert_eq!(m.profile_get("anvil", None), (None, None));
    m.profile_set("claude", Some("opus"), Some("high"), d1)
        .unwrap();
    assert_eq!(
        m.profile_get("claude", d1),
        (Some("opus".into()), Some("high".into()))
    );
    m.profile_set("agy", Some("gemini-3.8-flash"), None, None)
        .unwrap();
    assert_eq!(
        m.profile_get("agy", None).0.as_deref(),
        Some("gemini-3.8-flash")
    );
    assert_eq!(m.profile_get("nope", None), (None, None));
    assert_eq!(
        m.profile_set("nope", Some("x"), None, None).unwrap_err(),
        "backend 'nope' has no model profile store"
    );
}

const LAN: &str = "http://192.168.1.9:18080/v1";

/// M10.4d: `box` on a LAN server, `glm` on a hosted API; the boot default is `glm`.
fn with_lan_profiles() -> models_fake::Env {
    let mut e = blank();
    let config = e.tmp.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[provider_lan]\nbase_url = \"{LAN}\"\n\n[provider_api]\nbase_url = \"https://api.z.ai/v1\"\napi_key = \"zk\"\n\n[profile_box]\nprovider = \"lan\"\nmodel = \"default\"\n\n[profile_glm]\nprovider = \"api\"\nmodel = \"glm\"\n"
        ),
    )
    .unwrap();
    e.models.profiles = Some(bot::profiles::Profiles::new(&config, "glm"));
    e
}

/// M10.4d: a backend key is local when the profile it runs has a loopback/private `base_url`;
/// bare `anvil` follows the thread's pin, `anvil:<n>` names its profile.
#[test]
fn local_url_follows_the_profile_a_backend_key_runs() {
    let e = with_lan_profiles();
    assert_eq!(e.models.local_url("anvil:box", None).as_deref(), Some(LAN));
    assert_eq!(e.models.local_url("anvil:glm", Some(CID)), None);
    assert_eq!(e.models.local_url("anvil", Some(CID)), None);
    e.models.set_thread_profile(CID, Some("box")).unwrap();
    assert_eq!(e.models.local_url("anvil", Some(CID)).as_deref(), Some(LAN));
    assert_eq!(e.models.local_url("anvil", None), None);
    assert_eq!(e.models.local_url("claude", Some(CID)), None);
}

/// M10.4d: the selects offer `harness:<profile>` per profile in the file.
#[test]
fn profile_backends_lists_one_key_per_profile() {
    assert_eq!(
        with_lan_profiles().models.profile_backends(),
        ["anvil:box", "anvil:glm"]
    );
    assert!(blank().models.profile_backends().is_empty());
}

/// M10.4e: harness models come from the profile; migrations drop the old per-backend pick table.
#[test]
fn migrations_drop_the_harness_model_table() {
    let tmp = tempfile::tempdir().unwrap();
    let db = common::store::open(&tmp.path().join("bot.db"), &[bot::MIGRATIONS]).unwrap();
    let tables: i64 = db
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'harness_models'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(tables, 0, "harness_models survived the migrations");
}

#[test]
fn harness_renderers_read_the_threads_effort_pin() {
    let mut e = blank();
    models_fake::with_config(
        &mut e,
        "[provider_p]\nbase_url = \"http://h\"\n[profile_a]\nprovider = \"p\"\nmodel = \"m-a\"\neffort = \"max\"\n",
        "",
    );
    e.threads.raw_write(CID, "harness_effort", "a:medium");
    assert_eq!(
        e.models.resolve("anvil", CID, false, None).effort,
        Some("medium".into())
    );
    let (_, r) = e.models.harness_profile(Some(CID)).unwrap().unwrap();
    assert_eq!(r.profile.effort, Some("medium".into()));
    let r = e
        .models
        .backend_profile("anvil:a", Some(CID))
        .unwrap()
        .unwrap();
    assert_eq!(r.profile.effort, Some("max".into()));
    assert_eq!(e.models.new_thread_pick("anvil").1.as_deref(), Some("max"));
}
