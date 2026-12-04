//! Derived from ccusage `b40f511` (MIT, Copyright (c) 2025 ryoppippi):
//! `ccusage-core/src/cost.rs` + `pricing.rs` tests, reshaped to `common::usage`.

use common::usage::cost::{Tokens, cost_usd, tiered_cost};
use common::usage::pricing::{Pricing, PricingMap, model_without_date_suffix};

fn flat(input: f64) -> Pricing {
    Pricing {
        input,
        ..Pricing::default()
    }
}

fn test_model() -> Pricing {
    Pricing {
        input: 1.0,
        output: 10.0,
        cache_write: 1.25,
        cache_read: 0.1,
        input_above: Some(2.0),
        cache_write_above: Some(1.5),
        ..Pricing::default()
    }
}

#[test]
fn prices_cache_creation_breakdown_by_duration() {
    let tokens = Tokens {
        cache_read: 30,
        cache_write_5m: 10,
        cache_write_1h: 20,
        ..Tokens::default()
    };
    let cost = cost_usd(&tokens, &test_model());
    assert!((cost - 55.5).abs() < f64::EPSILON, "cost was {cost}");
}

#[test]
fn falls_back_to_flat_cache_creation_rate_without_breakdown() {
    let tokens = Tokens {
        cache_write_5m: 10,
        ..Tokens::default()
    };
    let cost = cost_usd(&tokens, &test_model());
    assert!((cost - 12.5).abs() < f64::EPSILON, "cost was {cost}");
}

#[test]
fn tiered_cost_is_marginal_above_the_threshold() {
    assert_eq!(tiered_cost(0, 1.0, Some(2.0), 10), 0.0);
    assert_eq!(tiered_cost(10, 1.0, Some(2.0), 10), 10.0);
    assert_eq!(tiered_cost(15, 1.0, Some(2.0), 10), 20.0);
    assert_eq!(tiered_cost(15, 1.0, None, 10), 15.0);
}

#[test]
fn prices_two_stage_model_as_whole_request_at_long_context_rates() {
    let map = PricingMap::from_models_dev_json(
        r#"{"two-stage-test": {"cost": {"input": 1, "output": 10, "cache_read": 0.1,
            "tiers": [{"input": 2, "output": 20, "cache_read": 0.2,
                       "tier": {"type": "context", "size": 100}}]}}}"#,
    )
    .unwrap();
    let pricing = map.find("two-stage-test").unwrap();
    let at = |input| {
        cost_usd(
            &Tokens {
                input,
                output: 3,
                cache_read: 40,
                ..Tokens::default()
            },
            &pricing,
        )
    };
    assert!(
        (at(59) - 93e-6).abs() < 1e-12,
        "short-context cost was {}",
        at(59)
    );
    assert!(
        (at(60) - 94e-6).abs() < 1e-12,
        "boundary cost was {}",
        at(60)
    );
    assert!(
        (at(61) - 190e-6).abs() < 1e-12,
        "long-context cost was {}",
        at(61)
    );
}

#[test]
fn cached_context_selects_the_long_context_tier() {
    // grok-4.5: base $2/$6, cache read $0.3; above 200K context $4/$12/$0.6.
    let pricing = PricingMap::embedded().find("grok-4.5").unwrap();
    let heavy = Tokens {
        input: 10_000,
        output: 1_000,
        cache_read: 500_000,
        ..Tokens::default()
    };
    let cost = cost_usd(&heavy, &pricing);
    assert!((cost - 0.352).abs() < 1e-9, "cached-heavy cost was {cost}");
    let short = Tokens {
        input: 10_000,
        output: 1_000,
        cache_read: 100_000,
        ..Tokens::default()
    };
    let cost = cost_usd(&short, &pricing);
    assert!((cost - 0.056).abs() < 1e-9, "short-context cost was {cost}");
}

