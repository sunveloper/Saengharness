//! `bot::profiles` (M10.4a): the one resolver of a harness thread's profile (`profile.txt`, then
//! `[anvil] default_profile`, then the first profile) and the boot seed of `[provider_*]` /
//! `[profile_*]` from the old harness keys.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use bot::profiles::{
    self, EFFORT_FILE, PROFILE_FILE, Source, apply_effort_pin, effort_pin_value, pinned_effort,
};
use common::config::profiles::{Catalog, Profile, Provider, defaults, read};
use common::config::{keys, legacy, repair, write};

fn settings(pairs: &[(&str, &str)]) -> common::config::Settings {
    let map: HashMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    common::config::load(&dir.path().join("config.toml"), move |k| {
        map.get(k).cloned()
    })
    .unwrap()
}

fn catalog(names: &[&str]) -> Catalog {
    Catalog {
        providers: vec![Provider {
            name: "p".into(),
            display: None,
            base_url: "http://h".into(),
            api_key: String::new(),
            peak: None,
            efforts: Vec::new(),
            last_profile: None,
        }],
        profiles: names
            .iter()
            .map(|n| Profile {
                name: n.to_string(),
                display: None,
                provider: "p".into(),
                model: format!("m-{n}"),
                effort: None,
                context_tokens: None,
                max_output_tokens: None,
                tier: None,
                orchestrator: true,
            })
            .collect(),
        default_profile: None,
    }
}

#[test]
fn resolve_takes_the_live_pin_then_the_default_then_the_first() {
    let c = catalog(&["a", "b"]);
    let pick = |pin, default| {
        let r = profiles::resolve(&c, pin, default).unwrap();
        (r.profile.name, r.source)
    };
    assert_eq!(pick(Some("b"), "a"), ("b".into(), Source::Pinned));
    assert_eq!(pick(Some("gone"), "b"), ("b".into(), Source::Default));
    assert_eq!(pick(None, ""), ("a".into(), Source::First));
    assert_eq!(pick(None, "nope"), ("a".into(), Source::First));
    let r = profiles::resolve(&c, Some("b"), "").unwrap();
    assert_eq!(r.provider.base_url, "http://h");
    assert_eq!(r.profile.model, "m-b");
}

#[test]
fn resolve_without_any_profile_names_the_missing_sections() {
    let err = profiles::resolve(&Catalog::default(), Some("a"), "a").unwrap_err();
    assert!(
        err.contains("[provider_<name>]") && err.contains("[profile_<name>]"),
        "{err}"
    );
}

#[test]
fn profile_for_reads_the_thread_pin_and_the_file_each_call() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let section = |n: &str| format!("[profile_{n}]\nprovider = \"p\"\nmodel = \"m-{n}\"\n");
    fs::write(
        &config,
        format!(
            "[provider_p]\nbase_url = \"http://h\"\n{}{}",
            section("a"),
            section("b")
        ),
    )
    .unwrap();
    let thread = dir.path().join("77");
    fs::create_dir_all(&thread).unwrap();
    assert_eq!(
        profiles::profile_for(&config, &thread, None, "")
            .unwrap()
            .profile
            .name,
        "a"
    );
    fs::write(thread.join(PROFILE_FILE), "b\n").unwrap();
    assert_eq!(
        profiles::profile_for(&config, &thread, None, "")
            .unwrap()
            .profile
            .name,
        "b"
    );
    fs::write(
        &config,
        format!("[provider_p]\nbase_url = \"http://h\"\n{}", section("a")),
    )
    .unwrap();
    let r = profiles::profile_for(&config, &thread, None, "").unwrap();
    assert_eq!((r.profile.name.as_str(), r.source), ("a", Source::First));
}

#[test]
fn an_effort_pin_applies_only_to_its_own_profile_and_a_level_on_the_ladder() {
    let mut cat = catalog(&["a", "b"]);
    cat.profiles[0].effort = Some("max".into());
    let r = profiles::resolve(&cat, Some("a"), "").unwrap();
    let some = |s: &str| Some(Some(s.to_string()));
    assert_eq!(pinned_effort(&r, Some("a:medium")), some("medium"));
    assert_eq!(pinned_effort(&r, Some("a:")), Some(None));
    assert_eq!(pinned_effort(&r, Some("b:medium")), None);
    assert_eq!(pinned_effort(&r, Some("a:ultra")), None);
    assert_eq!(pinned_effort(&r, Some("medium")), None);
    assert_eq!(pinned_effort(&r, None), None);
    assert_eq!(pinned_effort(&r, Some(" a:medium\n")), some("medium"));
    let effort = |pin| apply_effort_pin(r.clone(), Some(pin)).profile.effort;
    assert_eq!(effort("a:medium"), Some("medium".into()));
    assert_eq!(effort("a:"), None);
    assert_eq!(effort("b:low"), Some("max".into()));
    assert_eq!(effort_pin_value(&r), "a:max");
    let mut none = r.clone();
    none.profile.effort = None;
    assert_eq!(effort_pin_value(&none), "a:");

    cat.providers[0].efforts = vec!["low".into(), "high".into()];
    let r = profiles::resolve(&cat, Some("a"), "").unwrap();
    assert_eq!(pinned_effort(&r, Some("a:medium")), None);
    assert_eq!(pinned_effort(&r, Some("a:high")), some("high"));
}

