//! Startup repair of `config.toml`: keys and sections the embedded defaults have and the file
//! lacks are added, nothing present is touched.
//! One rename first (Anvil, owner 2026-11-05): an old `[harness]` table becomes `[anvil]`
//! ([`migrate::rename_on_boot`]).

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

use super::ConfigError;
use super::file::syntax_error;
use super::{legacy, migrate, profiles};

/// Backups kept per file (`<file>.bak-<stamp>`); older ones are deleted.
pub const BACKUPS_KEEP: usize = 5;

const BOM: char = '\u{feff}';
const EMBEDDED_LABEL: &str = "embedded config.toml";
const EXAMPLE_LABEL: &str = "config.example.toml";
/// Marks a rename in [`repair`]'s list (`[harness] -> [anvil]`); an added name never holds it.
const RENAMED: &str = " -> ";

/// True for a rename entry of [`repair`]'s list (`[harness] -> [anvil]`), false for an added key.
pub fn is_rename(change: &str) -> bool {
    change.contains(RENAMED)
}

/// Defaults built into the binary: the repo-root `config.toml` when the build had one, and
/// `config.example.toml` always. No `Debug`: the config holds secrets.
pub struct Embedded<'a> {
    pub config: Option<&'a str>,
    pub example: &'a str,
}

include!(concat!(env!("OUT_DIR"), "/embedded_config.rs"));

/// The defaults `build.rs` embedded in this binary.
pub fn embedded() -> Embedded<'static> {
    Embedded {
        config: EMBEDDED_CONFIG,
        example: include_str!(concat!(env!("OUT_DIR"), "/config.example.toml")),
    }
}

/// Startup step before [`super::load`]: repairs `config_file`, or creates it from the embedded
/// copy when missing, and logs what it did. `Err` is content the owner must fix (print it, then "Fix it and start
/// again.", exit 1); an I/O failure only warns.
pub fn bootstrap(config_file: &Path, embedded: &Embedded<'_>) -> Result<(), ConfigError> {
    let done = if config_file.exists() {
        repair(config_file, embedded, &now_stamp()).map(|changes| {
            let (renamed, added): (Vec<String>, Vec<String>) =
                changes.into_iter().partition(|c| is_rename(c));
            if !renamed.is_empty() {
                tracing::info!(
                    path = %config_file.display(),
                    renamed = %renamed.join(","),
                    count = renamed.len(),
                    "config: renamed"
                );
            }
            if !added.is_empty() {
                tracing::info!(
                    path = %config_file.display(),
                    added = %added.join(","),
                    count = added.len(),
                    "config: repaired"
                );
            }
        })
    } else {
        create(config_file, embedded).map(|()| {
            tracing::info!(
                path = %config_file.display(),
                "config: created from the embedded copy"
            )
        })
    };
    match done {
        Err(err @ ConfigError::Io { .. }) => {
            tracing::warn!(error = %err, "config: repair skipped");
            Ok(())
        }
        done => done,
    }
}

/// Renames the old Anvil names in place ([`migrate::rename_on_boot`]), then adds what `path`
/// lacks, embedded config values first, then example values; returns one `{old} -> {new}` per
/// rename, then `section.key` / `KEY` per addition. A key counts as present under any name the
/// loader reads as it, old names included. Nothing to do: the file stays byte-identical.
/// Otherwise `<path>.bak-<stamp>` (byte copy) is written first and [`BACKUPS_KEEP`] are kept.
/// A broken file or broken defaults fail before any write.
pub fn repair(
    path: &Path,
    embedded: &Embedded<'_>,
    stamp: &str,
) -> Result<Vec<String>, ConfigError> {
    let raw = fs::read_to_string(path).map_err(|source| io_error(path, source))?;
    // A broken file fails here, before any rename.
    parse(path, &raw)?;
    let (renamed, mut changes) = rename_old_names(path, &raw);
    let (text, added) = add_missing(path, &renamed, &defaults(embedded))?;
    changes.extend(added);
    if !changes.is_empty() {
        replace_with_backup(path, &text, stamp)?;
    }
    Ok(changes)
}

/// Writes the embedded config (renamed and repaired against the example), else the example;
/// never replaces an existing file.
fn create(path: &Path, embedded: &Embedded<'_>) -> Result<(), ConfigError> {
    let mut defaults = defaults(embedded);
    let (label, base) = defaults.remove(0);
    parse(Path::new(label), base)?;
    let (base, _) = rename_old_names(Path::new(label), base);
    let (text, _) = add_missing(Path::new(label), &base, &defaults)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|source| io_error(path, source))?;
    file.write_all(text.as_bytes())
        .map_err(|source| io_error(path, source))
}

