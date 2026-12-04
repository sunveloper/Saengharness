//! `config::write` (`set` / `remove_section`) and the `config::profiles` reader of
//! `[provider_<name>]` / `[profile_<name>]`.

use std::fs;
use std::path::{Path, PathBuf};

use common::config::profiles::{self, Profile, Provider};
use common::config::write;

fn file(dir: &Path, text: &str) -> PathBuf {
    let cfg = dir.join("config.toml");
    fs::write(&cfg, text).unwrap();
    cfg
}

fn backups(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("config.toml.bak-"))
        .collect()
}

#[test]
fn set_replaces_a_value_keeping_its_comment_after_a_backup() {
    let dir = tempfile::tempdir().unwrap();
    let old = "# top\n[provider_a]\nbase_url = \"http://old\"  # url\n";
    let cfg = file(dir.path(), old);
    assert!(write::set(&cfg, Some("provider_a"), "base_url", "http://new").unwrap());
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        "# top\n[provider_a]\nbase_url = \"http://new\"  # url\n"
    );
    let saved = backups(dir.path());
    assert_eq!(saved.len(), 1);
    assert_eq!(fs::read_to_string(dir.path().join(&saved[0])).unwrap(), old);
}

/// 2026-11-27 (S10.4): the comment lines above a key are the key's decor; `Table::insert` on an
/// existing key reformats the key and dropped them (first boot lost the `[craft]` / `[computer]`
/// / `[rust_anything] command` notes when `vendored::install` rewrote the command).
#[test]
fn set_keeps_the_comment_lines_above_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = file(
        dir.path(),
        "[computer]\r\n# the first boot rewrites this\r\n# to the copy's path\r\ncommand = \"cua-driver mcp\"\r\n",
    );
    assert!(
        write::set(
            &cfg,
            Some("computer"),
            "command",
            "C:\\v\\cua-driver.exe mcp"
        )
        .unwrap()
    );
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        "[computer]\r\n# the first boot rewrites this\r\n# to the copy's path\r\ncommand = 'C:\\v\\cua-driver.exe mcp'\r\n"
    );
}

#[test]
fn set_adds_a_section_and_the_same_value_again_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = file(dir.path(), "TOP = 1\r\n");
    assert!(write::set(&cfg, Some("profile_b"), "context_tokens", 4096).unwrap());
    assert!(write::set(&cfg, None, "TOP", 1).is_ok_and(|changed| !changed));
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        "TOP = 1\r\n\r\n[profile_b]\r\ncontext_tokens = 4096\r\n"
    );
    assert!(!write::set(&cfg, Some("profile_b"), "context_tokens", 4096).unwrap());
    assert_eq!(backups(dir.path()).len(), 1);
}

#[test]
fn set_writes_where_an_old_name_reads_as_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = file(dir.path(), "[harness]\nport = 1\n");
    assert!(write::set(&cfg, Some("anvil"), "port", 2).unwrap());
    assert_eq!(fs::read_to_string(&cfg).unwrap(), "[harness]\nport = 2\n");
}

#[test]
fn remove_section_drops_only_that_section() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = file(
        dir.path(),
        "\u{feff}[profile_a]\nmodel = \"x\"\n\n[profile_b]\nmodel = \"y\"\n",
    );
    assert!(write::remove_section(&cfg, "profile_a").unwrap());
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        "\u{feff}[profile_b]\nmodel = \"y\"\n"
    );
    assert!(!write::remove_section(&cfg, "profile_a").unwrap());
    assert_eq!(backups(dir.path()).len(), 1);
}

#[test]
fn apply_sets_unsets_and_drops_in_one_backup() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = file(
        dir.path(),
        "[provider_p]\nbase_url = \"http://p\"\npeak_mon = \"08:00-09:00\"\n\n[profile_a]\nprovider = \"p\"\nmodel = \"x\"\n\n[profile_b]\nprovider = \"p\"\nmodel = \"y\"\n",
    );
    let changes = [
        write::Change::Set("provider_p".into(), "peak".into(), "".into()),
        write::Change::Unset("provider_p".into(), "peak_mon".into()),
        write::Change::Unset("provider_p".into(), "peak_tue".into()),
        write::Change::Drop("profile_a".into()),
        write::Change::Set("profile_b".into(), "context_tokens".into(), 4096.into()),
    ];
    assert!(write::apply(&cfg, &changes).unwrap());
    assert_eq!(
        fs::read_to_string(&cfg).unwrap(),
        "[provider_p]\nbase_url = \"http://p\"\npeak = \"\"\n\n[profile_b]\nprovider = \"p\"\nmodel = \"y\"\ncontext_tokens = 4096\n"
    );
    assert_eq!(backups(dir.path()).len(), 1);
    assert!(!write::apply(&cfg, &changes).unwrap());
}

