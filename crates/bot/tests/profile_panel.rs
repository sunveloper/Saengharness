//! M10.8 ⚙️ profile panel: modal values to `[profile_*]` / `[provider_*]` writes, the peak text
//! format, remove guards and the edit modals' prefill. Doc: `docs/harness.md#profile-panel`.

use std::fs;
use std::path::{Path, PathBuf};

use bot::profile_panel::{self, Target};
use common::config::profiles;

const BASE: &str = "[anvil]\ndefault_profile = \"a\"\n\n[provider_p]\nbase_url = \"http://p\"\napi_key = \"\"\n\n[profile_a]\nprovider = \"p\"\nmodel = \"m-a\"\neffort = \"high\"\n\n[profile_b]\nprovider = \"p\"\nmodel = \"m-b\"\n";

fn config(text: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    fs::write(&path, text).unwrap();
    (dir, path)
}

fn values(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn catalog(path: &Path) -> profiles::Catalog {
    profiles::read(path).unwrap()
}

#[test]
fn peak_text_round_trips_day_groups_every_day_and_blank() {
    let work = vec![(480, 660), (780, 1020)];
    let week =
        profile_panel::parse_peak("mon-fri 08:00-11:00,13:00-17:00; sun 10:00-12:00").unwrap();
    assert_eq!(
        week,
        [
            work.clone(),
            work.clone(),
            work.clone(),
            work.clone(),
            work,
            vec![],
            vec![(600, 720)],
        ]
    );
    assert_eq!(
        profile_panel::format_week(&week),
        "mon-fri 08:00-11:00,13:00-17:00; sun 10:00-12:00"
    );
    let every = profile_panel::parse_peak("08:00-09:00").unwrap();
    assert!(every.iter().all(|day| day == &vec![(480, 540)]));
    assert_eq!(profile_panel::format_week(&every), "08:00-09:00");
    assert_eq!(
        profile_panel::parse_peak(" ").unwrap(),
        profiles::Week::default()
    );
    assert_eq!(profile_panel::format_week(&profiles::Week::default()), "");
    let split = profile_panel::parse_peak("mon,wed 23:00-24:00").unwrap();
    assert_eq!(profile_panel::format_week(&split), "mon,wed 23:00-24:00");
    for bad in ["xyz 08:00-09:00", "mon 8-9", "fri-mon 08:00-09:00"] {
        assert!(profile_panel::parse_peak(bad).is_err(), "{bad}");
    }
}

#[test]
fn a_new_profile_lands_and_bad_input_writes_nothing() {
    let (_dir, path) = config(BASE);
    let name =
        profile_panel::save_profile(&path, None, &values(&["c", "p", "m-c", "low", "64000"]))
            .unwrap();
    assert_eq!(name, "c");
    let c = catalog(&path)
        .profiles
        .into_iter()
        .find(|p| p.name == "c")
        .unwrap();
    assert_eq!(
        (
            c.provider.as_str(),
            c.model.as_str(),
            c.effort.as_deref(),
            c.context_tokens
        ),
        ("p", "m-c", Some("low"), Some(64000))
    );
    let before = fs::read_to_string(&path).unwrap();
    for (bad, needle) in [
        (["a", "p", "x", "", ""], "มีอยู่แล้ว"),
        (["Bad Name", "p", "x", "", ""], "a-z"),
        (["d", "nope", "x", "", ""], "nope"),
        (["d", "p", "", "", ""], "model"),
        (["d", "p", "x", "", "-5"], "context"),
        (["d", "p", "x", "", "lots"], "context"),
    ] {
        let err = profile_panel::save_profile(&path, None, &values(&bad)).unwrap_err();
        assert!(err.contains(needle), "{bad:?}: {err}");
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
}

#[test]
fn editing_a_profile_blank_effort_and_ctx_unset_their_keys() {
    let (_dir, path) = config(&BASE.replace(
        "effort = \"high\"\n",
        "effort = \"high\"\ncontext_tokens = 9000\n",
    ));
    profile_panel::save_profile(&path, Some("a"), &values(&["p", "m-a2", " ", ""])).unwrap();
    let a = catalog(&path)
        .profiles
        .into_iter()
        .find(|p| p.name == "a")
        .unwrap();
    assert_eq!(
        (a.model.as_str(), a.effort, a.context_tokens),
        ("m-a2", None, None)
    );
    let text = fs::read_to_string(&path).unwrap();
    assert!(
        !text.contains("effort") && !text.contains("context_tokens"),
        "{text}"
    );
    let err =
        profile_panel::save_profile(&path, Some("gone"), &values(&["p", "x", "", ""])).unwrap_err();
    assert!(err.contains("gone"), "{err}");
}

#[test]
fn a_provider_peak_writes_every_day_or_per_day_keys() {
    let (_dir, path) = config(BASE);
    profile_panel::save_provider(
        &path,
        None,
        &values(&["q", "http://q", "mon-fri 08:00-11:00; sat 09:00-10:00"]),
    )
    .unwrap();
    let q = || {
        catalog(&path)
            .providers
            .into_iter()
            .find(|p| p.name == "q")
            .unwrap()
    };
    let week = q().peak.unwrap();
    assert_eq!(week[0], vec![(480, 660)]);
    assert_eq!(week[5], vec![(540, 600)]);
    assert!(week[6].is_empty());
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("peak_mon = \"08:00-11:00\"")
    );
    profile_panel::save_provider(&path, Some("q"), &values(&["http://q2", "08:00-09:00"])).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains("peak_mon"), "{text}");
    assert_eq!(q().base_url, "http://q2");
    assert!(q().peak.unwrap().iter().all(|day| day == &vec![(480, 540)]));
    profile_panel::save_provider(&path, Some("q"), &values(&["http://q2", ""])).unwrap();
    assert_eq!(
        q().peak,
        Some(profiles::Week::default()),
        "blank = explicit no window"
    );
    let before = fs::read_to_string(&path).unwrap();
    for (bad, needle) in [
        (vec!["p", "http://x", ""], "มีอยู่แล้ว"),
        (vec!["r", "", ""], "base_url"),
        (vec!["r", "http://r", "mon 8-9"], "8-9"),
    ] {
        let err = profile_panel::save_provider(&path, None, &values(&bad)).unwrap_err();
        assert!(err.contains(needle), "{bad:?}: {err}");
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
}

#[test]
fn remove_refuses_a_provider_in_use_and_clears_a_removed_default() {
    let (_dir, path) = config(BASE);
    let err = profile_panel::remove(&path, &Target::Provider("p".into())).unwrap_err();
    assert!(err.contains("a, b"), "{err}");
    profile_panel::remove(&path, &Target::Profile("a".into())).unwrap();
    let after = catalog(&path);
    assert_eq!(after.default_profile.as_deref(), Some(""));
    assert_eq!(after.profiles.len(), 1);
    profile_panel::remove(&path, &Target::Profile("b".into())).unwrap();
    profile_panel::remove(&path, &Target::Provider("p".into())).unwrap();
    assert!(catalog(&path).providers.is_empty());
    assert!(profile_panel::remove(&path, &Target::Profile("b".into())).is_err());
}

/// One resolver rule (2026-12-02): the Profiles card and the dashboard 🏢 provider select list
/// the same providers when an older `config.toml` still holds `[provider_agy]` — Gemini is
/// retired, so neither renderer offers it; `p` stays in both.
#[test]
fn card_and_provider_select_agree_with_a_stored_retired_provider() {
    let (_dir, path) = config(&format!(
        "{BASE}\n[provider_agy]\nname = \"Gemini\"\nbase_url = \"http://127.0.0.1:8766/agy/v1\"\n\n\
         [profile_agy_neon]\nname = \"Gemini 4 Neon\"\nprovider = \"agy\"\nmodel = \"gemini-4-neon\"\n"
    ));
    let catalog = catalog(&path);
    let card = profile_panel::card(&catalog, Some("a"), None);
    let text = card.content;
    assert!(text.contains("`p` · http://p"), "{text}");
    assert!(text.contains("`a` · p · `m-a`"), "{text}");
    assert!(
        !text.contains("agy"),
        "the card lists the retired provider: {text}"
    );
    assert!(!text.contains("Gemini"), "{text}");
    let resolved = bot::profiles::resolve(&catalog, Some("a"), "a").unwrap();
    let selected: Vec<String> = bot::dashboard::provider_options(&catalog, &resolved)
        .into_iter()
        .map(|o| o.value)
        .collect();
    assert_eq!(selected, ["p"], "the 🏢 select agrees with the card");
}

#[test]
fn edit_modals_prefill_the_stored_values() {
    let (_dir, path) = config(&BASE.replace(
        "base_url = \"http://p\"\n",
        "base_url = \"http://p\"\npeak = \"08:00-09:00\"\npeak_sun = \"\"\n",
    ));
    let catalog = catalog(&path);
    let prefill = |modal: bot::out::Modal| -> Vec<String> {
        modal
            .inputs
            .into_iter()
            .map(|input| input.value.unwrap_or_default())
            .collect()
    };
    let profile = profile_panel::profile_modal(Some(&catalog.profiles[0]));
    assert_eq!(
        profile.custom_id,
        "saengharness:main_dashboard:pp:save:profile:a"
    );
    assert_eq!(prefill(profile), ["p", "m-a", "high", ""]);
    let provider = profile_panel::provider_modal(Some(&catalog.providers[0]));
    assert_eq!(
        provider.custom_id,
        "saengharness:main_dashboard:pp:save:provider:p"
    );
    assert_eq!(prefill(provider), ["http://p", "mon-sat 08:00-09:00"]);
    let add = profile_panel::profile_modal(None);
    assert_eq!(add.custom_id, "saengharness:main_dashboard:pp:save:profile");
    assert_eq!(add.inputs.len(), 5);
    assert!(prefill(add).iter().all(String::is_empty));
}
