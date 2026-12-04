//! Runtime edits of `config.toml` (dashboard panels, key entry): one value or one section per
//! call, comments and layout kept, a `<file>.bak-<stamp>` first. Values are never logged: keys
//! are secrets.

use std::fs;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use toml_edit::DocumentMut;
pub use toml_edit::Value;

use super::{ConfigError, file, repair};

/// One edit at a time in this process: two read-modify-writes at once would drop one change.
static LOCK: Mutex<()> = Mutex::new(());

/// Sets `[section] key` (top-level `key` when `section` is `None`) to `value` where the file
/// already holds a name the loader reads as it (old names included), else adds it; a new section
/// is appended. True when the file changed; the same value again writes nothing.
pub fn set(
    path: &Path,
    section: Option<&str>,
    key: &str,
    value: impl Into<Value>,
) -> Result<bool, ConfigError> {
    let value = value.into();
    let changed = edit(path, |doc| {
        repair::set_value(path, doc, section, key, &value)
    })?;
    tracing::info!(path = %path.display(), section = section.unwrap_or_default(), key, changed, "config: set");
    Ok(changed)
}

/// [`set`] of every `(section, key, value)` in one write (one backup); the loader checks only the
/// result, so a profile and the provider it names can land together.
pub fn set_all(path: &Path, entries: &[(&str, &str, Value)]) -> Result<bool, ConfigError> {
    let changed = edit(path, |doc| {
        entries.iter().try_for_each(|(section, key, value)| {
            repair::set_value(path, doc, Some(section), key, value)
        })
    })?;
    tracing::info!(path = %path.display(), entries = entries.len(), changed, "config: set all");
    Ok(changed)
}

/// Removes `[section]` (exact name); false when the file has none.
pub fn remove_section(path: &Path, section: &str) -> Result<bool, ConfigError> {
    let changed = edit(path, |doc| {
        doc.remove(section);
        Ok(())
    })?;
    tracing::info!(path = %path.display(), section, changed, "config: section removed");
    Ok(changed)
}

/// One step of [`apply`]: `(section, key)` set or removed, or a whole section dropped.
#[derive(Debug, Clone)]
pub enum Change {
    Set(String, String, Value),
    Unset(String, String),
    Drop(String),
}

/// Every change in one write (one backup); the result must also pass
/// [`super::profiles::parse`], so a panel edit never leaves a profile naming no provider.
pub fn apply(path: &Path, changes: &[Change]) -> Result<bool, ConfigError> {
    let changed = edit_checked(path, true, |doc| {
        changes.iter().try_for_each(|change| match change {
            Change::Set(section, key, value) => {
                repair::set_value(path, doc, Some(section), key, value)
            }
            Change::Unset(section, key) => {
                if let Some(table) = doc.get_mut(section).and_then(|t| t.as_table_like_mut()) {
                    table.remove(key);
                }
                Ok(())
            }
            Change::Drop(section) => {
                doc.remove(section);
                Ok(())
            }
        })
    })?;
    tracing::info!(path = %path.display(), changes = changes.len(), changed, "config: apply");
    Ok(changed)
}

fn edit(
    path: &Path,
    change: impl FnOnce(&mut DocumentMut) -> Result<(), ConfigError>,
) -> Result<bool, ConfigError> {
    edit_checked(path, false, change)
}

/// Applies `change` to the parsed file and writes the result through
/// [`repair::replace_with_backup`] when the text differs. A broken file, or a result the loader
/// (and, with `profiles`, the profile reader) would reject, fails before any write.
fn edit_checked(
    path: &Path,
    profiles: bool,
    change: impl FnOnce(&mut DocumentMut) -> Result<(), ConfigError>,
) -> Result<bool, ConfigError> {
    let _one_writer = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let raw = fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut doc = repair::parse(path, &raw)?;
    change(&mut doc)?;
    let mut text = repair::finish(&raw, &doc);
    // The blank line before a section that is now first.
    let body = repair::strip_bom(&text);
    if !repair::strip_bom(&raw).starts_with(['\r', '\n']) {
        text = format!(
            "{}{}",
            &text[..text.len() - body.len()],
            body.trim_start_matches(['\r', '\n'])
        );
    }
    if text == raw {
        return Ok(false);
    }
    file::flatten(path, repair::strip_bom(&text))?;
    if profiles {
        super::profiles::parse(path, &text)?;
    }
    repair::replace_with_backup(path, &text, &repair::now_stamp())?;
    Ok(true)
}