/// Sets `[section] key` / top-level `key` where `doc` already holds a name the loader reads as
/// it (the new spelling first), keeping the old value's spacing and comment; else adds it as a
/// missing default is added.
pub(super) fn set_value(
    path: &Path,
    doc: &mut DocumentMut,
    section: Option<&str>,
    key: &str,
    value: &Value,
) -> Result<(), ConfigError> {
    let name = read_name(section, key);
    let mut slots: Vec<(Option<String>, String)> = Vec::new();
    for (doc_key, item) in doc.iter() {
        match item.as_table_like() {
            Some(table) => slots.extend(
                table
                    .iter()
                    .filter(|(sub_key, _)| read_name(Some(doc_key), sub_key) == name)
                    .map(|(sub_key, _)| (Some(doc_key.to_string()), sub_key.to_string())),
            ),
            None if read_name(None, doc_key) == name => slots.push((None, doc_key.to_string())),
            None => {}
        }
    }
    let spelled_new = |(section, key): &&(Option<String>, String)| {
        let flat = section
            .as_ref()
            .map_or(key.clone(), |s| format!("{s}_{key}"));
        flat.to_uppercase() == name
    };
    let mut value = value.clone();
    let slot = slots.iter().find(spelled_new).or(slots.first());
    let table: Option<&mut dyn TableLike> = match slot {
        Some((Some(section), _)) => doc.get_mut(section).and_then(Item::as_table_like_mut),
        Some((None, _)) => Some(doc.as_table_mut() as &mut dyn TableLike),
        None => None,
    };
    match (table, slot) {
        (Some(table), Some((_, slot_key))) => {
            // In place, never `insert`: on an existing key `insert` reformats the key, and the
            // key's decor holds the comment lines above it (lost on first boot, 2026-11-27).
            match table.get_mut(slot_key) {
                Some(slot) => {
                    if let Some(old) = slot.as_value() {
                        *value.decor_mut() = old.decor().clone();
                    }
                    *slot = Item::Value(value);
                }
                None => {
                    table.insert(slot_key, Item::Value(value));
                }
            }
        }
        _ => match section {
            Some(section) => {
                section_for(path, doc, section, key)?.insert(key, Item::Value(value));
            }
            None => {
                doc.insert(key, Item::Value(value));
            }
        },
    }
    Ok(())
}

/// [`migrate::rename_on_boot`], best effort: a refused rename (the result would load
/// differently) keeps the old names, which still read; it warns, never stops the boot.
fn rename_old_names(path: &Path, text: &str) -> (String, Vec<String>) {
    migrate::rename_on_boot(path, text).unwrap_or_else(|err| {
        tracing::warn!(path = %path.display(), error = %err, "config: rename skipped");
        (text.to_owned(), Vec::new())
    })
}

pub(super) fn strip_bom(text: &str) -> &str {
    text.strip_prefix(BOM).unwrap_or(text)
}

/// `(label, text)` per default, highest first.
fn defaults<'a>(embedded: &Embedded<'a>) -> Vec<(&'static str, &'a str)> {
    let mut out: Vec<_> = embedded
        .config
        .map(|config| (EMBEDDED_LABEL, config))
        .into_iter()
        .collect();
    out.push((EXAMPLE_LABEL, embedded.example));
    out
}

/// `raw` plus what `defaults` have and it lacks, and the added names; `raw` itself when
/// nothing is missing. Every text is parsed first. The result keeps `raw`'s BOM and uses CRLF
/// when `raw` has any.
fn add_missing(
    path: &Path,
    raw: &str,
    defaults: &[(&str, &str)],
) -> Result<(String, Vec<String>), ConfigError> {
    let mut doc = parse(path, raw)?;
    let defaults = defaults
        .iter()
        .map(|(label, text)| Ok((*label, parse(Path::new(label), text)?)))
        .collect::<Result<Vec<_>, ConfigError>>()?;
    let mut present = read_names(&doc);
    let mut added = Vec::new();
    for (label, default) in &defaults {
        for (key, item) in default.iter() {
            match item.as_table_like() {
                // Only the example's default pairs come back; an embedded copy's own
                // provider / profile (owner values, keys) never returns after a removal.
                Some(_) if *label != EXAMPLE_LABEL && profiles::pair_section(key) => {}
                Some(section) => {
                    for (sub_key, sub_item) in section.iter() {
                        let Some(value) = sub_item.as_value() else {
                            continue;
                        };
                        let name = read_name(Some(key), sub_key);
                        // `insert` is true when the name was missing.
                        if !legacy::retired(&name) && present.insert(name) {
                            section_for(path, &mut doc, key, sub_key)?
                                .insert(sub_key, Item::Value(value.clone()));
                            added.push(format!("{key}.{sub_key}"));
                        }
                    }
                }
                None => {
                    let Some(value) = item.as_value() else {
                        continue;
                    };
                    let name = read_name(None, key);
                    if !doc.contains_key(key) && !legacy::retired(&name) && present.insert(name) {
                        doc.insert(key, Item::Value(value.clone()));
                        added.push(key.to_string());
                    }
                }
            }
        }
    }
    if added.is_empty() {
        return Ok((raw.to_string(), added));
    }
    let text = finish(raw, &doc);
    parse(path, &text)?;
    Ok((text, added))
}

/// `doc` as text with `raw`'s BOM and line endings.
pub(super) fn finish(raw: &str, doc: &DocumentMut) -> String {
    // ponytail: a file mixing LF and CRLF comes out all CRLF.
    let mut text = doc.to_string().replace("\r\n", "\n");
    if raw.contains("\r\n") {
        text = text.replace('\n', "\r\n");
    }
    if raw.starts_with(BOM) {
        text.insert(0, BOM);
    }
    text
}