#[test]
fn profile_for_applies_the_effort_pin_unless_a_profile_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    fs::write(
        &config,
        "[provider_p]\nbase_url = \"http://h\"\n[profile_a]\nprovider = \"p\"\nmodel = \"m-a\"\neffort = \"max\"\n",
    )
    .unwrap();
    let thread = dir.path().join("77");
    fs::create_dir_all(&thread).unwrap();
    let effort = |explicit| {
        profiles::profile_for(&config, &thread, explicit, "")
            .unwrap()
            .profile
            .effort
    };
    assert_eq!(effort(None), Some("max".into()));
    fs::write(thread.join(EFFORT_FILE), "a:medium\n").unwrap();
    assert_eq!(effort(None), Some("medium".into()));
    assert_eq!(effort(Some("a")), Some("max".into()));
}

#[test]
fn the_file_default_wins_over_the_boot_value_and_set_default_writes_it() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let section = |n: &str| format!("[profile_{n}]\nprovider = \"p\"\nmodel = \"m-{n}\"\n");
    fs::write(
        &config,
        format!(
            "[anvil]\ndefault_profile = \"b\"\n\n[provider_p]\nbase_url = \"http://h\"\n{}{}",
            section("a"),
            section("b")
        ),
    )
    .unwrap();
    let p = profiles::Profiles::new(&config, "a");
    let (catalog, r) = p.for_thread(None).unwrap();
    assert_eq!(catalog.profiles.len(), 2);
    assert_eq!(
        (r.profile.name.as_str(), r.source),
        ("b", Source::Default),
        "file default beats the boot fallback"
    );
    assert_eq!(profiles::label(&r), "p · m-b");
    let err = p.set_default(Some("gone")).unwrap_err();
    assert!(err.contains("`gone`") && err.contains("a, b"), "{err}");
    p.set_default(Some("a")).unwrap();
    assert_eq!(read(&config).unwrap().default_profile.as_deref(), Some("a"));
    let thread = dir.path().join("9");
    assert_eq!(
        profiles::profile_for(&config, &thread, None, "b")
            .unwrap()
            .profile
            .name,
        "a",
        "the turn reads the written default"
    );
    p.set_default(None).unwrap();
    let (_, r) = p.for_thread(Some("gone")).unwrap();
    assert_eq!((r.profile.name.as_str(), r.source), ("a", Source::First));
}

#[test]
fn set_effort_writes_and_unsets_the_profile_key_and_refuses_unknowns() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    fs::write(&config, "").unwrap();
    profiles::add(&config, "a", "http://h", "", "m-a", None).unwrap();
    let p = profiles::Profiles::new(&config, "a");
    let effort = || read(&config).unwrap().profiles[0].effort.clone();
    p.set_effort("a", Some("xhigh")).unwrap();
    assert_eq!(effort().as_deref(), Some("xhigh"));
    let err = p.set_effort("a", Some("minimal")).unwrap_err();
    assert!(err.contains("`minimal`") && err.contains("low"), "{err}");
    let err = p.set_effort("gone", Some("low")).unwrap_err();
    assert!(err.contains("`gone`"), "{err}");
    assert_eq!(
        effort().as_deref(),
        Some("xhigh"),
        "a refusal writes nothing"
    );
    p.set_effort("a", None).unwrap();
    assert_eq!(effort(), None);
    assert!(
        !fs::read_to_string(&config).unwrap().contains("effort"),
        "None removes the key"
    );
}

/// One provider per vendor, one profile per model: a profile pick remembers itself as its
/// provider's `last_profile`; a provider pick restores it, else the provider's first profile.
#[test]
fn a_provider_pick_restores_its_last_profile_else_its_first() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    fs::write(
        &config,
        "[provider_zai]
base_url = \"http://z\"
         [provider_cc]
base_url = \"http://c\"
efforts = \"low,max\"
         [profile_glm]
provider = \"zai\"
model = \"GLM\"
         [profile_glmx]
provider = \"zai\"
model = \"GLM-X\"
         [profile_opus]
provider = \"cc\"
model = \"opus\"
         [profile_sonnet]
provider = \"cc\"
model = \"sonnet\"
",
    )
    .unwrap();
    let p = profiles::Profiles::new(&config, "glm");
    let picked = || p.for_thread(None).unwrap().1.profile.name;
    assert_eq!(
        p.set_provider("cc").unwrap(),
        "opus",
        "never picked = first"
    );
    assert_eq!(picked(), "opus");
    p.set_default(Some("sonnet")).unwrap();
    p.set_default(Some("glmx")).unwrap();
    let last = |provider: &str| {
        read(&config)
            .unwrap()
            .providers
            .into_iter()
            .find(|v| v.name == provider)
            .and_then(|v| v.last_profile)
    };
    assert_eq!(last("cc").as_deref(), Some("sonnet"));
    assert_eq!(last("zai").as_deref(), Some("glmx"));
    assert_eq!(p.set_provider("cc").unwrap(), "sonnet");
    assert_eq!(picked(), "sonnet", "the turn reads the restored default");
    assert_eq!(p.set_provider("zai").unwrap(), "glmx");
    write::set(&config, Some("provider_cc"), "last_profile", "gone").unwrap();
    assert_eq!(p.set_provider("cc").unwrap(), "opus", "a gone last = first");
    let err = p.set_provider("nope").unwrap_err();
    assert!(err.contains("`nope`") && err.contains("zai, cc"), "{err}");
    let err = p.set_effort("sonnet", Some("high")).unwrap_err();
    assert!(err.contains("`high`") && err.contains("low, max"), "{err}");
    p.set_effort("sonnet", Some("max")).unwrap();
}

