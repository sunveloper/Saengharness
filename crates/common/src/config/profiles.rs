//! `[provider_<name>]` (URL + key) and `[profile_<name>]` (provider + model + effort) sections of
//! `config.toml`; either takes an optional [`NAME_KEY`] display label, so a provider or model the
//! code does not know still shows a readable name. Read from the file on each call, since [`super::write`] changes them at runtime;
//! env never overrides them. The default `[provider_*]` / `[profile_*]` sections of
//! `config.example.toml` (`deepseek`, `llamacpp`, `zai` + `glm53*`, `cc` + `cc*`) are the [`defaults`]; startup repair adds any of them the file lacks,
//! never a pair from the embedded `config.toml` ([`pair_section`]).

use std::fmt;
use std::fs;
use std::path::Path;

use toml::{Table, Value};

use super::ConfigError;
use super::file::syntax_error;
use super::legacy;

pub const PROVIDER_PREFIX: &str = "provider_";
pub const PROFILE_PREFIX: &str = "profile_";
/// `[anvil] default_profile`: the profile a thread without a pin runs. The old `[harness]`
/// header still reads ([`legacy::SECTIONS`]); startup repair renames it.
pub const ANVIL_SECTION: &str = "anvil";
pub const DEFAULT_PROFILE: &str = "default_profile";
/// `[provider_*] peak`: the peak windows of every day (ICT), `"HH:MM-HH:MM,..."`.
pub const PEAK_KEY: &str = "peak";
/// `[provider_*] efforts`: `"low,medium,..."`, the levels the dashboard's ⚡ select offers.
pub const EFFORTS_KEY: &str = "efforts";
/// `[provider_*] last_profile`: written by the dashboard; a provider pick restores it.
pub const LAST_PROFILE_KEY: &str = "last_profile";
/// `[provider_*]` / `[profile_*] name`: the display name every renderer shows instead of the
/// section's key / the `model` id (owner 2026-11-11). Absent or blank = the built-in name.
pub const NAME_KEY: &str = "name";
/// `[profile_*] tier`: a non-negative integer, higher = stronger, compared only between profiles of
/// one provider (the orchestrator's sub-agent ceiling); absent or blank = `None` (untiered).
pub const TIER_KEY: &str = "tier";
/// `orchestrator = false` in a `[profile_*]`: threads on it run Direct, whatever `[orchestrator] enabled` says.
pub const ORCHESTRATOR_KEY: &str = "orchestrator";
/// Every effort level, weakest first; each `[provider_*] efforts` ladder is an ordered subset.
pub const EFFORT_ORDER: [&str; 6] = ["low", "medium", "high", "xhigh", "max", "ultra"];

/// The index of `level` (trimmed, ASCII case-insensitive) in [`EFFORT_ORDER`]; unknown = `None`.
pub fn effort_rank(level: &str) -> Option<usize> {
    let level = level.trim();
    EFFORT_ORDER
        .iter()
        .position(|e| e.eq_ignore_ascii_case(level))
}

/// `[provider_*] peak_mon`..`peak_sun`: that day's windows, overriding [`PEAK_KEY`]; `""` = none.
pub const PEAK_DAY_KEYS: [&str; 7] = [
    "peak_mon", "peak_tue", "peak_wed", "peak_thu", "peak_fri", "peak_sat", "peak_sun",
];

/// A peak window in minutes after local midnight: start inclusive, end exclusive (max 1440).
pub type Window = (u16, u16);
/// Windows per weekday, Monday first.
pub type Week = [Vec<Window>; 7];

/// An OpenAI-compatible endpoint. `api_key` may be empty (a local server). `display` is its
/// [`NAME_KEY`]. `Debug` hides the key.
#[derive(Clone, PartialEq, Eq)]
pub struct Provider {
    pub name: String,
    pub display: Option<String>,
    pub base_url: String,
    pub api_key: String,
    /// The peak gate's windows; `None` = no peak key in the section (never asks).
    pub peak: Option<Week>,
    /// [`EFFORTS_KEY`]: the effort levels its models take, in ladder order; empty = no effort pick.
    pub efforts: Vec<String>,
    /// [`LAST_PROFILE_KEY`]: the profile the dashboard last picked on it; blank = `None`.
    pub last_profile: Option<String>,
}

impl fmt::Debug for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let key = if self.api_key.is_empty() { "" } else { "<set>" };
        f.debug_struct("Provider")
            .field("name", &self.name)
            .field("display", &self.display)
            .field("base_url", &self.base_url)
            .field("api_key", &key)
            .field("peak", &self.peak)
            .field("efforts", &self.efforts)
            .field("last_profile", &self.last_profile)
            .finish()
    }
}