pub(super) fn parse(path: &Path, text: &str) -> Result<DocumentMut, ConfigError> {
    let text = strip_bom(text);
    text.parse::<DocumentMut>()
        .map_err(|e| syntax_error(path, text, e.message(), e.span()))
}

/// Every flattened name the loader reads from `doc`, old names as their new names.
fn read_names(doc: &DocumentMut) -> HashSet<String> {
    let mut names = HashSet::new();
    for (key, item) in doc.iter() {
        match item.as_table_like() {
            Some(section) => {
                names.extend(
                    section
                        .iter()
                        .map(|(sub_key, _)| read_name(Some(key), sub_key)),
                );
            }
            None => {
                names.insert(read_name(None, key));
            }
        }
    }
    names
}

/// The name the loader reads for `[section] key` / top-level `key`.
fn read_name(section: Option<&str>, key: &str) -> String {
    let flat = match section {
        Some(section) => format!("{section}_{key}"),
        None => key.to_string(),
    }
    .to_uppercase();
    legacy::new_name(&flat).unwrap_or(flat)
}

/// The table a missing `[name] sub_key` goes into: the file's section the loader reads as
/// `[name]` (exact new name first, else an old name), else a new section under the new name,
/// appended after the file's closing comments.
fn section_for<'d>(
    path: &Path,
    doc: &'d mut DocumentMut,
    name: &str,
    sub_key: &str,
) -> Result<&'d mut dyn TableLike, ConfigError> {
    let wanted = legacy::new_section(name).unwrap_or(name);
    let reads_as_wanted = |key: &str| {
        legacy::new_section(key)
            .unwrap_or(key)
            .eq_ignore_ascii_case(wanted)
    };
    let sections: Vec<&str> = doc
        .iter()
        .filter(|(key, item)| item.is_table_like() && reads_as_wanted(key))
        .map(|(key, _)| key)
        .collect();
    let target = sections
        .iter()
        .find(|key| **key == wanted)
        .or(sections.first())
        .map_or(wanted, |key| key)
        .to_string();
    if !doc.contains_key(&target) {
        let mut table = Table::new();
        let closing = doc.trailing().as_str().unwrap_or_default().trim_end(); // silent-ok: Option from toml_edit trailing text; empty is the normal case
        if !closing.trim_start().is_empty() {
            table.decor_mut().set_prefix(format!("{closing}\n\n"));
            doc.set_trailing("");
        }
        doc.insert(&target, Item::Table(table));
    }
    doc.get_mut(&target)
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| {
            ConfigError::Invalid(format!(
                "{}: {target} is not a section — cannot add {name}.{sub_key}",
                path.display()
            ))
        })
}

/// Copies `path` to `<path>.bak-<stamp>`, swaps `text` in through `<path>.tmp`, then keeps the
/// newest [`BACKUPS_KEEP`] backups.
pub(crate) fn replace_with_backup(path: &Path, text: &str, stamp: &str) -> Result<(), ConfigError> {
    let backup = with_suffix(path, &format!(".bak-{stamp}"));
    fs::copy(path, &backup).map_err(|source| io_error(&backup, source))?;
    let tmp = with_suffix(path, ".tmp");
    if let Err(source) = fs::write(&tmp, text).and_then(|()| fs::rename(&tmp, path)) {
        if let Err(e) = fs::remove_file(&tmp)
            && e.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(path = %tmp.display(), error = %e, "config: tmp file not removed");
        }
        return Err(io_error(path, source));
    }
    if let Err(err) = prune_backups(path) {
        tracing::warn!(path = %path.display(), error = %err, "config: old backups not pruned");
    }
    Ok(())
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Deletes all but the newest [`BACKUPS_KEEP`] `<file>.bak-*` beside `path`; stamps sort by age.
fn prune_backups(path: &Path) -> io::Result<()> {
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let prefix = format!(
        "{}.bak-",
        path.file_name().unwrap_or_default().to_string_lossy() // silent-ok: Option::file_name of a path without a name; empty prefix is the fallback
    );
    let mut backups = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            backups.push(entry.path());
        }
    }
    backups.sort();
    let excess = backups.len().saturating_sub(BACKUPS_KEEP);
    for old in &backups[..excess] {
        fs::remove_file(old)?;
    }
    Ok(())
}

/// `YYYYMMDD-HHMMSS` (UTC) for a Unix time.
pub fn stamp(unix_secs: u64) -> String {
    let (year, month, day) = civil_from_days(unix_secs / 86_400);
    let secs = unix_secs % 86_400;
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        secs / 3_600,
        secs / 60 % 60,
        secs % 60
    )
}

pub(crate) fn now_stamp() -> String {
    stamp(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs()),
    )
}

/// Gregorian `(year, month, day)` for days since 1970-01-01 (H. Hinnant's `civil_from_days`).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + u64::from(month <= 2), month, day)
}

fn io_error(path: &Path, source: io::Error) -> ConfigError {
    ConfigError::Io {
        path: path.to_path_buf(),
        source,
    }
}
