//! `saengharness config migrate`: renames old setting names in place. Only the spans of old keys
//! and old section headers change; comments, order, BOM and line endings stay byte-identical.
//! Startup repair runs the same rename for the Anvil names only ([`rename_on_boot`]).

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::ops::Range;
use std::path::Path;

use toml_edit::{Document, Item, Key, Table, Value};

use super::file::{self, Entry, syntax_error};
use super::{ConfigError, legacy, repair};

/// Last line when no file changes.
pub const NOTHING: &str = "nothing to migrate";
/// Last line of a dry run that found changes.
pub const DRY_RUN: &str = "dry run — nothing written";

const BOM: char = '\u{feff}';

/// Migrates `config_file`: one line per change, conflict or by-hand notice, then [`NOTHING`]
/// when nothing changes, or [`DRY_RUN`]. A changed file is backed up first.
pub fn run(config_file: &Path, dry_run: bool) -> Result<Vec<String>, ConfigError> {
    let raw = fs::read_to_string(config_file).map_err(|source| ConfigError::Io {
        path: config_file.to_path_buf(),
        source,
    })?;
    let (migrated, mut lines) = migrate_text(config_file, &raw)?;
    let changed = migrated != raw;
    if !changed {
        lines.push(NOTHING.to_string());
    } else if dry_run {
        lines.push(DRY_RUN.to_string());
    } else {
        repair::replace_with_backup(config_file, &migrated, &repair::now_stamp())?;
    }
    tracing::info!(
        path = %config_file.display(),
        dry_run,
        changed,
        "config: migrate"
    );
    Ok(lines)
}

/// Migrates one file's text: the new text (equal to `text` when nothing changes) and one line
/// per change, conflict or by-hand notice. A text that does not load is an error.
pub fn migrate_text(path: &Path, text: &str) -> Result<(String, Vec<String>), ConfigError> {
    rename(path, text, |_| true)
}

/// Startup repair's rename (Anvil, owner 2026-11-05): [`migrate_text`] limited to the names
/// [`legacy::renamed_on_boot`] covers (`[harness]` -> `[anvil]`, top-level `HARNESS_X` ->
/// `ANVIL_X`): the new text and one `{old} -> {new}` per rename, unprefixed. A conflict or a
/// by-hand name renames nothing there and reports nothing (the loader still reads it as the new
/// name; `config migrate` names it).
pub(crate) fn rename_on_boot(
    path: &Path,
    text: &str,
) -> Result<(String, Vec<String>), ConfigError> {
    // Every boot: a file with no old name in scope skips the rename's checks.
    let body = text.strip_prefix(BOM).unwrap_or(text);
    let any_old = Document::parse(body).is_ok_and(|doc| {
        doc.as_table()
            .iter()
            .any(|(name, _)| legacy::renamed_on_boot(name))
    });
    if !any_old {
        return Ok((text.to_string(), Vec::new()));
    }
    let (renamed, lines) = rename(path, text, legacy::renamed_on_boot)?;
    let prefix = format!("{}: ", path.display());
    let done = lines
        .iter()
        .filter_map(|line| line.strip_prefix(&prefix))
        .filter(|line| line.contains(" -> ") && !line.starts_with("conflict: "))
        .map(str::to_owned)
        .collect();
    Ok((renamed, done))
}

/// [`migrate_text`] over the old names `scope` takes (a section header or a top-level key as
/// written).
fn rename(
    path: &Path,
    text: &str,
    scope: fn(&str) -> bool,
) -> Result<(String, Vec<String>), ConfigError> {
    let body = text.strip_prefix(BOM).unwrap_or(text);
    let before = file::flatten(path, body)?;
    let doc =
        Document::parse(body).map_err(|err| syntax_error(path, body, err.message(), err.span()))?;
    let names: HashSet<String> = before.iter().map(|entry| entry.name.clone()).collect();
    let mut plan = Plan {
        path,
        names: &names,
        edits: Vec::new(),
        lines: Vec::new(),
    };
    let root = doc.as_table();
    for (name, item) in root.iter().filter(|(name, _)| scope(name)) {
        let key = root.key(name);
        match item {
            Item::Table(table) => {
                let entries: Vec<_> = table
                    .iter()
                    .filter_map(|(sub, item)| Some((sub, item.as_value()?)))
                    .collect();
                plan.section(root, name, key, &entries, table.is_dotted())?;
            }
            Item::Value(Value::InlineTable(table)) => {
                let entries: Vec<_> = table.iter().collect();
                plan.section(root, name, key, &entries, table.is_dotted())?;
            }
            Item::Value(_) => plan.top_level(name, key)?,
            // `flatten` refused arrays of tables above.
            Item::None | Item::ArrayOfTables(_) => {}
        }
    }
    let Plan {
        mut edits, lines, ..
    } = plan;
    if edits.is_empty() {
        return Ok((text.to_string(), lines));
    }
    edits.sort_by_key(|(span, _)| Reverse(span.start));
    let mut migrated = body.to_string();
    for (span, repr) in edits {
        migrated.replace_range(span, &repr);
    }
    // Safety net: the new text must load to exactly the settings the old one loads to.
    let same =
        file::flatten(path, &migrated).is_ok_and(|after| effective(before) == effective(after));
    if !same {
        return Err(ConfigError::Invalid(format!(
            "{}: cannot migrate — the result would load differently; edit it by hand",
            path.display()
        )));
    }
    if text.starts_with(BOM) {
        migrated.insert(0, BOM);
    }
    Ok((migrated, lines))
}