#[test]
fn apply_refuses_a_result_the_profile_reader_rejects() {
    let dir = tempfile::tempdir().unwrap();
    let old =
        "[provider_p]\nbase_url = \"http://p\"\n\n[profile_a]\nprovider = \"p\"\nmodel = \"x\"\n";
    let cfg = file(dir.path(), old);
    let err = write::apply(&cfg, &[write::Change::Drop("provider_p".into())]).unwrap_err();
    assert!(
        err.to_string().contains("[profile_a] provider = \"p\""),
        "{err}"
    );
    assert_eq!(fs::read_to_string(&cfg).unwrap(), old);
    assert!(backups(dir.path()).is_empty());
}

#[test]
fn a_broken_file_is_never_written() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = file(dir.path(), "[profile_a\n");
    let err = write::set(&cfg, Some("profile_a"), "model", "x").unwrap_err();
    assert!(err.to_string().contains("config.toml"), "{err}");
    assert!(write::remove_section(&cfg, "profile_a").is_err());
    assert_eq!(fs::read_to_string(&cfg).unwrap(), "[profile_a\n");
    assert!(backups(dir.path()).is_empty());
}

#[test]
fn reads_providers_and_profiles_in_file_order() {
    let text = "[memory]\nport = 1\n\
        [provider_z]\nbase_url = \"http://z\"\napi_key = \"sk-1\"\nextra = true\n\
        [profile_fast]\nprovider = \"z\"\nmodel = \"m1\"\neffort = \"\"\n\
        [provider_local]\nbase_url = \"http://l\"\n\
        [profile_deep]\nprovider = \"local\"\nmodel = \"m2\"\neffort = \"high\"\ncontext_tokens = 131072\nmax_output_tokens = 65536\n";
    let catalog = profiles::parse(Path::new("config.toml"), text).unwrap();
    assert_eq!(
        catalog.providers,
        [
            Provider {
                name: "z".into(),
                display: None,
                base_url: "http://z".into(),
                api_key: "sk-1".into(),
                peak: None,
                efforts: Vec::new(),
                last_profile: None
            },
            Provider {
                name: "local".into(),
                display: None,
                base_url: "http://l".into(),
                api_key: String::new(),
                peak: None,
                efforts: Vec::new(),
                last_profile: None
            },
        ]
    );
    assert_eq!(
        catalog.profiles,
        [
            Profile {
                name: "fast".into(),
                display: None,
                provider: "z".into(),
                model: "m1".into(),
                effort: None,
                context_tokens: None,
                max_output_tokens: None,
                tier: None,
                orchestrator: true
            },
            Profile {
                name: "deep".into(),
                display: None,
                provider: "local".into(),
                model: "m2".into(),
                effort: Some("high".into()),
                context_tokens: Some(131072),
                max_output_tokens: Some(65536),
                tier: None,
                orchestrator: true
            },
        ]
    );
    assert!(
        !format!("{catalog:?}").contains("sk-1"),
        "Debug shows the key"
    );
}

#[test]
fn a_section_name_key_is_the_display_name() {
    let text = "[provider_go]\nname = \" OpenCode Go \"\nbase_url = \"http://g\"\n\
        [profile_go]\nname = \"MiniMax M3.1 Flash\"\nprovider = \"go\"\nmodel = \"minimax-m3.1-flash-free\"\n\
        [profile_plain]\nname = \"  \"\nprovider = \"go\"\nmodel = \"m\"\n";
    let catalog = profiles::parse(Path::new("config.toml"), text).unwrap();
    assert_eq!(catalog.providers[0].display.as_deref(), Some("OpenCode Go"));
    assert_eq!(
        catalog.profiles[0].display.as_deref(),
        Some("MiniMax M3.1 Flash")
    );
    assert_eq!(catalog.profiles[1].display, None, "a blank name = no name");
    assert_eq!(catalog.profiles[1].model, "m");
    let bad = "[provider_go]\nname = 1\nbase_url = \"http://g\"\n";
    assert_eq!(
        profiles::parse(Path::new("config.toml"), bad)
            .unwrap_err()
            .to_string(),
        "config.toml: [provider_go] name must be a string"
    );
}

