//! `[pricing_<name>]` sections of `config.toml`: per-model prices (USD per 1M tokens) that beat
//! the embedded table ([`crate::usage::pricing`]). `model` names the model id a backend reports
//! (case-insensitive, fuzzy-matched like the table); `input` / `output` required, `cache_write`
//! default input x 1.25, `cache_read` input x 0.1. `0` = free (llama.cpp), not unknown.
//! Optional `provider` = a `[provider_<name>]` name: the price holds only for turns on that
//! provider (one model id, two hosts, two prices); absent = every provider.

use std::fs;
use std::path::Path;

use toml::{Table, Value};

use super::ConfigError;
use super::file::syntax_error;
use crate::usage::pricing::{Pricing, PricingMap};

pub const PRICING_PREFIX: &str = "pricing_";

/// The overrides of the embedded `config.example.toml`.
pub fn defaults() -> Result<PricingMap, ConfigError> {
    parse(
        Path::new("config.example.toml"),
        super::repair::embedded().example,
    )
}

/// [`parse`] of `path`; a missing file = no overrides.
pub fn read(path: &Path) -> Result<PricingMap, ConfigError> {
    match fs::read_to_string(path) {
        Ok(text) => parse(path, &text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(PricingMap::default()),
        Err(source) => Err(ConfigError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Other sections are skipped. Errors start with the path and name the section and key.
pub fn parse(path: &Path, text: &str) -> Result<PricingMap, ConfigError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let table: Table = text
        .parse()
        .map_err(|e: toml::de::Error| syntax_error(path, text, e.message(), e.span()))?;
    let invalid = |msg: String| ConfigError::Invalid(format!("{}: {msg}", path.display()));
    let mut map = PricingMap::default();
    for (section, value) in &table {
        if !section.starts_with(PRICING_PREFIX) {
            continue;
        }
        let Value::Table(keys) = value else {
            return Err(invalid(format!("{section} must be a section [{section}]")));
        };
        let model = keys
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .ok_or_else(|| {
                invalid(format!(
                    "[{section}] needs model: set it or remove the section"
                ))
            })?;
        let rate = |key: &str| match keys.get(key) {
            None => Ok(None),
            Some(Value::Integer(n)) if *n >= 0 => Ok(Some(*n as f64 / 1_000_000.0)),
            Some(Value::Float(f)) if *f >= 0.0 => Ok(Some(f / 1_000_000.0)),
            Some(_) => Err(invalid(format!("[{section}] {key} must be a number >= 0"))),
        };
        let required = |key: &str| {
            rate(key)?.ok_or_else(|| invalid(format!("[{section}] {key} must be a number >= 0")))
        };
        let input = required("input")?;
        let pricing = Pricing {
            input,
            output: required("output")?,
            cache_write: rate("cache_write")?.unwrap_or(input * 1.25),
            cache_read: rate("cache_read")?.unwrap_or(input * 0.1),
            ..Pricing::default()
        };
        match keys.get("provider") {
            None => map.insert(model, pricing),
            Some(Value::String(p)) if !p.trim().is_empty() => {
                map.insert_for(p.trim(), model, pricing)
            }
            Some(_) => {
                return Err(invalid(format!(
                    "[{section}] provider must be a provider name: set it or remove the key"
                )));
            }
        }
    }
    Ok(map)
}