/// Settings as the loader reads them: old names translated (no warnings: only a check).
fn effective(entries: Vec<Entry>) -> BTreeSet<(String, String)> {
    legacy::translate_quiet(entries)
        .into_iter()
        .map(|entry| (entry.name, entry.value))
        .collect()
}

/// One file's edits (span in the BOM-less text, new repr) and output lines.
struct Plan<'a> {
    path: &'a Path,
    /// Flattened names as written, before any translation.
    names: &'a HashSet<String>,
    edits: Vec<(Range<usize>, String)>,
    lines: Vec<String>,
}

impl Plan<'_> {
    fn top_level(&mut self, name: &str, key: Option<&Key>) -> Result<(), ConfigError> {
        let Some(new) = legacy::new_name(&name.to_uppercase()) else {
            return Ok(());
        };
        if self.names.contains(&new) {
            self.line(format!(
                "conflict: {name} and {new} are both set — left both"
            ));
            return Ok(());
        }
        let span = self.span(key.and_then(Key::span))?;
        let repr = Key::new(new.as_str()).display_repr().into_owned();
        self.edits.push((span, repr));
        self.line(format!("{name} -> {new}"));
        Ok(())
    }

    /// A conflict leaves the whole old section as it is: its header cannot be renamed. A dotted
    /// old table (`old.key = …` at the root) repeats its name per key, so it is left for the owner.
    fn section(
        &mut self,
        root: &Table,
        name: &str,
        key: Option<&Key>,
        entries: &[(&str, &Value)],
        dotted: bool,
    ) -> Result<(), ConfigError> {
        let renamed = |sub: &str| legacy::new_name(&format!("{name}_{sub}").to_uppercase());
        let mut label = name;
        if let Some(new) = legacy::new_section(name) {
            if root
                .iter()
                .any(|(other, _)| other.eq_ignore_ascii_case(new))
            {
                self.line(format!(
                    "conflict: [{name}] and [{new}] are both set — left both"
                ));
                return Ok(());
            }
            let clashes: Vec<String> = entries
                .iter()
                .filter_map(|&(sub, _)| {
                    let new_name = renamed(sub)?;
                    self.names.contains(&new_name).then(|| {
                        format!("conflict: [{name}] {sub} and {new_name} are both set — left both")
                    })
                })
                .collect();
            if !clashes.is_empty() {
                clashes.into_iter().for_each(|line| self.line(line));
                return Ok(());
            }
            if !dotted {
                let span = self.span(key.and_then(Key::span))?;
                self.edits.push((span, new.to_string()));
                self.line(format!("[{name}] -> [{new}]"));
                label = new;
            }
        }
        for &(sub, _) in entries {
            // Under a header kept as written, a key can still read as an old flat name: the
            // header plus the key's first word spell an old prefix.
            if let Some(new_name) = renamed(sub).filter(|_| label == name) {
                if self.names.contains(&new_name) {
                    self.line(format!(
                        "conflict: [{name}] {sub} and {new_name} are both set — left both"
                    ));
                    continue;
                }
                self.line(format!(
                    "[{name}] {sub} reads as {new_name} — rename it by hand"
                ));
            }
        }
        Ok(())
    }

    fn span(&self, span: Option<Range<usize>>) -> Result<Range<usize>, ConfigError> {
        span.ok_or_else(|| {
            ConfigError::Invalid(format!(
                "{}: cannot migrate — the parser kept no position for an old name; edit it by hand",
                self.path.display()
            ))
        })
    }

    fn line(&mut self, line: String) {
        self.lines.push(format!("{}: {line}", self.path.display()));
    }
}
