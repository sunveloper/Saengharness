//! Old setting names read under their new names (legacy aliases). Old names come from files only, never env; the new name wins.

use std::collections::HashMap;
use std::path::Path;

use super::file::Entry;
use super::warn_once;

/// The Anvil rename (owner 2026-11-05): the backend `harness` became `anvil`, so its config
/// table `[harness]` became `[anvil]` (flat `HARNESS_X` = `ANVIL_X`). Startup repair renames
/// these in the file itself ([`renamed_on_boot`]); the engine's own env (`HARNESS_VISION`,
/// `HARNESS_LOG_LEVEL`) keeps its name.
const HARNESS_SECTION: (&str, &str) = ("harness", "anvil");
const HARNESS_PREFIX: (&str, &str) = ("HARNESS_", "ANVIL_");

/// Old flattened-name prefix and its new spelling; covers `[section] key` and top-level `KEY`.
pub const PREFIXES: [(&str, &str); 1] = [HARNESS_PREFIX];

/// Old `[section]` header and its new name.
pub const SECTIONS: [(&str, &str); 1] = [HARNESS_SECTION];

/// Old whole flattened name and its new one (`[anvil] openai_vision` -> `[anvil] vision`); a
/// [`PREFIXES`] rename applies first, so `[harness] openai_vision` reads as `ANVIL_VISION` too.
pub const NAMES: [(&str, &str); 1] = [("ANVIL_OPENAI_VISION", "ANVIL_VISION")];

/// Obsolete flattened names (the z.ai flat keys, now `[provider_zai]` + `[profile_glm53flash]`),
/// current spelling ([`retired`] matches the old `HARNESS_` spelling too): repair never adds them
/// back from an embedded config; the boot profile migration (`bot::profiles::migrate_flat`)
/// moves their values, then removes them.
pub const RETIRED: [&str; 3] = [
    "ANVIL_OPENAI_BASE_URL",
    "ANVIL_OPENAI_API_KEY",
    "ANVIL_OPENAI_MODEL",
];

/// Obsolete top-level DeepSeek key (owner, 2026-10-26; now `[provider_deepseek] api_key`):
/// repair never adds it back; boot (`bot::profiles::seed`) moves its value over the provider
/// key, then removes it.
pub const RETIRED_DEEPSEEK: &str = "DEEPSEEK_API_KEY";

/// Obsolete dashboard 🧩 Sub agent picks (owner 2026-11-28, docs/designs/sub-agent-model-selection.md:
/// the orchestrator's `set_sub_agent_models` card replaced them): repair never adds them back; a
/// leftover in `config.toml` is ignored (nothing reads it). Kept apart from [`RETIRED`], whose
/// three z.ai values `bot::profiles::migrate_flat` moves together.
pub const RETIRED_SUB_AGENT: [&str; 2] = ["ANVIL_SUB_AGENT_PROFILE", "ANVIL_SUB_AGENT_EFFORT"];

/// Obsolete `!lead` settings (owner 2026-12-04, docs/designs/remove-lead.md: the `!lead` feature is
/// deleted): `[lead] worktrees|goldfish_max|review_rounds` and `[saengharness] sub_failure_cap`.
/// Repair never adds them back; a leftover in `config.toml` is ignored (nothing reads it).
pub const RETIRED_LEAD: [&str; 4] = [
    "LEAD_WORKTREES",
    "LEAD_GOLDFISH_MAX",
    "LEAD_REVIEW_ROUNDS",
    "SAENGHARNESS_SUB_FAILURE_CAP",
];

/// Obsolete observer-LLM settings (docs/designs/obs-marker.md: the observer chain is deleted,
/// turns record through the `SAENGHARNESS_OBS` marker): `[memory] llm_timeout_ms|observer_max_output_tokens`.
/// Repair never adds them back; a leftover in `config.toml` is ignored (nothing reads it).
pub const RETIRED_MEMORY: [&str; 2] =
    ["MEMORY_LLM_TIMEOUT_MS", "MEMORY_OBSERVER_MAX_OUTPUT_TOKENS"];