/// Owner 2026-11-28: the 🧩 pick is retired, so a backend 🧮 / 🏢 pick writes only
/// `default_profile` (+ the provider's `last_profile`), never `[anvil] sub_agent_profile`.
#[test]
fn a_backend_model_or_provider_pick_writes_no_sub_agent_key() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        "[provider_zai]\nbase_url = \"http://z\"\n\
         [provider_cc]\nbase_url = \"http://c\"\n\
         [profile_glm]\nprovider = \"zai\"\nmodel = \"GLM\"\n\
         [profile_opus]\nprovider = \"cc\"\nmodel = \"opus\"\n",
    )
    .unwrap();
    let p = profiles::Profiles::new(&config, "glm");
    p.set_default(Some("opus")).unwrap();
    assert_eq!(p.set_provider("zai").unwrap(), "glm");
    p.set_default(None).unwrap();
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(!text.contains("sub_agent"), "{text}");
}

/// The one resolver of the profile a sub agent on `name` runs (the turn's agent env, the ⏳ card,
/// the models card): a plain resolve at the profile's own effort; `with_effort` applies the
/// child's `agent.json` `effort`; a leftover retired `[anvil] sub_agent_effort` is ignored; a
/// name the file lacks = None.
#[test]
fn sub_agent_profile_is_a_plain_resolve_and_with_effort_applies_the_childs_level() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        "[anvil]\nsub_agent_profile = \"opus\"\nsub_agent_effort = \"low\"\n\
         [provider_cc]\nbase_url = \"http://c\"\n\
         [profile_opus]\nprovider = \"cc\"\nmodel = \"opus\"\neffort = \"max\"\n\
         [profile_haiku]\nprovider = \"cc\"\nmodel = \"haiku\"\neffort = \"high\"\n",
    )
    .unwrap();
    let catalog = read(&config).unwrap();
    let effort = |name: &str| {
        bot::profiles::sub_agent_profile(&catalog, name).map(|r| (r.profile.name, r.profile.effort))
    };
    assert_eq!(
        effort("opus"),
        Some(("opus".into(), Some("max".into()))),
        "the leftover retired key is ignored"
    );
    assert_eq!(effort("haiku"), Some(("haiku".into(), Some("high".into()))));
    assert_eq!(effort("gone"), None, "no such profile");
    let r = bot::profiles::sub_agent_profile(&catalog, "opus").unwrap();
    let low = bot::profiles::with_effort(r.clone(), Some("low"));
    assert_eq!(low.profile.effort.as_deref(), Some("low"));
    let own = bot::profiles::with_effort(r, None);
    assert_eq!(own.profile.effort.as_deref(), Some("max"));
}

/// Every key the runtime writers set is in `common::config::picks::RUNTIME_PICKS`, the list the
/// reinstall carries (owner 2026-11-01): a writer gaining a key without the list fails here.
#[test]
fn every_profiles_writer_key_is_a_runtime_pick() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        "[provider_zai]\nbase_url = \"http://z\"\n\
         [provider_cc]\nbase_url = \"http://c\"\n\
         [profile_glm]\nprovider = \"zai\"\nmodel = \"GLM\"\n\
         [profile_opus]\nprovider = \"cc\"\nmodel = \"opus\"\n",
    )
    .unwrap();
    // `(section, key, value)` per line: the writers only add or set plain `key = value` lines.
    let keys = |path: &Path| -> Vec<(String, String, String)> {
        let mut section = String::new();
        let mut out = Vec::new();
        for line in std::fs::read_to_string(path).unwrap().lines() {
            let line = line.trim();
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = name.to_string();
            } else if let Some((key, value)) = line.split_once('=') {
                out.push((section.clone(), key.trim().into(), value.trim().into()));
            }
        }
        out
    };
    let p = profiles::Profiles::new(&config, "");
    let writers: [(&str, &dyn Fn()); 3] = [
        ("set_default", &|| p.set_default(Some("opus")).unwrap()),
        ("set_provider", &|| drop(p.set_provider("zai").unwrap())),
        ("set_effort", &|| p.set_effort("glm", Some("high")).unwrap()),
    ];
    for (name, write) in writers {
        let before = keys(&config);
        write();
        let changed: Vec<_> = keys(&config)
            .into_iter()
            .filter(|k| !before.contains(k))
            .collect();
        assert!(!changed.is_empty(), "{name} wrote nothing");
        for (section, key, _) in changed {
            assert!(
                common::config::picks::covers(&section, &key),
                "{name} writes [{section}] {key}, not in RUNTIME_PICKS"
            );
        }
    }
    // The key card's write (`key_entry`: `write::set(.., "api_key", ..)`).
    assert!(common::config::picks::covers("provider_zai", "api_key"));
}