#[test]
fn missing_cache_rates_default_from_input() {
    let map =
        PricingMap::from_models_dev_json(r#"{"m": {"cost": {"input": 4, "output": 8}}}"#).unwrap();
    let pricing = map.find("m").unwrap();
    assert!(
        (pricing.cache_write - 5e-6).abs() < 1e-15,
        "cache_write {}",
        pricing.cache_write
    );
    assert!(
        (pricing.cache_read - 0.4e-6).abs() < 1e-15,
        "cache_read {}",
        pricing.cache_read
    );
}

#[test]
fn strips_model_date_suffixes() {
    assert_eq!(model_without_date_suffix("gpt-5.5-2026-04-23"), "gpt-5.5");
    assert_eq!(
        model_without_date_suffix("gpt-5.5-pro-2026-04-23"),
        "gpt-5.5-pro"
    );
    assert_eq!(
        model_without_date_suffix("claude-3-5-haiku-20241022"),
        "claude-3-5-haiku"
    );
    assert_eq!(model_without_date_suffix("gpt-5.6-sol"), "gpt-5.6-sol");
    assert_eq!(model_without_date_suffix("gpt-4-0613"), "gpt-4-0613");
}

#[test]
fn fuzzy_match_requires_model_key_boundaries() {
    let mut map = PricingMap::default();
    map.insert("claude-opus-4-7", flat(5e-6));
    map.insert("claude-opus-4", flat(15e-6));
    assert!(map.find("claude-opus-4.70").is_none());
}

#[test]
fn fuzzy_match_does_not_fall_back_across_numeric_model_versions() {
    let mut map = PricingMap::default();
    map.insert("claude-opus-4", flat(15e-6));
    assert!(map.find("claude-opus-4.8-20260528").is_none());
    assert!(map.find("claude-opus-4-9").is_none());
    assert!(map.find("claude-opus-5").is_none());
    assert!(map.find("claude-opus-4.70").is_none());
    assert!(map.find("claude-opus-4-20250514").is_some());
}

#[test]
fn fuzzy_match_allows_date_like_suffixes_for_known_numeric_model_versions() {
    assert!(
        PricingMap::embedded()
            .find("claude-opus-4-8-20270898")
            .is_some()
    );
}

#[test]
fn fuzzy_match_prefers_longest_model_key() {
    let mut map = PricingMap::default();
    map.insert("claude-sonnet-4", flat(1.0));
    map.insert("claude-sonnet-4-20250514", flat(2.0));
    assert_eq!(
        map.find("anthropic.claude-sonnet-4-20250514-v1:0")
            .unwrap()
            .input,
        2.0
    );
}

#[test]
fn exact_only_entry_is_not_fuzzy_matched() {
    let map = PricingMap::from_models_dev_json(
        r#"{"base-1": {"cost": {"input": 1, "output": 1}},
            "base-1-fast": {"exactOnly": true, "cost": {"input": 9, "output": 9}}}"#,
    )
    .unwrap();
    assert_eq!(map.find("base-1-fast").unwrap().input, 9e-6);
    assert_eq!(map.find("vendor.base-1-fast-v2").unwrap().input, 1e-6);
}

// Saengharness additions: lookups the bot's backends actually send.

#[test]
fn lookup_ignores_case() {
    // config.example.toml `[profile_glm53flash] model = "GLM-5.3-Flash"`; models.dev key is lowercase.
    let pricing = PricingMap::embedded().find("GLM-5.3-Flash").unwrap();
    assert!(
        (pricing.input - 0.15e-6).abs() < 1e-15,
        "input {}",
        pricing.input
    );
}

#[test]
fn embedded_table_prices_saengharness_models() {
    let map = PricingMap::embedded();
    assert!((map.find("claude-opus-5-5").unwrap().input - 4e-6).abs() < 1e-15);
    assert!((map.find("deepseek-v4-flash").unwrap().output - 0.6e-6).abs() < 1e-15);
    assert!(
        map.find("claude-opus-5-5-20261001").is_some(),
        "dated id falls back to the base key"
    );
    assert!(
        map.find("default").is_none(),
        "llama.cpp model id has no price"
    );
}

#[test]
fn embedded_table_skips_provider_scoped_keys() {
    assert!(PricingMap::embedded().len() > 1000);
    let scoped = PricingMap::embedded().find("openrouter/anthropic/claude-opus-5");
    assert_eq!(scoped.map(|p| p.input), Some(5e-6));
}
