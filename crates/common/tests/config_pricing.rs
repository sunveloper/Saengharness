//! `config::pricing`: `[pricing_<name>]` overrides of the embedded price table.

use std::path::Path;

use common::config::pricing;

fn parse(text: &str) -> Result<common::usage::pricing::PricingMap, String> {
    pricing::parse(Path::new("config.toml"), text).map_err(|e| e.to_string())
}

#[test]
fn override_beats_the_embedded_table_and_defaults_cache_rates() {
    let map = parse("[pricing_glm]\nmodel = \"GLM-5.3-Flash\"\ninput = 2\noutput = 8.5\n").unwrap();
    let p = map.price("glm-5.3-flash").unwrap();
    assert_eq!((p.input, p.output), (2e-6, 8.5e-6));
    assert!((p.cache_write - 2.5e-6).abs() < 1e-15, "{p:?}");
    assert!((p.cache_read - 0.2e-6).abs() < 1e-15, "{p:?}");
    // Not overridden: the embedded table answers.
    assert_eq!(map.price("deepseek-v4-flash").unwrap().output, 0.6e-6);
}

#[test]
fn zero_price_is_priced_not_unknown() {
    let map = parse("[pricing_local]\nmodel = \"default\"\ninput = 0\noutput = 0\n").unwrap();
    assert_eq!(map.price("default").map(|p| p.input), Some(0.0));
    assert!(parse("").unwrap().price("default").is_none());
}

#[test]
fn explicit_cache_rates_and_other_sections_are_kept_apart() {
    let text = "[profile_x]\nmodel = \"m\"\n[pricing_m]\nmodel = \"m\"\ninput = 1\noutput = 2\n\
                cache_write = 0\ncache_read = 0.5\n";
    let p = parse(text).unwrap().price("m").unwrap();
    assert_eq!((p.cache_write, p.cache_read), (0.0, 0.5e-6));
}

/// One model id, two hosts, two prices (owner 2026-11-14): a `provider` price holds only there.
#[test]
fn a_provider_price_holds_only_on_that_provider() {
    let text = "[pricing_ds]\nmodel = \"deepseek-v4-pro\"\ninput = 0.66\noutput = 1.98\n\
                [pricing_go]\nprovider = \"OpenCode_Go\"\nmodel = \"deepseek-v4-pro\"\n\
                input = 1.74\noutput = 3.48\n";
    let map = parse(text).unwrap();
    let input = |provider: Option<&str>| map.price_for(provider, "deepseek-v4-pro").unwrap().input;
    assert_eq!(input(Some("opencode_go")), 1.74e-6);
    assert_eq!(input(Some("deepseek")), 0.66e-6);
    assert_eq!(input(None), 0.66e-6);
    assert_eq!(map.price("deepseek-v4-pro").unwrap().input, 0.66e-6);
    // A scoped-only model is unpriced elsewhere, never the scoped rate.
    let go =
        parse("[pricing_k]\nprovider = \"go\"\nmodel = \"house-m9\"\ninput = 3\noutput = 15\n")
            .unwrap();
    assert_eq!(
        go.price_for(Some("go"), "house-m9").map(|p| p.output),
        Some(15e-6)
    );
    assert_eq!(go.price_for(Some("zai"), "house-m9"), None);
    assert_eq!(go.price("house-m9"), None);
    let err =
        parse("[pricing_a]\nprovider = 1\nmodel = \"m\"\ninput = 1\noutput = 1\n").unwrap_err();
    assert!(
        err.contains("[pricing_a] provider must be a provider name"),
        "{err}"
    );
}

#[test]
fn bad_sections_name_section_and_key() {
    let err = parse("[pricing_a]\ninput = 1\noutput = 1\n").unwrap_err();
    assert!(err.contains("[pricing_a] needs model"), "{err}");
    let err = parse("[pricing_a]\nmodel = \"m\"\ninput = -1\noutput = 1\n").unwrap_err();
    assert!(
        err.contains("[pricing_a] input must be a number >= 0"),
        "{err}"
    );
    let err = parse("[pricing_a]\nmodel = \"m\"\ninput = 1\n").unwrap_err();
    assert!(
        err.contains("[pricing_a] output must be a number >= 0"),
        "{err}"
    );
}