/// Sub-agent model selection (D1): `tier` = integer, higher = stronger; absent / blank = None.
#[test]
fn a_profile_tier_parses_and_a_bad_one_is_refused() {
    let head = "[provider_x]\nbase_url = \"u\"\n[profile_a]\nprovider = \"x\"\nmodel = \"m\"\n";
    let tier = |extra: &str| {
        profiles::parse(Path::new("config.toml"), &format!("{head}{extra}"))
            .map(|c| c.profiles[0].tier)
            .map_err(|e| e.to_string())
    };
    assert_eq!(tier("tier = 3\n"), Ok(Some(3)));
    assert_eq!(tier("tier = 0\n"), Ok(Some(0)));
    assert_eq!(tier(""), Ok(None));
    assert_eq!(tier("tier = \"\"\n"), Ok(None), "blank = None");
    assert_eq!(tier("tier = \" \"\n"), Ok(None), "blank = None");
    for bad in [
        "tier = -1\n",
        "tier = \"3\"\n",
        "tier = 1.5\n",
        "tier = 4294967296\n",
    ] {
        let err = tier(bad).unwrap_err();
        assert_eq!(
            err, "config.toml: [profile_a] tier must be a non-negative integer",
            "{bad}"
        );
    }
}

/// `orchestrator` = bool; absent = true (flat-brief Part 4).
#[test]
fn a_profile_orchestrator_opt_out_parses_and_a_non_bool_is_refused() {
    let head = "[provider_x]\nbase_url = \"u\"\n[profile_a]\nprovider = \"x\"\nmodel = \"m\"\n";
    let on = |extra: &str| {
        profiles::parse(Path::new("config.toml"), &format!("{head}{extra}"))
            .map(|c| c.profiles[0].orchestrator)
            .map_err(|e| e.to_string())
    };
    assert_eq!(on(""), Ok(true));
    assert_eq!(on("orchestrator = true\n"), Ok(true));
    assert_eq!(on("orchestrator = false\n"), Ok(false));
    assert_eq!(
        on("orchestrator = \"no\"\n").unwrap_err(),
        "config.toml: [profile_a] orchestrator must be true or false"
    );
}

#[test]
fn the_example_profiles_carry_the_design_tiers() {
    let catalog = profiles::defaults().unwrap();
    let tier = |name: &str| {
        catalog
            .profiles
            .iter()
            .find(|p| p.name == name)
            .unwrap_or_else(|| panic!("no profile {name}"))
            .tier
    };
    for (names, want) in [
        (["cc_fable", "cc", "cc_sonnet", "cc_haiku"], [4, 3, 2, 1]),
        (
            [
                "claude_api_fable",
                "claude_api",
                "claude_api_sonnet",
                "claude_api_haiku",
            ],
            [4, 3, 2, 1],
        ),
        (["grok", "grok47fast", "grok46", "grok45"], [4, 3, 2, 1]),
    ] {
        let got: Vec<_> = names.iter().map(|n| tier(n)).collect();
        assert_eq!(got, want.map(Some), "{names:?}");
    }
    assert_eq!(tier("chatgpt"), Some(10));
    assert_eq!(tier("chatgpt56luna"), Some(1));
    assert_eq!(tier("deepseek_pro"), Some(2));
    assert_eq!(tier("glm53flash"), Some(1));
    assert_eq!(tier("opencode_grok47"), Some(3));
    assert_eq!(tier("llamacpp"), None);
    let untiered: Vec<_> = catalog
        .profiles
        .iter()
        .filter(|p| p.tier.is_none())
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(untiered, ["llamacpp"]);
}

#[test]
fn effort_rank_follows_effort_order() {
    assert_eq!(
        profiles::EFFORT_ORDER,
        ["low", "medium", "high", "xhigh", "max", "ultra"]
    );
    for (i, level) in profiles::EFFORT_ORDER.iter().enumerate() {
        assert_eq!(profiles::effort_rank(level), Some(i));
    }
    assert_eq!(profiles::effort_rank(" High "), Some(2));
    assert!(profiles::effort_rank("low") < profiles::effort_rank("ultra"));
    for unknown in ["", "minimal", "extra", "hi"] {
        assert_eq!(profiles::effort_rank(unknown), None, "{unknown}");
    }
}

