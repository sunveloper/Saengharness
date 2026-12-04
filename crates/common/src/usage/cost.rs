//! Turn cost from token counts, derived from ccusage `ccusage-core/src/cost.rs` @ `b40f511`
//! (MIT, Copyright (c) 2025 ryoppippi).

use super::pricing::{DEFAULT_LONG_CONTEXT_THRESHOLD, Pricing};

/// A 1h cache write bills at twice the input rate (Anthropic).
const CACHE_WRITE_1H_INPUT_MULTIPLIER: f64 = 2.0;

/// Token buckets of one request or turn. `input` is the uncached remainder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write_5m: u64,
    pub cache_write_1h: u64,
}

/// USD for `tokens` at `pricing`.
///
/// With a `long_context_threshold` the whole request switches tier once its context (input +
/// cache read + cache writes) exceeds it; otherwise `*_above` rates are marginal above 200K.
pub fn cost_usd(tokens: &Tokens, pricing: &Pricing) -> f64 {
    let write_1h = pricing.input * CACHE_WRITE_1H_INPUT_MULTIPLIER;
    let write_1h_above = pricing
        .input_above
        .map(|c| c * CACHE_WRITE_1H_INPUT_MULTIPLIER);

    if let Some(threshold) = pricing.long_context_threshold {
        let context = tokens
            .input
            .saturating_add(tokens.cache_read)
            .saturating_add(tokens.cache_write_5m)
            .saturating_add(tokens.cache_write_1h);
        let long = context > threshold;
        let rate = |base: f64, above: Option<f64>| if long { above.unwrap_or(base) } else { base };
        return tokens.input as f64 * rate(pricing.input, pricing.input_above)
            + tokens.output as f64 * rate(pricing.output, pricing.output_above)
            + tokens.cache_write_5m as f64 * rate(pricing.cache_write, pricing.cache_write_above)
            + tokens.cache_write_1h as f64 * rate(write_1h, write_1h_above)
            + tokens.cache_read as f64 * rate(pricing.cache_read, pricing.cache_read_above);
    }

    let t = DEFAULT_LONG_CONTEXT_THRESHOLD;
    tiered_cost(tokens.input, pricing.input, pricing.input_above, t)
        + tiered_cost(tokens.output, pricing.output, pricing.output_above, t)
        + tiered_cost(
            tokens.cache_write_5m,
            pricing.cache_write,
            pricing.cache_write_above,
            t,
        )
        + tiered_cost(tokens.cache_write_1h, write_1h, write_1h_above, t)
        + tiered_cost(
            tokens.cache_read,
            pricing.cache_read,
            pricing.cache_read_above,
            t,
        )
}

/// `tokens` at `base`, with the part above `threshold` at `above` when set.
pub fn tiered_cost(tokens: u64, base: f64, above: Option<f64>, threshold: u64) -> f64 {
    match above {
        Some(above) if tokens > threshold => {
            threshold as f64 * base + (tokens - threshold) as f64 * above
        }
        _ => tokens as f64 * base,
    }
}
