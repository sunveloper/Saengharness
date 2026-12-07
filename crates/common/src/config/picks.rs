//! Runtime picks: the `config.toml` keys the running bot writes itself (dashboard selects, the key
//! card), listed once in [`RUNTIME_PICKS`], and [`carry`]: the reinstall step that copies them
//! from the old installed file into the text install seeds it with, so a reinstall from the repo
//! copy never resets them (owner 2026-11-01). docs/config.md#runtime-picks.

use std::fmt;
use std::path::Path;

use toml_edit::{DocumentMut, Item};

use super::profiles::{ANVIL_SECTION, DEFAULT_PROFILE, LAST_PROFILE_KEY, PROFILE_PREFIX};
use super::{ConfigError, legacy, repair};

/// How a pick moves into the new text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// A non-empty old value replaces the new one (the owner's selection).
    Always,
    /// Only into a blank or missing new value: a key the repo copy sets wins (secrets).
    FillBlank,
}

/// One runtime-written key: `section` is exact, or a prefix when it ends in `*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pick {
    pub section: &'static str,
    pub key: &'static str,
    pub mode: Mode,
    /// The value names a `[profile_<value>]` the new text must have.
    pub names_profile: bool,
}

impl fmt::Display for Pick {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.section, self.key)
    }
}

impl Pick {
    /// An old spelling of the section (`[harness]`) matches its current name (`[anvil]`).
    fn matches(&self, section: &str) -> bool {
        match self.section.strip_suffix('*') {
            Some(prefix) => section.starts_with(prefix),
            None => current(section) == self.section,
        }
    }
}

/// The current name of a section (`harness` -> `anvil`); other names are themselves.
fn current(section: &str) -> &str {
    legacy::new_section(section).unwrap_or(section)
}

const fn pick(section: &'static str, key: &'static str, mode: Mode, names_profile: bool) -> Pick {
    Pick {
        section,
        key,
        mode,
        names_profile,
    }
}

/// Every key a runtime writer sets: `Profiles::set_default` / `set_provider` / `set_effort`
/// (dashboard 🏢 🧮 ⚡), `system_prompts::set_pick` (dashboard 📝), the key
/// card (`api_key`) and `vendored::install` (`[craft]` / `[rea]` / `[computer]` / `[rust_anything] command` = the
/// extracted copies;
/// 2026-11-04: a reinstall seeded the PATH form back and the craft tools died with `program not
/// found on PATH`). Boot migrations (`profiles::seed`, `migrate_flat`, `seed_peak`) rerun each
/// boot; the ⚙️ profile panel's section edits are owner edits of the file itself, not picks.
/// `bot` test `every_profiles_writer_key_is_a_runtime_pick` pins the writers to this list.
pub const RUNTIME_PICKS: [Pick; 9] = [
    pick(ANVIL_SECTION, DEFAULT_PROFILE, Mode::Always, true),
    pick(ANVIL_SECTION, "system_prompt", Mode::Always, false),
    pick("provider_*", LAST_PROFILE_KEY, Mode::Always, true),
    pick("provider_*", "api_key", Mode::FillBlank, false),
    pick("profile_*", "effort", Mode::Always, false),
    pick("craft", "command", Mode::Always, false),
    pick("rea", "command", Mode::Always, false),
    pick("computer", "command", Mode::Always, false),
    pick("rust_anything", "command", Mode::Always, false),
];

/// `[section] key` is in [`RUNTIME_PICKS`].
pub fn covers(section: &str, key: &str) -> bool {
    RUNTIME_PICKS
        .iter()
        .any(|p| p.key == key && p.matches(section))
}

/// What [`carry`] did, `[section] key` per entry (values never: `api_key` is a secret).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub carried: Vec<String>,
    /// With the reason: `section gone` (removed from the new text, never resurrected),
    /// `profile gone` (the value names a profile the new text lacks).
    pub skipped: Vec<(String, &'static str)>,
}

/// `new` (the text install seeds the installed file with) plus every non-empty
/// [`RUNTIME_PICKS`] value of `old` (the installed file before the seed) whose section the new
/// text still has; layout, comments and line endings of `new` kept; `new` itself when nothing
/// moves. A section counts under any spelling the loader reads (`[harness]` = `[anvil]`) and is
/// reported under its current name. `Err` = either text does not parse (the message names which).
pub fn carry(old: &str, new: &str) -> Result<(String, Report), ConfigError> {
    let old_doc = repair::parse(Path::new("installed config.toml"), old)?;
    let new_path = Path::new("new config.toml");
    let mut doc = repair::parse(new_path, new)?;
    let mut report = Report::default();
    for pick in &RUNTIME_PICKS {
        for (section, item) in old_doc.iter().filter(|(s, _)| pick.matches(s)) {
            if shadowed(&old_doc, section, pick.key) {
                continue;
            }
            let Some(value) = item
                .as_table_like()
                .and_then(|t| t.get(pick.key))
                .and_then(Item::as_value)
                .filter(|v| v.as_str().is_none_or(|s| !s.trim().is_empty()))
            else {
                continue;
            };
            let section = current(section);
            let name = format!("[{section}] {}", pick.key);
            let target = legacy::spellings(section)
                .into_iter()
                .find_map(|s| doc.get(s).and_then(Item::as_table_like));
            let Some(target) = target else {
                report.skipped.push((name, "section gone"));
                continue;
            };
            let current = target.get(pick.key).and_then(Item::as_value);
            let blank = current.is_none_or(|v| v.as_str().is_some_and(|s| s.trim().is_empty()));
            if pick.mode == Mode::FillBlank && !blank {
                continue;
            }
            if current.map(|v| v.to_string().trim().to_owned())
                == Some(value.to_string().trim().to_owned())
            {
                continue;
            }
            let wanted = value.as_str().map(str::trim).unwrap_or_default(); // silent-ok: a non-string pick names no profile
            if pick.names_profile && !has_profile(&doc, wanted) {
                report.skipped.push((name, "profile gone"));
                continue;
            }
            let mut value = value.clone();
            *value.decor_mut() = Default::default();
            repair::set_value(new_path, &mut doc, Some(section), pick.key, &value)?;
            report.carried.push(name);
        }
    }
    if report.carried.is_empty() {
        return Ok((new.to_owned(), report));
    }
    let text = repair::finish(new, &doc);
    repair::parse(new_path, &text)?;
    Ok((text, report))
}

/// The loader reads the current spelling first: an old-spelled section's `key` (`[harness]`)
/// does not count when the current one (`[anvil]`) holds it too, whatever the file order.
fn shadowed(doc: &DocumentMut, section: &str, key: &str) -> bool {
    let now = current(section);
    now != section
        && doc
            .get(now)
            .and_then(Item::as_table_like)
            .is_some_and(|table| table.contains_key(key))
}

fn has_profile(doc: &DocumentMut, name: &str) -> bool {
    doc.get(&format!("{PROFILE_PREFIX}{name}"))
        .is_some_and(Item::is_table_like)
}