#[test]
fn a_bad_section_names_the_file_and_the_fix() {
    let bad = [
        (
            "[provider_a]\napi_key = \"\"\n",
            "[provider_a] needs base_url",
        ),
        (
            "[provider_a]\nbase_url = 1\n",
            "[provider_a] base_url must be a string",
        ),
        ("[profile_a]\nmodel = \"m\"\n", "[profile_a] needs provider"),
        (
            "[profile_a]\nprovider = \"x\"\nmodel = \"m\"\n",
            "[profile_a] provider = \"x\": no [provider_x] section",
        ),
        (
            "[provider_]\nbase_url = \"u\"\n",
            "[provider_] needs a name",
        ),
        (
            "[provider_x]\nbase_url = \"u\"\n[profile_a]\nprovider = \"x\"\nmodel = \"m\"\ncontext_tokens = 0\n",
            "[profile_a] context_tokens must be a positive integer",
        ),
        (
            "[provider_x]\nbase_url = \"u\"\n[profile_a]\nprovider = \"x\"\nmodel = \"m\"\ncontext_tokens = \"9\"\n",
            "[profile_a] context_tokens must be a positive integer",
        ),
        (
            "[provider_x]
base_url = \"u\"
[profile_a]
provider = \"x\"
model = \"m\"
max_output_tokens = -1
",
            "[profile_a] max_output_tokens must be a positive integer",
        ),
    ];
    for (text, want) in bad {
        let err = profiles::parse(Path::new("config.toml"), text).unwrap_err();
        let err = err.to_string();
        assert!(
            err.starts_with("config.toml: ") && err.contains(want),
            "{text}: {err}"
        );
    }
}

#[test]
fn written_sections_read_back() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = file(dir.path(), "");
    write::set(&cfg, Some("provider_p"), "base_url", "http://p").unwrap();
    write::set(&cfg, Some("profile_one"), "provider", "p").unwrap();
    write::set(&cfg, Some("profile_one"), "model", "m").unwrap();
    let catalog = profiles::read(&cfg).unwrap();
    assert_eq!(catalog.providers[0].name, "p");
    assert_eq!(catalog.profiles[0].model, "m");
    write::remove_section(&cfg, "profile_one").unwrap();
    assert!(profiles::read(&cfg).unwrap().profiles.is_empty());
}

/// M10.7: `peak` is every day's windows, `peak_<day>` overrides one day (`""` = none that day);
/// no peak key at all = `None` (the gate never asks).
#[test]
fn peak_windows_parse_per_day_with_peak_as_the_default() {
    let text = "[provider_a]
base_url = \"http://a\"
peak = \"08:00-11:00, 13:00-17:00\"
        peak_sat = \"\"
peak_sun = \"10:00-12:00,23:00-24:00\"
        [provider_b]
base_url = \"http://b\"
";
    let catalog = profiles::parse(Path::new("config.toml"), text).unwrap();
    let work = vec![(480, 660), (780, 1020)];
    assert_eq!(
        catalog.providers[0].peak,
        Some([
            work.clone(),
            work.clone(),
            work.clone(),
            work.clone(),
            work,
            vec![],
            vec![(600, 720), (1380, 1440)],
        ])
    );
    assert_eq!(catalog.providers[1].peak, None);
}

#[test]
fn a_bad_peak_window_names_the_section_and_the_key() {
    for (line, key) in [
        ("peak = \"8-11\"", "peak"),
        ("peak_mon = \"11:00-08:00\"", "peak_mon"),
        ("peak_tue = \"25:00-26:00\"", "peak_tue"),
        ("peak_wed = \"08:60-09:00\"", "peak_wed"),
        ("peak = true", "peak"),
    ] {
        let text = format!(
            "[provider_a]
base_url = \"http://a\"
{line}
"
        );
        let err = profiles::parse(Path::new("config.toml"), &text)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(&format!("[provider_a] {key}")),
            "{line}: {err}"
        );
    }
}