/// True for a [`RETIRED`], [`RETIRED_SUB_AGENT`], [`RETIRED_LEAD`], [`RETIRED_MEMORY`] or
/// [`RETIRED_DEEPSEEK`] name, any case, old spellings included.
pub fn retired(flat: &str) -> bool {
    let (flat, _) = resolve(&flat.to_ascii_uppercase());
    RETIRED
        .iter()
        .chain(&RETIRED_SUB_AGENT)
        .chain(&RETIRED_LEAD)
        .chain(&RETIRED_MEMORY)
        .chain([&RETIRED_DEEPSEEK])
        .any(|r| r.eq_ignore_ascii_case(&flat))
}

/// New flattened name for an old one (`HARNESS_X` -> `ANVIL_X`, then [`NAMES`]).
pub fn new_name(flat: &str) -> Option<String> {
    let (name, renames) = resolve(flat);
    (renames > 0).then_some(name)
}

/// The current name of `flat` and how many renames lead there (`HARNESS_OPENAI_VISION` ->
/// `ANVIL_OPENAI_VISION` -> `ANVIL_VISION` = 2); a current name is itself with 0.
fn resolve(flat: &str) -> (String, usize) {
    let prefixed = PREFIXES.iter().find_map(|(old, new)| {
        flat.strip_prefix(old)
            .filter(|rest| !rest.is_empty())
            .map(|rest| format!("{new}{rest}"))
    });
    let renames = usize::from(prefixed.is_some());
    let name = prefixed.unwrap_or_else(|| flat.to_owned());
    match NAMES
        .iter()
        .find(|(old, _)| old.eq_ignore_ascii_case(&name))
    {
        Some((_, new)) => ((*new).to_owned(), renames + 1),
        None => (name, renames),
    }
}

/// New name for an old `[section]` header, matched case-insensitively.
pub fn new_section(name: &str) -> Option<&'static str> {
    SECTIONS
        .iter()
        .find(|(old, _)| old.eq_ignore_ascii_case(name))
        .map(|(_, new)| *new)
}

/// The spellings of `section` the loader reads: itself, then each old name of it
/// (`anvil` -> `anvil`, `harness`).
pub fn spellings(section: &str) -> Vec<&str> {
    let olds = SECTIONS.iter().filter(|(_, new)| *new == section);
    std::iter::once(section)
        .chain(olds.map(|(old, _)| *old))
        .collect()
}

/// True for an old name startup repair renames in the file (an old `[section]` header or a
/// top-level flat key, any case): covers every old name.
pub fn renamed_on_boot(old: &str) -> bool {
    let (section, prefix) = (HARNESS_SECTION.0, HARNESS_PREFIX.0);
    old.eq_ignore_ascii_case(section)
        || old
            .get(..prefix.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// Renames old names in one file's entries, one warning per old key.
pub(crate) fn translate(path: &Path, entries: Vec<Entry>) -> Vec<Entry> {
    translate_with(Some(path), entries)
}

/// [`translate`] without the warnings (the startup rename's own check).
pub(crate) fn translate_quiet(entries: Vec<Entry>) -> Vec<Entry> {
    translate_with(None, entries)
}

/// The newest spelling of each name wins: the name itself, else the old one with the fewest
/// renames (`[harness] vision` before `[harness] openai_vision`); old spellings that tie are all
/// kept, as before. Warns once per old key when `path` is set.
fn translate_with(path: Option<&Path>, entries: Vec<Entry>) -> Vec<Entry> {
    let resolved: Vec<(String, usize)> = entries.iter().map(|e| resolve(&e.name)).collect();
    let mut newest: HashMap<String, usize> = HashMap::new();
    for (name, renames) in &resolved {
        let fewest = newest.entry(name.clone()).or_insert(*renames);
        *fewest = (*fewest).min(*renames);
    }
    let mut out = Vec::with_capacity(entries.len());
    for (mut entry, (new, renames)) in entries.into_iter().zip(resolved) {
        if renames == 0 {
            out.push(entry);
            continue;
        }
        let shadowed = newest.get(&new).is_some_and(|fewest| *fewest < renames);
        if let Some(path) = path {
            let (p, location) = (path.display(), &entry.location);
            warn_once(&format!("name|{}", entry.name), || {
                if shadowed {
                    tracing::warn!(
                        path = %p,
                        location = %location,
                        new = %new,
                        "config: old name ignored, new name also set"
                    );
                } else {
                    tracing::warn!(
                        path = %p,
                        location = %location,
                        new = %new,
                        "config: old name read as new, `saengharness config migrate` renames it"
                    );
                }
            });
        }
        if !shadowed {
            entry.name = new;
            out.push(entry);
        }
    }
    out
}