fn seeded(config: &Path) -> Vec<(String, String, String, Option<u64>)> {
    let c = read(config).unwrap();
    c.profiles
        .iter()
        .map(|p| {
            let provider = c.providers.iter().find(|v| v.name == p.provider).unwrap();
            (
                p.name.clone(),
                provider.base_url.clone(),
                p.model.clone(),
                p.context_tokens,
            )
        })
        .collect()
}

#[test]
fn seed_writes_one_profile_per_configured_old_backend_in_order_once() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    fs::write(
        &config,
        format!("{FLAT} = \"sk-1\"\n\n[anvil]\nmodel = \"\"\n"),
    )
    .unwrap();
    let s = settings(&[(keys::LLAMACPP_BASE_URL.name, "http://10.0.0.5:18080")]);
    assert_eq!(
        profiles::seed(&config, &s).unwrap(),
        ["deepseek", "llamacpp"]
    );
    assert_eq!(
        seeded(&config),
        [
            (
                "deepseek".into(),
                profiles::DEEPSEEK_BASE_URL.into(),
                "deepseek-flash".into(),
                Some(1_000_000)
            ),
            (
                "llamacpp".into(),
                "http://10.0.0.5:18080".into(),
                "default".into(),
                Some(100_000)
            ),
        ]
    );
    let keys_of = |c: &Catalog| {
        c.providers
            .iter()
            .map(|p| (p.name.clone(), p.api_key.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        keys_of(&read(&config).unwrap()),
        [
            ("deepseek".to_string(), "sk-1".to_string()),
            ("llamacpp".into(), String::new()),
        ]
    );
    let before = fs::read_to_string(&config).unwrap();
    assert!(profiles::seed(&config, &s).unwrap().is_empty());
    assert_eq!(fs::read_to_string(&config).unwrap(), before);
}

#[test]
fn seed_skips_unset_backends_and_keeps_the_harness_model() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    fs::write(&config, "").unwrap();
    assert!(profiles::seed(&config, &settings(&[])).unwrap().is_empty());
    assert_eq!(fs::read_to_string(&config).unwrap(), "");
    fs::write(&config, format!("{FLAT} = \"sk-1\"\n")).unwrap();
    let s = settings(&[(keys::ANVIL_MODEL.name, "deepseek-v4-pro")]);
    assert_eq!(profiles::seed(&config, &s).unwrap(), ["deepseek"]);
    assert_eq!(
        seeded(&config),
        [(
            "deepseek".into(),
            profiles::DEEPSEEK_BASE_URL.into(),
            "deepseek-v4-pro".into(),
            Some(1_000_000)
        )]
    );
}

