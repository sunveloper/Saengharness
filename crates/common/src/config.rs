//! Settings: `config.toml` + env, typed getters, old-name aliases, `config migrate`.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub mod file;
pub mod keys;
pub mod legacy;
pub mod migrate;
pub mod picks;
pub mod pricing;
pub mod profiles;
pub mod repair;
pub mod write;

/// Values that read as `false` (trimmed, any case); anything else set reads as `true`.
pub const FALSY: [&str; 5] = ["0", "false", "no", "off", ""];

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// Bad file content; the message starts with the file path.
    #[error("{0}")]
    Invalid(String),
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
}

/// Where a setting's value came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Env,
    Config(PathBuf),
    Default,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Source::Env => f.write_str("env"),
            Source::Config(path) => write!(f, "{}", path.display()),
            Source::Default => f.write_str("default"),
        }
    }
}

type Env = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Settings resolved env > `config.toml` > the key default ([`keys`]).
pub struct Settings {
    env: Env,
    /// File layers, highest first.
    layers: Vec<(Source, HashMap<String, String>)>,
    /// The `config.toml` [`load`] read (present or not).
    config_file: PathBuf,
}

/// Names the layers only: values may be secrets.
impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let layers: Vec<&Source> = self.layers.iter().map(|(source, _)| source).collect();
        f.debug_struct("Settings")
            .field("layers", &layers)
            .finish_non_exhaustive()
    }
}

/// Reads `config_file` (optional); `env` is looked up per call. A leftover `config.local.toml`
/// is ignored. Old names are read from the files only, never from `env`.
pub fn load(
    config_file: &Path,
    env: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
) -> Result<Settings, ConfigError> {
    let mut layers = Vec::new();
    if let Some(values) = read_layer(config_file)? {
        layers.push((Source::Config(config_file.to_path_buf()), values));
    }
    tracing::info!(
        path = %config_file.display(),
        count = layers.len(),
        "config: loaded"
    );
    Ok(Settings {
        env: Box::new(env),
        layers,
        config_file: config_file.to_path_buf(),
    })
}

/// The process environment as a `load` env lookup.
pub fn process_env() -> impl Fn(&str) -> Option<String> + Send + Sync + 'static {
    |key: &str| std::env::var(key).ok()
}

fn read_layer(path: &Path) -> Result<Option<HashMap<String, String>>, ConfigError> {
    let entries = match file::load(path) {
        Ok(entries) => entries,
        Err(ConfigError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(err) => return Err(err),
    };
    let entries = legacy::translate(path, entries);
    Ok(Some(
        entries.into_iter().map(|e| (e.name, e.value)).collect(),
    ))
}

impl Settings {
    /// The `config.toml` path [`load`] got: sections outside the key layer (`[profile_*]`) are
    /// read from it per call.
    pub fn config_file(&self) -> &Path {
        &self.config_file
    }

    /// The set value (env, then file); `None` when unset: the key default is not applied.
    pub fn get(&self, key: impl keys::Key) -> Option<String> {
        self.lookup(key.name()).map(|(value, _)| value)
    }

    pub fn source(&self, key: impl keys::Key) -> Source {
        self.lookup(key.name())
            .map_or(Source::Default, |(_, source)| source)
    }

    /// Every `(name, value)` in the file layers, shadowed ones included (the redactor's list).
    pub fn file_values(&self) -> impl Iterator<Item = (&str, &str)> {
        self.layers.iter().flat_map(|(_, values)| {
            values
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str()))
        })
    }

    fn lookup(&self, key: &str) -> Option<(String, Source)> {
        if let Some(value) = (self.env)(key) {
            return Some((value, Source::Env));
        }
        self.layers.iter().find_map(|(source, values)| {
            values.get(key).map(|value| (value.clone(), source.clone()))
        })
    }

    /// Set-but-empty stays empty.
    pub fn str(&self, key: keys::StrKey) -> String {
        self.get(key).unwrap_or_else(|| key.default.to_string())
    }

    /// `false` for a [`FALSY`] value, `true` for any other set value.
    pub fn bool(&self, key: keys::BoolKey) -> bool {
        self.get(key).map_or(key.default, |raw| {
            !FALSY.contains(&raw.trim().to_lowercase().as_str())
        })
    }

    /// Clamped to `min..=max`; empty or unset uses the default (clamped), a bad value uses the
    /// default unclamped and warns once.
    pub fn int(&self, key: keys::IntKey, min: i64, max: i64) -> i64 {
        let (default, key) = (key.default, key.name);
        let clamp = |value: i64| value.max(min).min(max);
        let Some((raw, source)) = self.lookup(key).filter(|(raw, _)| !raw.is_empty()) else {
            return clamp(default);
        };
        match raw.trim().parse::<i64>() {
            Ok(value) => clamp(value),
            // silent-ok: logged by bad_value on the next line
            Err(_) => {
                bad_value(key, &source, "an integer", default);
                default
            }
        }
    }

    /// At least `min` (`max(minimum, value)`); empty or unset uses the default (floored),
    /// a bad value uses the default unfloored and warns once.
    pub fn float(&self, key: keys::FloatKey, min: f64) -> f64 {
        let (default, key) = (key.default, key.name);
        let floor = |value: f64| if value > min { value } else { min };
        let Some((raw, source)) = self.lookup(key).filter(|(raw, _)| !raw.is_empty()) else {
            return floor(default);
        };
        match raw.trim().parse::<f64>() {
            Ok(value) => floor(value),
            // silent-ok: logged by bad_value on the next line
            Err(_) => {
                bad_value(key, &source, "a number", default);
                default
            }
        }
    }

    /// Comma-separated, items trimmed, empty items dropped; set-but-empty is an empty list.
    pub fn list(&self, key: keys::ListKey) -> Vec<String> {
        let default = key.default;
        match self.get(key) {
            Some(raw) => raw
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(String::from)
                .collect(),
            None => default.iter().map(|item| item.to_string()).collect(),
        }
    }
}

fn bad_value(key: &str, source: &Source, kind: &str, default: impl fmt::Display) {
    warn_once(&format!("bad|{key}"), || {
        tracing::warn!(
            key,
            source = %source,
            reason = format!("not {kind}"),
            default = %default,
            "config: bad value, default used"
        );
    });
}

/// Runs `emit` (one `tracing::warn!`) the first time `tag` is seen in this process.
pub(crate) fn warn_once(tag: &str, emit: impl FnOnce()) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let first = SEEN
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(tag.to_string());
    if first {
        emit();
    }
}