#[test]
fn example_defaults_price_the_harness_models() {
    let map = pricing::defaults().unwrap();
    assert_eq!(map.price("default").map(|p| p.output), Some(0.0));
    assert_eq!(map.price("GLM-5.3-Flash").map(|p| p.output), Some(0.5e-6));
    assert_eq!(map.price("glm-5.3-flashx").map(|p| p.input), Some(0.37e-6));
    assert_eq!(map.price("GLM-5.3").map(|p| p.output), Some(4.4e-6));
    // DeepSeek bills no cache write; the embedded table would default it to input x 1.25.
    for model in ["deepseek-flash", "deepseek-v4-pro"] {
        assert_eq!(
            map.price(model).map(|p| p.cache_write),
            Some(0.0),
            "{model}"
        );
    }
    // OpenCode Go's own rates (owner 2026-11-14): (input, output, cache_write, cache_read) per 1M.
    let go = |model: &str| {
        let p = map.price_for(Some("opencode_go"), model).unwrap();
        [p.input, p.output, p.cache_write, p.cache_read].map(|r| (r * 1e6 * 1e4).round() / 1e4)
    };
    assert_eq!(go("deepseek-v4.1-flash"), [0.3, 1.2, 0.0, 0.006]);
    assert_eq!(go("deepseek-v4-pro"), [1.74, 3.48, 0.0, 0.145]);
    assert_eq!(go("grok-4.7"), [2.0, 6.0, 0.0, 0.5]);
    assert_eq!(go("kimi-k3"), [3.0, 15.0, 3.0, 0.3]);
    assert_eq!(go("kimi-k3.1-pro"), [3.0, 15.0, 3.0, 0.3]);
    assert_eq!(go("glm-5.3-flash"), [0.15, 0.5, 0.0, 0.03]);
    // Owner 2026-11-21: Claude Haiku 5.5 on the Go gateway, its own rates.
    assert_eq!(go("claude-haiku-5-5"), [0.1, 0.5, 0.125, 0.01]);
    // DeepSeek direct keeps its own Pro price.
    assert_eq!(
        map.price_for(Some("deepseek"), "deepseek-v4-pro")
            .map(|p| p.input),
        Some(0.66e-6)
    );
}

/// Owner 2026-11-21: the shipped example prices Claude Haiku 5.5 on OpenCode Go at Go's own
/// rates, scoped to that provider. The embedded models.dev row already prices the same wire id
/// for every host with these numbers, so the section's presence is asserted on the text and the
/// lookup then proves the rates parse; `find` staying `None` proves they never leave the scope.
#[test]
fn the_example_scopes_the_go_claude_haiku_rate_to_opencode_go() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config.example.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("[pricing_opencode_haiku55]"),
        "config.example.toml ships no Claude Haiku 5.5 price for OpenCode Go"
    );
    let map = pricing::parse(&path, &text).unwrap();
    let p = map
        .price_for(Some("opencode_go"), "claude-haiku-5-5")
        .unwrap();
    assert_eq!(
        [p.input, p.output, p.cache_read, p.cache_write].map(|r| (r * 1e6 * 1e4).round() / 1e4),
        [0.1, 0.5, 0.01, 0.125]
    );
    assert_eq!(
        map.find("claude-haiku-5-5"),
        None,
        "the rate holds on opencode_go only"
    );
}

#[test]
fn read_parses_a_file_and_treats_a_missing_one_as_no_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    assert!(pricing::read(&path).unwrap().price("m").is_none());
    std::fs::write(&path, "[pricing_m]\nmodel = \"m\"\ninput = 3\noutput = 4\n").unwrap();
    let p = pricing::read(&path).unwrap().price("m").unwrap();
    assert_eq!((p.input, p.output), (3e-6, 4e-6));
}

#[test]
fn read_names_the_path_when_the_file_cannot_be_read() {
    // A directory exists but cannot be read as text: an Io error, not "no overrides".
    let dir = tempfile::tempdir().unwrap();
    let err = pricing::read(dir.path()).unwrap_err();
    assert!(
        matches!(err, common::config::ConfigError::Io { .. }),
        "{err:?}"
    );
    assert!(
        err.to_string()
            .starts_with(&dir.path().display().to_string()),
        "{err}"
    );
}

#[test]
fn broken_toml_reports_path_line_and_column() {
    let err = parse("[pricing_a]\nmodel = \n").unwrap_err();
    assert!(err.starts_with("config.toml: "), "{err}");
    assert!(err.contains("(at line 2"), "{err}");
}

#[test]
fn a_pricing_key_that_is_not_a_section_is_rejected() {
    let err = parse("pricing_a = 1\n").unwrap_err();
    assert_eq!(err, "config.toml: pricing_a must be a section [pricing_a]");
}

#[test]
fn bad_rate_types_and_blank_model_are_rejected_and_float_rates_are_kept() {
    let err = parse("[pricing_a]\nmodel = \"m\"\ninput = \"1\"\noutput = 1\n").unwrap_err();
    assert!(
        err.contains("[pricing_a] input must be a number >= 0"),
        "{err}"
    );
    let err = parse("[pricing_a]\nmodel = \"m\"\ninput = 1\noutput = -0.5\n").unwrap_err();
    assert!(
        err.contains("[pricing_a] output must be a number >= 0"),
        "{err}"
    );
    let err = parse("[pricing_a]\nmodel = \"  \"\ninput = 1\noutput = 1\n").unwrap_err();
    assert!(err.contains("[pricing_a] needs model"), "{err}");
    let err = parse("[pricing_a]\nmodel = \"m\"\ninput = 1\noutput = 1\ncache_read = \"x\"\n")
        .unwrap_err();
    assert!(
        err.contains("[pricing_a] cache_read must be a number >= 0"),
        "{err}"
    );
    // A UTF-8 BOM (Notepad) is skipped; the model name is trimmed; floats scale per 1M.
    let p = parse("\u{feff}[pricing_a]\nmodel = \" M \"\ninput = 0.5\noutput = 1.5\n")
        .unwrap()
        .price("m")
        .unwrap();
    assert_eq!((p.input, p.output), (0.5e-6, 1.5e-6));
}
