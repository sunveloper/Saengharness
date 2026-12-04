//! Per-model token prices and model-name matching, derived from ccusage
//! `ccusage-core/src/pricing.rs` @ `b40f511` (MIT, Copyright (c) 2025 ryoppippi).
//!
//! Table: `models-dev-pricing.json` (ccusage's models.dev snapshot, upstream shape, USD per
//! 1M). Provider-scoped keys (`/`, `@`, `:`) are skipped; keys are lowercased. Refresh: copy
//! the file from ccusage `rust/crates/ccusage-pricing-snapshots/src/`.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

/// Boundary for marginal `*_above` rates when a model has no `long_context_threshold`.
pub const DEFAULT_LONG_CONTEXT_THRESHOLD: u64 = 200_000;
const MODEL_DATE_SUFFIX_DIGITS: usize = 8;

/// Rates in USD per token.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pricing {
    pub input: f64,
    pub output: f64,
    pub cache_write: f64,
    pub cache_read: f64,
    pub input_above: Option<f64>,
    pub output_above: Option<f64>,
    pub cache_write_above: Option<f64>,
    pub cache_read_above: Option<f64>,
    /// Context size above which the whole request bills at the `*_above` rates.
    pub long_context_threshold: Option<u64>,
}

#[derive(Debug, Default)]
pub struct PricingMap {
    entries: HashMap<String, Entry>,
    /// Provider (lowercase) -> its own prices: one model id served by two hosts at two prices
    /// (`deepseek-v4-pro` on DeepSeek and on OpenCode Go). Kept apart so a scoped key never
    /// fuzzy-matches an unscoped lookup.
    scoped: HashMap<String, PricingMap>,
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    pricing: Pricing,
    /// A separately priced tier: only a request naming it exactly may use it.
    exact_only: bool,
}

#[derive(Deserialize)]
struct Model {
    cost: Option<Cost>,
    #[serde(rename = "exactOnly")]
    exact_only: Option<bool>,
}

#[derive(Deserialize)]
struct Cost {
    input: Option<f64>,
    output: Option<f64>,
    cache_read: Option<f64>,
    cache_write: Option<f64>,
    tiers: Option<Vec<CostTier>>,
}

#[derive(Deserialize)]
struct CostTier {
    input: Option<f64>,
    output: Option<f64>,
    cache_read: Option<f64>,
    cache_write: Option<f64>,
    tier: Option<TierBound>,
}

#[derive(Deserialize)]
struct TierBound {
    #[serde(rename = "type")]
    kind: Option<String>,
    size: Option<u64>,
}

fn per_token(per_million: f64) -> f64 {
    per_million / 1_000_000.0
}

impl Cost {
    /// Usable when both base rates exist and are not both zero (ccusage rule).
    fn pricing(&self) -> Option<Pricing> {
        let (input, output) = (self.input?, self.output?);
        if input == 0.0 && output == 0.0 {
            return None;
        }
        let (input, output) = (per_token(input), per_token(output));
        // The lowest context band wins: `Pricing` holds one above-base band.
        let tier = self
            .tiers
            .iter()
            .flatten()
            .filter_map(|t| {
                let bound = t.tier.as_ref()?;
                (bound.kind.as_deref() == Some("context")).then_some(())?;
                Some((bound.size.filter(|s| *s > 0)?, t))
            })
            .min_by_key(|(size, _)| *size);
        Some(Pricing {
            input,
            output,
            cache_write: self.cache_write.map_or(input * 1.25, per_token),
            cache_read: self.cache_read.map_or(input * 0.1, per_token),
            input_above: tier.and_then(|(_, t)| t.input.map(per_token)),
            output_above: tier.and_then(|(_, t)| t.output.map(per_token)),
            cache_write_above: tier.and_then(|(_, t)| t.cache_write.map(per_token)),
            cache_read_above: tier.and_then(|(_, t)| t.cache_read.map(per_token)),
            long_context_threshold: tier.map(|(size, _)| size),
        })
    }
}

impl PricingMap {
    /// Parses a models.dev-shaped document (`{model: {cost, exactOnly?}}`).
    pub fn from_models_dev_json(json: &str) -> serde_json::Result<Self> {
        let models: HashMap<String, Model> = serde_json::from_str(json)?;
        let entries = models
            .into_iter()
            .filter(|(key, _)| !key.contains(['/', '@', ':']))
            .filter_map(|(key, model)| {
                let pricing = model.cost?.pricing()?;
                let exact_only = model.exact_only.unwrap_or(false);
                Some((
                    key.to_ascii_lowercase(),
                    Entry {
                        pricing,
                        exact_only,
                    },
                ))
            })
            .collect();
        Ok(Self {
            entries,
            scoped: HashMap::new(),
        })
    }