/// What a harness thread runs. `effort` empty in the file = `None`. `context_tokens` = the
/// model's context window (`SAENGHARNESS_CONTEXT_TOKENS`); absent = the harness default (400k).
/// `max_output_tokens` = the `max_tokens` cap (`SAENGHARNESS_MAX_OUTPUT_TOKENS`); absent = 131072.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    /// [`NAME_KEY`]: the model's display name; absent = the built-in one, else the `model` id.
    pub display: Option<String>,
    pub provider: String,
    pub model: String,
    pub effort: Option<String>,
    pub context_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    /// [`TIER_KEY`]; `None` = untiered.
    pub tier: Option<u32>,
    /// [`ORCHESTRATOR_KEY`]; absent = `true`.
    pub orchestrator: bool,
}

/// Every provider and profile, in file order, and `[anvil] default_profile` as the file holds
/// it now (`None` = no such key; panels write it at runtime, so the boot `Settings` go stale).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalog {
    pub providers: Vec<Provider>,
    pub profiles: Vec<Profile>,
    pub default_profile: Option<String>,
}

/// The DeepSeek API host: a provider on it is the DeepSeek key for `!balance` and the observer.
pub const DEEPSEEK_HOST: &str = "api.deepseek.com";

impl Catalog {
    /// The first provider with a non-blank `api_key` whose `(name, host of base_url)` matches.
    pub fn keyed(&self, matches: impl Fn(&str, &str) -> bool) -> Option<&Provider> {
        self.providers
            .iter()
            .find(|p| !p.api_key.trim().is_empty() && matches(&p.name, &host(&p.base_url)))
    }
}

/// The host of a URL, lowercase, without scheme, port or path.
pub fn host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    host.split(':')
        .next()
        .unwrap_or(host)
        .trim()
        .to_ascii_lowercase()
}

/// True for a `provider_*` / `profile_*` section.
pub(crate) fn pair_section(section: &str) -> bool {
    section.starts_with(PROVIDER_PREFIX) || section.starts_with(PROFILE_PREFIX)
}

/// The providers and profiles of the embedded `config.example.toml`.
pub fn defaults() -> Result<Catalog, ConfigError> {
    parse(
        Path::new("config.example.toml"),
        super::repair::embedded().example,
    )
}

/// [`parse`] of `path`.
pub fn read(path: &Path) -> Result<Catalog, ConfigError> {
    let text = fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse(path, &text)
}