/// Owner gate B (2026-10-25): repair adds the default pairs of `config.example.toml` (agy since
/// 46d34f8); boot
/// `seed` fills the old keys into the keyless defaults only, an owner value stays.
#[test]
fn repair_adds_the_default_pairs_and_seed_fills_only_keyless_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    fs::write(&config, "[anvil]\nmodel = \"\"\n").unwrap();
    repair::repair(&config, &repair::embedded(), "t").unwrap();
    let names = |c: &Catalog| {
        c.profiles
            .iter()
            .map(|p| p.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(&read(&config).unwrap()),
        [
            "deepseek",
            "deepseek_pro",
            "llamacpp",
            "glm53",
            "glm53flash",
            "glm53flashx",
            "opencode_go",
            "opencode_grok47",
            "opencode_dspro",
            "opencode_kimik3",
            "opencode_kimik31pro",
            "opencode_glm53flash",
            "opencode_haiku55",
            "grok",
            "grok47fast",
            "grok46",
            "grok45",
            "chatgpt",
            "chatgpt62astra",
            "chatgpt61terra",
            "chatgpt61sol",
            "chatgpt6astra",
            "chatgpt6sol",
            "chatgpt6luna",
            "chatgpt56sol",
            "chatgpt56terra",
            "chatgpt56luna",
            "cc",
            "cc_fable",
            "cc_sonnet",
            "cc_haiku",
            "claude_api",
            "claude_api_fable",
            "claude_api_sonnet",
            "claude_api_haiku"
        ]
    );
    assert_eq!(read(&config).unwrap(), defaults().unwrap());
    let repaired = fs::read_to_string(&config).unwrap();
    assert!(
        !repaired.contains(FLAT),
        "repair never adds the retired key"
    );
    fs::write(&config, format!("{FLAT} = \"sk-1\"\n{repaired}")).unwrap();
    let s = settings(&[(keys::LLAMACPP_BASE_URL.name, "http://10.0.0.5:18080")]);
    assert_eq!(
        profiles::seed(&config, &s).unwrap(),
        ["deepseek", "llamacpp"]
    );
    let c = read(&config).unwrap();
    assert_eq!(c.providers[0].api_key, "sk-1");
    assert_eq!(c.providers[1].base_url, "http://10.0.0.5:18080");
    assert_eq!(
        names(&c),
        [
            "deepseek",
            "deepseek_pro",
            "llamacpp",
            "glm53",
            "glm53flash",
            "glm53flashx",
            "opencode_go",
            "opencode_grok47",
            "opencode_dspro",
            "opencode_kimik3",
            "opencode_kimik31pro",
            "opencode_glm53flash",
            "opencode_haiku55",
            "grok",
            "grok47fast",
            "grok46",
            "grok45",
            "chatgpt",
            "chatgpt62astra",
            "chatgpt61terra",
            "chatgpt61sol",
            "chatgpt6astra",
            "chatgpt6sol",
            "chatgpt6luna",
            "chatgpt56sol",
            "chatgpt56terra",
            "chatgpt56luna",
            "cc",
            "cc_fable",
            "cc_sonnet",
            "cc_haiku",
            "claude_api",
            "claude_api_fable",
            "claude_api_sonnet",
            "claude_api_haiku"
        ]
    );
    let other = settings(&[(keys::LLAMACPP_BASE_URL.name, "http://10.0.0.6:18080")]);
    assert!(profiles::seed(&config, &other).unwrap().is_empty());
    assert_eq!(read(&config).unwrap(), c, "owner values stay");
    // Repair appends missing pairs in example order, so removing a middle pair (cc sits before
    // claude_api) would swap it with claude_api on the way back; remove every pair after zai and
    // they all come back in the example order, i.e. the snapshot.
    for section in [
        "profile_opencode_go",
        "profile_opencode_grok47",
        "profile_opencode_dspro",
        "profile_opencode_kimik3",
        "profile_opencode_kimik31pro",
        "profile_opencode_glm53flash",
        "profile_opencode_haiku55",
        "profile_grok",
        "profile_grok47fast",
        "profile_grok46",
        "profile_grok45",
        "profile_chatgpt",
        "profile_chatgpt62astra",
        "profile_chatgpt61terra",
        "profile_chatgpt61sol",
        "profile_chatgpt6astra",
        "profile_chatgpt6sol",
        "profile_chatgpt6luna",
        "profile_chatgpt56sol",
        "profile_chatgpt56terra",
        "profile_chatgpt56luna",
        "profile_cc",
        "profile_cc_fable",
        "profile_cc_sonnet",
        "profile_cc_haiku",
        "profile_claude_api",
        "profile_claude_api_fable",
        "profile_claude_api_sonnet",
        "profile_claude_api_haiku",
    ] {
        assert!(write::remove_section(&config, section).unwrap());
    }
    assert!(write::remove_section(&config, "provider_opencode_go").unwrap());
    assert!(write::remove_section(&config, "provider_grok").unwrap());
    assert!(write::remove_section(&config, "provider_chatgpt").unwrap());
    assert!(write::remove_section(&config, "provider_cc").unwrap());
    assert!(write::remove_section(&config, "provider_claude_api").unwrap());
    repair::repair(&config, &repair::embedded(), "t2").unwrap();
    assert_eq!(
        read(&config).unwrap(),
        c,
        "a removed default pair comes back"
    );
}

#[test]
fn backend_profile_parses_harness_keys() {
    use bot::harness::backend_profile;
    assert_eq!(backend_profile("anvil"), Some(None));
    assert_eq!(backend_profile("anvil:box"), Some(Some("box")));
    assert_eq!(backend_profile("anvil:"), Some(None), "blank = default");
    assert_eq!(backend_profile("harness-x"), None);
    assert_eq!(backend_profile("claude"), None);
    assert_eq!(backend_profile("harnessx"), None);
    assert_eq!(bot::harness::profile_backend("box"), "anvil:box");
}

#[test]
fn a_provider_is_local_when_its_host_is_loopback_or_private() {
    let local = |url: &str| {
        profiles::is_local(&Provider {
            name: "p".into(),
            display: None,
            base_url: url.into(),
            api_key: String::new(),
            peak: None,
            efforts: Vec::new(),
            last_profile: None,
        })
    };
    for url in [
        "http://127.0.0.1:8080/v1",
        "http://localhost:18080",
        "http://10.0.0.5:18080",
        "http://192.168.1.102:18080/v1",
        "http://172.20.1.1",
        "http://[::1]:8080",
    ] {
        assert!(local(url), "{url}");
    }
    for url in [
        "https://api.deepseek.com",
        "http://8.8.8.8",
        "http://172.32.0.1",
        "",
    ] {
        assert!(!local(url), "{url}");
    }
}