#[test]
fn provider_efforts_split_on_commas_and_last_profile_reads_trimmed() {
    let text = "[provider_cc]\nbase_url = \"http://c\"\nefforts = \" low, high ,,max \"\nlast_profile = \" cc_sonnet \"\n\
        [provider_zai]\nbase_url = \"http://z\"\nefforts = \"\"\nlast_profile = \"\"\n";
    let catalog = profiles::parse(Path::new("config.toml"), text).unwrap();
    let [cc, zai] = &catalog.providers[..] else {
        panic!("two providers: {catalog:?}")
    };
    assert_eq!(cc.efforts, ["low", "high", "max"]);
    assert_eq!(cc.last_profile.as_deref(), Some("cc_sonnet"));
    assert!(zai.efforts.is_empty(), "blank = no effort select");
    assert_eq!(zai.last_profile, None, "blank = none");
}

#[test]
fn anvil_section_reads_the_profile_pin_trimmed_and_a_bom_is_skipped() {
    let text = "\u{feff}[anvil]\ndefault_profile = \" fast \"\n";
    let catalog = profiles::parse(Path::new("config.toml"), text).unwrap();
    assert_eq!(catalog.default_profile.as_deref(), Some("fast"));
    let none = profiles::parse(Path::new("config.toml"), "[anvil]\nvision = true\n").unwrap();
    assert_eq!(none.default_profile, None);
}

/// Owner 2026-11-28: the dashboard 🧩 picks `[anvil] sub_agent_profile` / `sub_agent_effort` are
/// obsolete. A leftover in an owner `config.toml` is ignored, even a value the old parser refused,
/// and repair never adds either back (`legacy::retired`).
#[test]
fn a_leftover_retired_sub_agent_pick_is_ignored() {
    let text =
        "[anvil]\ndefault_profile = \"fast\"\nsub_agent_profile = true\nsub_agent_effort = 3\n";
    let catalog = profiles::parse(Path::new("config.toml"), text).unwrap();
    assert_eq!(catalog.default_profile.as_deref(), Some("fast"));
    for name in [
        "ANVIL_SUB_AGENT_PROFILE",
        "anvil_sub_agent_effort",
        "HARNESS_SUB_AGENT_PROFILE",
    ] {
        assert!(common::config::legacy::retired(name), "{name}");
    }
}

/// `!lead` deleted (owner 2026-12-04): its four settings are retired in any case; a neighbour
/// that is still live is not.
#[test]
fn retired_lead_names_are_retired_in_any_case_and_spelling() {
    for name in common::config::legacy::RETIRED_LEAD {
        assert!(common::config::legacy::retired(name), "{name}");
        assert!(
            common::config::legacy::retired(&name.to_ascii_lowercase()),
            "{name} lowercase"
        );
    }
    for name in [
        "SAENGHARNESS_THREAD_TOKEN_CAP",
        "SAENGHARNESS_SUB_AGENT_FAILURE_CAP",
    ] {
        assert!(!common::config::legacy::retired(name), "{name}");
    }
}

/// Anvil rename (owner 2026-11-05): the pins under the old `[harness]` header read as before;
/// a file holding both reads `[anvil]` first per key, like the key loader and the writers.
#[test]
fn the_old_harness_section_still_holds_the_pins() {
    let old = "[harness]\ndefault_profile = \"fast\"\n";
    let catalog = profiles::parse(Path::new("config.toml"), old).unwrap();
    assert_eq!(catalog.default_profile.as_deref(), Some("fast"));
    let both = format!("{old}[anvil]\ndefault_profile = \"new\"\n");
    let catalog = profiles::parse(Path::new("config.toml"), &both).unwrap();
    assert_eq!(catalog.default_profile.as_deref(), Some("new"));
}

#[test]
fn a_non_string_harness_pin_or_a_non_section_provider_is_refused() {
    let bad = [
        (
            "[anvil]\ndefault_profile = 3\n",
            "[anvil] default_profile must be a string",
        ),
        (
            "[harness]\ndefault_profile = true\n",
            "[harness] default_profile must be a string",
        ),
        (
            "provider_x = \"http://x\"\n",
            "provider_x must be a section [provider_x]",
        ),
        ("profile_y = 1\n", "profile_y must be a section [profile_y]"),
        (
            "[profile_]\nprovider = \"x\"\nmodel = \"m\"\n",
            "[profile_] needs a name",
        ),
        (
            "[provider_x]\nbase_url = \"\"\n",
            "[provider_x] needs base_url",
        ),
    ];
    for (text, want) in bad {
        let err = profiles::parse(Path::new("c.toml"), text)
            .unwrap_err()
            .to_string();
        assert!(
            err.starts_with("c.toml: ") && err.contains(want),
            "{text}: {err}"
        );
    }
}