    /// The embedded snapshot, parsed once.
    pub fn embedded() -> &'static Self {
        static MAP: OnceLock<PricingMap> = OnceLock::new();
        MAP.get_or_init(|| {
            Self::from_models_dev_json(include_str!("models-dev-pricing.json"))
                .expect("embedded models-dev-pricing.json parses")
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Adds or replaces `model` (fuzzy-matchable).
    pub fn insert(&mut self, model: &str, pricing: Pricing) {
        let entry = Entry {
            pricing,
            exact_only: false,
        };
        self.entries.insert(model.to_ascii_lowercase(), entry);
    }

    /// Adds or replaces `model` for `provider` only ([`Self::price_for`]).
    pub fn insert_for(&mut self, provider: &str, model: &str, pricing: Pricing) {
        self.scoped
            .entry(provider.to_ascii_lowercase())
            .or_default()
            .insert(model, pricing);
    }

    /// This map (the `[pricing_*]` overrides) first, then the embedded table.
    pub fn price(&self, model: &str) -> Option<Pricing> {
        self.find(model).or_else(|| Self::embedded().find(model))
    }

    /// `provider`'s own price for `model` (a `[pricing_*]` with `provider`), else [`Self::price`].
    pub fn price_for(&self, provider: Option<&str>, model: &str) -> Option<Pricing> {
        provider
            .and_then(|p| self.scoped.get(&p.to_ascii_lowercase()))
            .and_then(|m| m.find(model))
            .or_else(|| self.price(model))
    }

    /// Exact key, then an exact-only key in any separator spelling, then the longest key that
    /// matches at model-name boundaries. Case-insensitive.
    pub fn find(&self, model: &str) -> Option<Pricing> {
        let model = model.to_ascii_lowercase();
        // Saengharness: a dated id is its base model, exact-only or not (no LiteLLM table here).
        if let Some(entry) = self
            .entries
            .get(&model)
            .or_else(|| self.entries.get(model_without_date_suffix(&model)))
        {
            return Some(entry.pricing);
        }
        let normalized = normalized_pricing_key(&model);
        if let Some((_, entry)) = self
            .entries
            .iter()
            .find(|(key, e)| e.exact_only && normalized_pricing_key(key) == normalized)
        {
            return Some(entry.pricing);
        }
        self.entries
            .iter()
            .filter(|(key, e)| !e.exact_only && pricing_key_matches(key, &model, &normalized))
            .max_by(|(left, _), (right, _)| {
                left.len().cmp(&right.len()).then_with(|| right.cmp(left))
            })
            .map(|(_, e)| e.pricing)
    }
}

fn pricing_key_matches(candidate: &str, model: &str, normalized_model: &str) -> bool {
    if contains_pricing_key(model, candidate) || contains_pricing_key(candidate, model) {
        return true;
    }
    let normalized_candidate = normalized_pricing_key(candidate);
    contains_pricing_key(normalized_model, &normalized_candidate)
        || contains_pricing_key(&normalized_candidate, normalized_model)
}

/// Finds `key` only where the surrounding bytes are non-alphanumeric boundaries.
fn contains_pricing_key(value: &str, key: &str) -> bool {
    value.match_indices(key).any(|(index, _)| {
        let before = index.checked_sub(1).map(|i| value.as_bytes()[i]);
        let suffix = &value[index + key.len()..];
        before.is_none_or(is_boundary) && suffix_allows_match(key, suffix)
    })
}

fn is_boundary(byte: u8) -> bool {
    !byte.is_ascii_alphanumeric()
}

fn suffix_allows_match(key: &str, suffix: &str) -> bool {
    match suffix.as_bytes().first() {
        None => true,
        Some(&separator) => is_boundary(separator) && !suffix_starts_with_version(key, suffix),
    }
}

/// `claude-opus-4` must not match `claude-opus-4-9` / `claude-opus-4.70`, but may match a
/// `-YYYYMMDD` date suffix.
fn suffix_starts_with_version(key: &str, suffix: &str) -> bool {
    if !key.as_bytes().last().is_some_and(u8::is_ascii_digit)
        || !matches!(suffix.as_bytes().first(), Some(b'-' | b'.'))
    {
        return false;
    }
    let rest = &suffix.as_bytes()[1..];
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return false;
    }
    let after = rest.get(digits).copied();
    !(digits == MODEL_DATE_SUFFIX_DIGITS && after.is_none_or(is_boundary))
}

fn normalized_pricing_key(value: &str) -> String {
    value.replace(['.', '@'], "-")
}

/// Strips a trailing `-YYYY-MM-DD` or `-YYYYMMDD` release-date suffix.
pub fn model_without_date_suffix(model: &str) -> &str {
    let bytes = model.as_bytes();
    let digits = |r: &[u8]| r.iter().all(u8::is_ascii_digit);
    if model.len() > 11 {
        let s = &bytes[model.len() - 11..];
        if s[0] == b'-'
            && digits(&s[1..5])
            && s[5] == b'-'
            && digits(&s[6..8])
            && s[8] == b'-'
            && digits(&s[9..])
        {
            return &model[..model.len() - 11];
        }
    }
    if model.len() > 9 {
        let s = &bytes[model.len() - 9..];
        if s[0] == b'-' && digits(&s[1..]) {
            return &model[..model.len() - 9];
        }
    }
    model
}