/// M10.7: boot gives a DeepSeek provider with no peak key the old weekday windows, once; an
/// owner's `peak = ""` (or any peak key) and other providers stay untouched.
#[test]
fn seed_peak_gives_deepseek_its_old_weekday_windows_once() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    fs::write(
        &config,
        format!(
            "[provider_deepseek]
base_url = \"{}/\"
[provider_off]
base_url = \"{0}\"
peak = \"\"
             [provider_z]
base_url = \"https://api.z.ai/api/paas/v4\"
",
            profiles::DEEPSEEK_BASE_URL
        ),
    )
    .unwrap();
    assert_eq!(profiles::seed_peak(&config).unwrap(), ["deepseek"]);
    let c = read(&config).unwrap();
    let work = vec![(480, 660), (780, 1020)];
    assert_eq!(
        c.providers[0].peak,
        Some([
            work.clone(),
            work.clone(),
            work.clone(),
            work.clone(),
            work,
            vec![],
            vec![]
        ])
    );
    assert_eq!(
        c.providers[1].peak,
        Some(Default::default()),
        "owner turned it off"
    );
    assert_eq!(c.providers[2].peak, None);
    let written = fs::read_to_string(&config).unwrap();
    assert!(profiles::seed_peak(&config).unwrap().is_empty());
    assert_eq!(
        fs::read_to_string(&config).unwrap(),
        written,
        "second boot writes nothing"
    );
}

/// The retired top-level DeepSeek key ([`legacy::RETIRED_DEEPSEEK`]).
const FLAT: &str = legacy::RETIRED_DEEPSEEK;

const DEEPSEEK_PAIR: &str = "[provider_deepseek]\nbase_url = \"https://api.deepseek.com\"\n\
     api_key = \"sk-old\"\n\n[profile_deepseek]\nprovider = \"deepseek\"\nmodel = \"m\"\n";

/// Owner (2026-10-26): the flat key always replaces `[provider_deepseek].api_key`, then goes;
/// an empty one only goes.
#[test]
fn seed_moves_the_flat_deepseek_key_over_the_provider_key_then_removes_it() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    fs::write(&config, format!("{FLAT} = \"sk-new\"\n\n{DEEPSEEK_PAIR}")).unwrap();
    assert_eq!(
        profiles::seed(&config, &settings(&[])).unwrap(),
        ["deepseek"]
    );
    let c = read(&config).unwrap();
    assert_eq!(c.providers[0].api_key, "sk-new");
    assert_eq!(c.profiles[0].model, "m", "model kept without [anvil] model");
    let text = fs::read_to_string(&config).unwrap();
    assert!(!text.to_uppercase().contains(FLAT), "{text}");
    assert_eq!(profiles::deepseek_key(&config), "sk-new");
    assert!(profiles::seed(&config, &settings(&[])).unwrap().is_empty());
    assert_eq!(fs::read_to_string(&config).unwrap(), text);

    fs::write(&config, format!("{FLAT} = \"\"\n\n{DEEPSEEK_PAIR}")).unwrap();
    assert!(profiles::seed(&config, &settings(&[])).unwrap().is_empty());
    assert_eq!(read(&config).unwrap().providers[0].api_key, "sk-old");
    assert_eq!(fs::read_to_string(&config).unwrap(), DEEPSEEK_PAIR);
}

/// `!balance` and the observer read the first keyed provider on `api.deepseek.com`.
#[test]
fn deepseek_key_is_the_first_keyed_provider_on_the_deepseek_host() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    assert_eq!(profiles::deepseek_key(&config), "", "missing file");
    fs::write(
        &config,
        "[provider_a]\nbase_url = \"https://api.deepseek.com/\"\napi_key = \"\"\n\
         [provider_z]\nbase_url = \"https://api.z.ai/v4\"\napi_key = \"zk\"\n\
         [provider_b]\nbase_url = \"https://API.deepseek.com:443/v1\"\napi_key = \" dk \"\n",
    )
    .unwrap();
    assert_eq!(profiles::deepseek_key(&config), "dk");
}

/// `[anvil]` lines for the retired z.ai keys ([`legacy::RETIRED`] order: url, key, model).
fn retired(values: [&str; 3]) -> String {
    legacy::RETIRED
        .iter()
        .zip(values)
        .map(|(name, v)| {
            let key = name.split_once('_').unwrap().1.to_lowercase();
            format!("{key} = \"{v}\"\n")
        })
        .collect()
}