#[test]
fn a_toml_syntax_error_names_the_file() {
    let err = profiles::parse(Path::new("c.toml"), "[provider_a\n")
        .unwrap_err()
        .to_string();
    assert!(err.contains("c.toml"), "{err}");
}

#[test]
fn read_reports_a_missing_file_with_its_path() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("none.toml");
    let err = profiles::read(&missing).unwrap_err();
    assert!(
        matches!(err, common::config::ConfigError::Io { .. }),
        "{err:?}"
    );
    assert!(err.to_string().contains("none.toml"), "{err}");
}

#[test]
fn defaults_hold_the_example_pairs_each_profile_with_a_provider() {
    let catalog = profiles::defaults().unwrap();
    assert!(catalog.providers.iter().any(|p| p.name == "deepseek"));
    assert!(!catalog.profiles.is_empty());
    for profile in &catalog.profiles {
        assert!(
            catalog.providers.iter().any(|p| p.name == profile.provider),
            "{profile:?}"
        );
    }
}

#[test]
fn host_drops_scheme_credentials_port_path_and_case() {
    for (url, want) in [
        ("https://API.DeepSeek.com/v1", "api.deepseek.com"),
        ("http://user:pw@Host.Example:8080/p?q=1#f", "host.example"),
        ("localhost:8080", "localhost"),
        ("http://127.0.0.1:9", "127.0.0.1"),
        ("http://h?x=1", "h"),
        ("", ""),
    ] {
        assert_eq!(profiles::host(url), want, "{url}");
    }
}

#[test]
fn keyed_finds_the_first_provider_with_a_nonblank_key_that_matches() {
    let text = "[provider_a]\nbase_url = \"https://api.deepseek.com\"\n\
        [provider_b]\nbase_url = \"https://api.deepseek.com/v1\"\napi_key = \"  \"\n\
        [provider_c]\nbase_url = \"https://API.DEEPSEEK.com\"\napi_key = \"sk-c\"\n\
        [provider_d]\nbase_url = \"http://other\"\napi_key = \"sk-d\"\n";
    let catalog = profiles::parse(Path::new("config.toml"), text).unwrap();
    let hit = catalog.keyed(|_, host| host == profiles::DEEPSEEK_HOST);
    assert_eq!(hit.map(|p| p.name.as_str()), Some("c"));
    let by_name = catalog.keyed(|name, host| name == "d" && host == "other");
    assert_eq!(by_name.map(|p| p.name.as_str()), Some("d"));
    assert!(
        catalog
            .keyed(|name, _| name == "a" || name == "b")
            .is_none()
    );
}

#[test]
fn parse_windows_accepts_blank_and_midnight_end_and_rejects_malformed_text() {
    assert_eq!(profiles::parse_windows("  ").unwrap(), vec![]);
    assert_eq!(profiles::parse_windows(", ,").unwrap(), vec![]);
    assert_eq!(
        profiles::parse_windows("00:00-24:00").unwrap(),
        vec![(0, 1440)]
    );
    for bad in [
        "24:00-24:00",
        "24:01-24:02",
        "08:00",
        "08:00-08:00",
        "a:b-c:d",
        "08:00-09:00,x",
        "8:00-9",
    ] {
        let err = profiles::parse_windows(bad).unwrap_err();
        assert!(err.contains("must be HH:MM-HH:MM"), "{bad}: {err}");
    }
}

#[test]
fn provider_debug_hides_the_key_and_shows_whether_it_is_set() {
    let text = "[provider_a]\nbase_url = \"http://a\"\napi_key = \"sk-secret\"\n\
        [provider_b]\nbase_url = \"http://b\"\n";
    let catalog = profiles::parse(Path::new("config.toml"), text).unwrap();
    let keyed = format!("{:?}", catalog.providers[0]);
    assert!(
        keyed.contains("api_key: \"<set>\"") && !keyed.contains("sk-secret"),
        "{keyed}"
    );
    let keyless = format!("{:?}", catalog.providers[1]);
    assert!(keyless.contains("api_key: \"\""), "{keyless}");
}
