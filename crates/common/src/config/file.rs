//! One TOML file flattened to env-style names: top-level `KEY` and `[section] key` = `SECTION_KEY`.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::Range;
use std::path::Path;

use toml::Value;
use toml::value::{Datetime, Offset};

use super::ConfigError;

/// One flattened setting and the TOML location it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub value: String,
    pub location: String,
}

/// Reads and flattens `path`; every error message starts with the path.
pub fn load(path: &Path) -> Result<Vec<Entry>, ConfigError> {
    let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    flatten(path, &text)
}

/// Sections may hold only scalars and scalar arrays; two entries with one flattened name fail.
pub fn flatten(path: &Path, text: &str) -> Result<Vec<Entry>, ConfigError> {
    let p = path.display();
    let table: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| syntax_error(path, text, e.message(), e.span()))?;
    let mut out = Vec::new();
    let mut origin: HashMap<String, String> = HashMap::new();
    let mut push = |name: String, value: &Value, location: String| {
        if let Some(first) = origin.get(&name) {
            return Err(ConfigError::Invalid(format!(
                "{p}: {name} is defined twice — by {first} and by {location}"
            )));
        }
        let value = to_env_string(value)
            .map_err(|err| ConfigError::Invalid(format!("{p}: {location}: {err}")))?;
        origin.insert(name.clone(), location.clone());
        out.push(Entry {
            name,
            value,
            location,
        });
        Ok(())
    };
    let tables_err = |location: &str| {
        ConfigError::Invalid(format!(
            "{p}: {location} is an array of tables — sections may only hold scalar values"
        ))
    };
    for (key, value) in &table {
        let Value::Table(section) = value else {
            let location = format!("top-level key '{key}'");
            if holds_table(value) {
                return Err(tables_err(&location));
            }
            push(key.to_uppercase(), value, location)?;
            continue;
        };
        for (sub_key, sub_value) in section {
            let location = format!("[{key}] '{sub_key}'");
            if sub_value.is_table() {
                return Err(ConfigError::Invalid(format!(
                    "{p}: {location} is a table — sections may only hold scalar values \
                     (nesting deeper than one level)"
                )));
            }
            if holds_table(sub_value) {
                return Err(tables_err(&location));
            }
            push(
                format!("{key}_{sub_key}").to_uppercase(),
                sub_value,
                location,
            )?;
        }
    }
    Ok(out)
}

fn holds_table(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|items| items.iter().any(Value::is_table))
}

/// One TOML value as the string an env var would carry, bool
/// `true`/`false`, float shortest round-trip text ([`float_text`]), datetime ISO-8601, array
/// comma-joined.
pub fn to_env_string(value: &Value) -> Result<String, String> {
    Ok(match value {
        Value::String(s) => s.clone(),
        Value::Boolean(b) => b.to_string(),
        Value::Integer(i) => i.to_string(),
        Value::Float(f) => float_text(*f),
        Value::Datetime(d) => isoformat(d),
        Value::Array(items) => {
            let mut parts = Vec::with_capacity(items.len());
            for item in items {
                if !matches!(
                    item,
                    Value::String(_) | Value::Integer(_) | Value::Float(_) | Value::Boolean(_)
                ) {
                    return Err(format!(
                        "list values may only hold str/int/float/bool, got {}",
                        py_type(item)
                    ));
                }
                parts.push(to_env_string(item)?);
            }
            parts.join(",")
        }
        Value::Table(_) => {
            return Err(format!(
                "unsupported settings value type {}",
                py_type(value)
            ));
        }
    })
}

/// Type name used in error text (`str`, `int`, `float`, `bool`, `list`, `dict`, `datetime`...).
fn py_type(value: &Value) -> &'static str {
    match value {
        Value::String(_) => "str",
        Value::Integer(_) => "int",
        Value::Float(_) => "float",
        Value::Boolean(_) => "bool",
        Value::Datetime(d) => match (d.date, d.time) {
            (Some(_), Some(_)) => "datetime",
            (Some(_), None) => "date",
            _ => "time",
        },
        Value::Array(_) => "list",
        Value::Table(_) => "dict",
    }
}

/// Float text: shortest round-trip digits, exponent as `e+16` / `e-05`.
pub fn float_text(f: f64) -> String {
    if f.is_nan() {
        return "nan".into();
    }
    let text = format!("{f:?}");
    match text.split_once('e') {
        Some((mantissa, exp)) => {
            let exp: i32 = exp.parse().unwrap_or(0);
            let sign = if exp < 0 { '-' } else { '+' };
            format!("{mantissa}e{sign}{:02}", exp.abs())
        }
        None => text,
    }
}

fn isoformat(d: &Datetime) -> String {
    let mut out = String::new();
    if let Some(date) = d.date {
        let _ = write!(out, "{:04}-{:02}-{:02}", date.year, date.month, date.day); // silent-ok: write! into a String cannot fail
    }
    if let Some(time) = d.time {
        if d.date.is_some() {
            out.push('T');
        }
        let second = time.second.unwrap_or(0);
        let _ = write!(out, "{:02}:{:02}:{second:02}", time.hour, time.minute); // silent-ok: write! into a String cannot fail
        let micros = time.nanosecond.unwrap_or(0) / 1000;
        if micros != 0 {
            let _ = write!(out, ".{micros:06}"); // silent-ok: write! into a String cannot fail
        }
    }
    match d.offset {
        Some(Offset::Z) => out.push_str("+00:00"),
        Some(Offset::Custom { minutes }) => {
            let sign = if minutes < 0 { '-' } else { '+' };
            let m = minutes.unsigned_abs();
            let _ = write!(out, "{sign}{:02}:{:02}", m / 60, m % 60); // silent-ok: write! into a String cannot fail
        }
        None => {}
    }
    out
}

/// `{path}: {message} (at line L, column C)` on one line.
pub(crate) fn syntax_error(
    path: &Path,
    text: &str,
    message: &str,
    span: Option<Range<usize>>,
) -> ConfigError {
    let message = message.trim().replace('\n', " ");
    let at = span.map_or(String::new(), |span| {
        let before = text.get(..span.start).unwrap_or(text);
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        format!(" (at line {line}, column {column})")
    });
    ConfigError::Invalid(format!("{}: {message}{at}", path.display()))
}