#[test]
fn migrate_flat_moves_the_retired_zai_keys_into_profile_glm53flash_once() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let old = retired(["https://api.z.ai/api/paas/v4/", "zk", "GLM-5.3"]);
    // The old `[harness]` spelling, as an unmigrated file holds the retired keys.
    fs::write(&config, format!("[harness]\n{old}peak_confirm = true\n")).unwrap();
    assert_eq!(profiles::migrate_flat(&config).unwrap(), legacy::RETIRED);
    assert_eq!(
        seeded(&config),
        [(
            "glm53flash".into(),
            "https://api.z.ai/api/paas/v4/".into(),
            "GLM-5.3".into(),
            Some(1_000_000)
        )]
    );
    assert_eq!(read(&config).unwrap().providers[0].api_key, "zk");
    let text = fs::read_to_string(&config).unwrap();
    assert!(text.contains("[harness]\npeak_confirm = true\n"), "{text}");
    assert!(profiles::migrate_flat(&config).unwrap().is_empty());
    assert_eq!(fs::read_to_string(&config).unwrap(), text);
}

#[test]
fn migrate_flat_only_removes_when_incomplete_or_zai_exists() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let incomplete = retired(["", "zk", "GLM-5.3"]);
    fs::write(&config, format!("[anvil]\n{incomplete}")).unwrap();
    assert_eq!(profiles::migrate_flat(&config).unwrap(), legacy::RETIRED);
    assert_eq!(fs::read_to_string(&config).unwrap(), "[anvil]\n");
    let kept = "[provider_zai]\nbase_url = \"https://other\"\napi_key = \"k2\"\n\n\
                [profile_glm53flash]\nprovider = \"zai\"\nmodel = \"m2\"\n";
    let old = retired(["https://api.z.ai/api/paas/v4/", "zk", "GLM-5.3"]);
    fs::write(&config, format!("[anvil]\n{old}\n{kept}")).unwrap();
    assert_eq!(profiles::migrate_flat(&config).unwrap(), legacy::RETIRED);
    assert_eq!(
        fs::read_to_string(&config).unwrap(),
        format!("[anvil]\n\n{kept}")
    );
}

/// Boot drops `[orchestrator] merge_command` / `worktree_root`; other keys stay; a second run is a no-op.
#[test]
fn migrate_orchestrator_keys_drops_the_two_retired_keys_only() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    fs::write(
        &config,
        "[orchestrator]\nenabled = true\nmerge_main = \"ask\"\nmerge_command = \"cargo xtask merge {branch}\"\nworktree_root = \"\"\n",
    )
    .unwrap();
    assert_eq!(
        profiles::migrate_orchestrator_keys(&config).unwrap(),
        ["merge_command", "worktree_root"]
    );
    let text = fs::read_to_string(&config).unwrap();
    assert_eq!(
        text.replace("\r\n", "\n"),
        "[orchestrator]\nenabled = true\nmerge_main = \"ask\"\n"
    );
    assert!(
        profiles::migrate_orchestrator_keys(&config)
            .unwrap()
            .is_empty()
    );
    assert_eq!(fs::read_to_string(&config).unwrap(), text);
}

/// The keyless `zai` provider repair adds takes the retired keys; the other defaults stay.
#[test]
fn migrate_flat_fills_the_keyless_default_zai_provider() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let old = retired(["https://api.z.ai/api/coding/paas/v4", "zk", "GLM-5.3"]);
    fs::write(&config, format!("[anvil]\n{old}")).unwrap();
    repair::repair(&config, &repair::embedded(), "t").unwrap();
    assert_eq!(profiles::migrate_flat(&config).unwrap(), legacy::RETIRED);
    let mut want = defaults().unwrap();
    want.providers[2].base_url = "https://api.z.ai/api/coding/paas/v4".into();
    want.providers[2].api_key = "zk".into();
    want.profiles[4].model = "GLM-5.3".into();
    assert_eq!(read(&config).unwrap(), want);
}

/// Anvil step 4 (owner gate 2026-11-05): boot moves DeepSeek's legacy Flash id to `deepseek-flash`
/// on every DeepSeek-host profile and every `[pricing_*]` row, once; another host keeps its id.
#[test]
fn migrate_flash_id_moves_deepseek_profiles_and_pricing_once() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    fs::write(
        &config,
        "[provider_deepseek]\r\nbase_url = \"https://api.deepseek.com/\"\r\n\r\n\
         [provider_or]\r\nbase_url = \"https://openrouter.ai/api/v1\"\r\n\r\n\
         [profile_deepseek]\r\nprovider = \"deepseek\"\r\nmodel = \"deepseek-v4-flash\" # mine\r\n\r\n\
         [profile_pro]\r\nprovider = \"deepseek\"\r\nmodel = \"deepseek-v4-pro\"\r\n\r\n\
         [profile_or]\r\nprovider = \"or\"\r\nmodel = \"deepseek-v4-flash\"\r\n\r\n\
         [pricing_deepseekflash]\r\nmodel = \"deepseek-v4-flash\"\r\ninput = 0.15\r\noutput = 0.6\r\n",
    )
    .unwrap();
    assert_eq!(
        profiles::migrate_flash_id(&config).unwrap(),
        ["profile_deepseek", "pricing_deepseekflash"]
    );
    let c = read(&config).unwrap();
    let models: Vec<&str> = c.profiles.iter().map(|p| p.model.as_str()).collect();
    assert_eq!(
        models,
        ["deepseek-flash", "deepseek-v4-pro", "deepseek-v4-flash"]
    );
    let text = fs::read_to_string(&config).unwrap();
    assert!(text.contains("model = \"deepseek-flash\" # mine"), "{text}");
    assert!(
        text.contains("[pricing_deepseekflash]\r\nmodel = \"deepseek-flash\""),
        "{text}"
    );
    assert!(profiles::migrate_flash_id(&config).unwrap().is_empty());
    assert_eq!(
        fs::read_to_string(&config).unwrap(),
        text,
        "second boot writes nothing"
    );
}