/// Other sections are skipped, unknown keys too. Every error starts with the path and names the
/// section: a missing or empty `base_url` / `provider` / `model`, a non-string value (a `name`
/// too), a
/// `context_tokens` / `max_output_tokens` that is not a positive integer, a `tier` that is not a
/// non-negative integer (blank string = none), an empty name, a profile naming no provider
/// section.
pub fn parse(path: &Path, text: &str) -> Result<Catalog, ConfigError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let table: Table = text
        .parse()
        .map_err(|e: toml::de::Error| syntax_error(path, text, e.message(), e.span()))?;
    let invalid = |msg: String| ConfigError::Invalid(format!("{}: {msg}", path.display()));
    let mut catalog = Catalog::default();
    // `[anvil]` first, then the old `[harness]`, per key (the loader's rule).
    for section in legacy::spellings(ANVIL_SECTION) {
        let Some(Value::Table(anvil)) = table.get(section) else {
            continue;
        };
        let pin = |key: &str| {
            string(section, anvil, key)
                .map_err(invalid)
                .map(|v| v.map(|v| v.trim().to_string()))
        };
        if catalog.default_profile.is_none() {
            catalog.default_profile = pin(DEFAULT_PROFILE)?;
        }
    }
    for (section, value) in &table {
        let provider = section.strip_prefix(PROVIDER_PREFIX);
        let Some(name) = provider.or(section.strip_prefix(PROFILE_PREFIX)) else {
            continue;
        };
        let Value::Table(keys) = value else {
            return Err(invalid(format!("{section} must be a section [{section}]")));
        };
        if name.is_empty() {
            return Err(invalid(format!(
                "[{section}] needs a name: rename it [{section}<name>]"
            )));
        }
        let field = |key: &str| string(section, keys, key).map_err(invalid);
        let required = |key: &str| {
            field(key)?.filter(|v| !v.is_empty()).ok_or_else(|| {
                invalid(format!(
                    "[{section}] needs {key}: set it or remove the section"
                ))
            })
        };
        let positive = |key: &str| match keys.get(key) {
            None => Ok(None),
            Some(Value::Integer(n)) if *n > 0 => Ok(Some(*n as u64)),
            Some(_) => Err(invalid(format!(
                "[{section}] {key} must be a positive integer"
            ))),
        };
        if provider.is_some() {
            catalog.providers.push(Provider {
                name: name.to_string(),
                display: field(NAME_KEY)?
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty()),
                base_url: required("base_url")?,
                api_key: field("api_key")?.unwrap_or_default(), // silent-ok: no api_key = a keyless provider
                peak: peak_week(section, keys).map_err(invalid)?,
                efforts: field(EFFORTS_KEY)?
                    .unwrap_or_default() // silent-ok: no efforts key = no effort pick
                    .split(',')
                    .map(str::trim)
                    .filter(|e| !e.is_empty())
                    .map(str::to_string)
                    .collect(),
                last_profile: field(LAST_PROFILE_KEY)?
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty()),
            });
        } else {
            catalog.profiles.push(Profile {
                name: name.to_string(),
                display: field(NAME_KEY)?
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty()),
                provider: required("provider")?,
                model: required("model")?,
                effort: field("effort")?.filter(|v| !v.is_empty()),
                context_tokens: positive("context_tokens")?,
                max_output_tokens: positive("max_output_tokens")?,
                tier: match keys.get(TIER_KEY) {
                    None => None,
                    Some(Value::String(s)) if s.trim().is_empty() => None,
                    Some(Value::Integer(n)) if u32::try_from(*n).is_ok() => Some(*n as u32),
                    Some(_) => {
                        return Err(invalid(format!(
                            "[{section}] {TIER_KEY} must be a non-negative integer"
                        )));
                    }
                },
                orchestrator: match keys.get(ORCHESTRATOR_KEY) {
                    None => true,
                    Some(Value::Boolean(b)) => *b,
                    Some(_) => {
                        return Err(invalid(format!(
                            "[{section}] {ORCHESTRATOR_KEY} must be true or false"
                        )));
                    }
                },
            });
        }
    }
    for profile in &catalog.profiles {
        if !catalog.providers.iter().any(|p| p.name == profile.provider) {
            return Err(invalid(format!(
                "[{PROFILE_PREFIX}{}] provider = \"{}\": no [{PROVIDER_PREFIX}{}] section",
                profile.name, profile.provider, profile.provider
            )));
        }
    }
    Ok(catalog)
}

/// The section's [`PEAK_KEY`] / [`PEAK_DAY_KEYS`] as a [`Week`]; `None` when it has none.
fn peak_week(section: &str, keys: &Table) -> Result<Option<Week>, String> {
    let windows = |key: &str| -> Result<Option<Vec<Window>>, String> {
        string(section, keys, key)?
            .map(|text| parse_windows(&text).map_err(|e| format!("[{section}] {key}: {e}")))
            .transpose()
    };
    let every_day = windows(PEAK_KEY)?;
    let mut week = Week::default();
    let mut any = every_day.is_some();
    for (day, key) in PEAK_DAY_KEYS.iter().enumerate() {
        let own = windows(key)?;
        any |= own.is_some();
        week[day] = own.or_else(|| every_day.clone()).unwrap_or_default(); // silent-ok: no key that day = no window
    }
    Ok(any.then_some(week))
}

/// `"HH:MM-HH:MM, ..."` (blank = none); each start before its end, `24:00` only as an end.
pub fn parse_windows(text: &str) -> Result<Vec<Window>, String> {
    let minute = |t: &str| -> Option<u16> {
        let (h, m) = t.trim().split_once(':')?;
        let (h, m): (u16, u16) = (h.parse().ok()?, m.parse().ok()?); // silent-ok: None becomes the window error below
        (m < 60 && h * 60 + m <= 1440).then_some(h * 60 + m)
    };
    text.split(',')
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(|w| {
            w.split_once('-')
                .and_then(|(a, b)| Some((minute(a)?, minute(b)?)))
                .filter(|(a, b)| a < b)
                .ok_or_else(|| format!("window {w:?} must be HH:MM-HH:MM with the start before the end (00:00-24:00)"))
        })
        .collect()
}

fn string(section: &str, keys: &Table, key: &str) -> Result<Option<String>, String> {
    match keys.get(key) {
        None => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(format!("[{section}] {key} must be a string")),
    }
}