/// The shipped defaults: Flash on its new id, Pro next to it, both priced.
#[test]
fn the_default_deepseek_pair_offers_pro_and_flash_on_the_new_ids() {
    let c = defaults().unwrap();
    let ds: Vec<(&str, &str, Option<u64>, Option<u64>)> = c
        .profiles
        .iter()
        .filter(|p| p.provider == profiles::DEEPSEEK)
        .map(|p| {
            (
                p.name.as_str(),
                p.model.as_str(),
                p.context_tokens,
                p.max_output_tokens,
            )
        })
        .collect();
    assert_eq!(
        ds,
        [
            ("deepseek", "deepseek-flash", Some(1_000_000), Some(384_000)),
            (
                "deepseek_pro",
                "deepseek-v4-pro",
                Some(1_000_000),
                Some(384_000)
            )
        ]
    );
    let prices = common::config::pricing::defaults().unwrap();
    for id in ["deepseek-flash", "deepseek-v4-pro"] {
        assert_eq!(prices.price(id).map(|p| p.cache_write), Some(0.0), "{id}");
    }
}

/// Boot `migrate_agy` widens an older `[provider_agy] efforts = "low,medium,high"` and renames
/// `[profile_agy] name = "Gemini-3.8-Flash"` once; `offered_efforts` no longer filters by model
/// (the Gemini special case left with the 2026-12-02 retirement).
#[test]
fn agy_config_migrates_once_and_offered_efforts_keep_the_provider_ladder() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    fs::write(
        &config,
        "[provider_agy]\nname = \"Gemini\"\nbase_url = \"http://127.0.0.1:8766/agy/v1\"\nefforts = \"low,medium,high\"\n\n\
         [profile_agy_neon]\nprovider = \"agy\"\nmodel = \"gemini-4-neon\"\n\n\
         [profile_agy_argon]\nprovider = \"agy\"\nmodel = \"gemini-4-argon\"\n\n\
         [profile_agy_hydrogen]\nprovider = \"agy\"\nmodel = \"gemini-4-hydrogen\"\n\n\
         [profile_agy]\nname = \"Gemini-3.8-Flash\"\nprovider = \"agy\"\nmodel = \"gemini-3.8-flash\"\n",
    )
    .unwrap();
    repair::repair(&config, &repair::embedded(), "t").unwrap();
    assert_eq!(
        profiles::migrate_agy(&config).unwrap(),
        ["provider_agy.efforts", "profile_agy.name"]
    );
    assert!(profiles::migrate_agy(&config).unwrap().is_empty());

    let p = profiles::Profiles::new(&config, "agy_neon");
    let (catalog, neon) = p.for_thread(Some("agy_neon")).unwrap();
    assert_eq!(
        profiles::offered_efforts(&neon.provider, &neon.profile.model),
        ["low", "medium", "high", "xhigh"]
    );
    let (_, argon) = p.for_thread(Some("agy_argon")).unwrap();
    assert_eq!(
        profiles::offered_efforts(&argon.provider, &argon.profile.model),
        ["low", "medium", "high", "xhigh"],
        "no per-model filter any more"
    );
    let (_, hydrogen) = p.for_thread(Some("agy_hydrogen")).unwrap();
    assert_eq!(
        profiles::offered_efforts(&hydrogen.provider, &hydrogen.profile.model),
        ["low", "medium", "high", "xhigh"]
    );
    let (_, flash) = p.for_thread(Some("agy")).unwrap();
    assert_eq!(flash.profile.display.as_deref(), Some("Gemini 3.8 Flash"));
    assert_eq!(
        profiles::offered_efforts(&flash.provider, &flash.profile.model),
        ["low", "medium", "high", "xhigh"]
    );
    let _ = catalog;

    p.set_effort("agy_neon", Some("xhigh")).unwrap();
    p.set_effort("agy_hydrogen", Some("xhigh")).unwrap();
    p.set_effort("agy_argon", Some("xhigh")).unwrap();
    p.set_effort("agy", Some("xhigh")).unwrap();
}
