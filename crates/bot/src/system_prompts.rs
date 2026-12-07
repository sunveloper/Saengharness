//! Per-model system prompt files (design docs/designs/model-system-prompts.md D1, D2, D4):
//! `assets/system-prompts/*.md` embedded at build time ([`crate::system_prompt_pack`]), the one
//! resolver of `[anvil] system_prompt` (the file name a NEW Anvil thread gets, `""` = none), its
//! writer, and the per-turn file the harness reads (`harness::SYSTEM_PROMPT_FILE_ENV`).
//! Every list function takes the `(file name, text)` slice, so tests pass their own. File text is
//! never logged.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};

use common::config::Settings;
use common::config::keys::{self, StrKey};
use common::config::write::{self, Change};
use common::config::{legacy, profiles};

use crate::t;

/// The embedded files, `(file name, text)`, sorted by name; empty when the dir has no `.md`.
pub const EMBEDDED: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/system_prompts.rs"));

/// `[anvil] system_prompt`.
const KEY: StrKey = keys::ANVIL_SYSTEM_PROMPT;
const KEY_NAME: &str = "system_prompt";
/// Session pin file `<session dir>/system_prompt.txt`: the file name the thread pinned on its
/// first Anvil turn, or [`NONE_PIN`]. Like `profile.txt` it survives `!harnessnew` / rollover
/// (only the one-shot `harness_force_new` marker is consumed); `!clear` deletes the whole
/// session dir, so a re-created thread pins again.
pub const SYSTEM_PROMPT_PIN: &str = "system_prompt";
/// Pin value for "this thread has no system prompt file".
pub const NONE_PIN: &str = "-";
/// File the turn writes beside the session: the pinned text, named in the run's env.
pub const TURN_FILE: &str = "system_prompt.md";
/// Select rows Discord allows (25) minus the "none" row.
pub const MAX_NAMES: usize = 24;

/// The embedded names, at most [`MAX_NAMES`] (more = the first ones + a WARN).
pub fn names_in(all: &[(&str, &str)]) -> Vec<String> {
    if all.len() > MAX_NAMES {
        tracing::warn!(
            op = "system_prompt.list",
            outcome = "truncated",
            count = all.len(),
            "system prompts: more files than select rows"
        );
    }
    all.iter()
        .take(MAX_NAMES)
        .map(|(name, _)| (*name).to_owned())
        .collect()
}

/// The text of `name`.
pub fn text_in<'a>(all: &[(&str, &'a str)], name: &str) -> Option<&'a str> {
    all.iter().find(|(n, _)| *n == name).map(|(_, text)| *text)
}

/// `stored` when embedded; blank = `None` quietly; a name not embedded = `None` + WARN.
pub fn pick_in(all: &[(&str, &str)], stored: &str) -> Option<String> {
    let stored = stored.trim();
    if stored.is_empty() {
        return None;
    }
    if text_in(all, stored).is_none() {
        tracing::warn!(
            op = "system_prompt.resolve",
            outcome = "missing",
            file = stored,
            "system prompts: stored file is not embedded"
        );
        return None;
    }
    Some(stored.to_owned())
}

/// The stored `[anvil] system_prompt`: read from the config FILE on every call (the dashboard
/// writes it at runtime; `Settings` is loaded once at boot), `[anvil]` first, then the old
/// `[harness]` spelling. A file that cannot be read or has no such key falls back to the
/// `Settings` value (env layer or boot-time file). ponytail: an env override never beats a key
/// the file holds, unlike `Settings`; fine, the env has no reason to be set for a dashboard pick.
fn stored(settings: &Settings) -> String {
    stored_at(settings.config_file()).unwrap_or_else(|| settings.str(KEY))
}

/// The `system_prompt` value the config FILE `path` holds; `None` = file unreadable (WARN) or
/// no such key. Shared by the turn ([`stored`]) and the dashboard ([`new_thread_pick_at_in`]).
fn stored_at(path: &Path) -> Option<String> {
    let table = match fs::read_to_string(path) {
        Ok(text) => text
            .trim_start_matches('\u{feff}')
            .parse::<toml::Table>()
            .map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    };
    match table {
        Ok(table) => legacy::spellings(profiles::ANVIL_SECTION)
            .into_iter()
            .find_map(|section| table.get(section)?.get(KEY_NAME)?.as_str())
            .map(str::to_owned),
        Err(error) => {
            tracing::warn!(
                op = "system_prompt.resolve",
                outcome = "file_unreadable",
                path = %path.display(),
                error,
                "system prompts: config file not read, using the boot value"
            );
            None
        }
    }
}

/// [`pick_in`] of [`stored`]: what a new thread gets. The one value every renderer reads.
pub fn new_thread_pick_in(all: &[(&str, &str)], settings: &Settings) -> Option<String> {
    pick_in(all, &stored(settings))
}

/// [`pick_in`] of the config FILE's value alone, for the dashboard (it holds no `Settings`):
/// the same file read as [`new_thread_pick_in`]; a file without the key = none.
pub fn new_thread_pick_at_in(all: &[(&str, &str)], config_file: &Path) -> Option<String> {
    // silent-ok: unreadable file already WARNed in `stored_at`; no key = no system prompt
    pick_in(all, &stored_at(config_file).unwrap_or_default())
}

/// [`new_thread_pick_at_in`] of [`embedded`].
pub fn new_thread_pick_at(config_file: &Path) -> Option<String> {
    new_thread_pick_at_in(embedded(), config_file)
}

/// Writes `[anvil] system_prompt` (`None` = `""`, no file); a name not embedded is refused
/// before any write.
pub fn set_pick_in(
    all: &[(&str, &str)],
    config_file: &Path,
    name: Option<&str>,
) -> Result<(), String> {
    let name = name.map(str::trim).unwrap_or_default(); // silent-ok: None = no system prompt
    if !name.is_empty() && text_in(all, name).is_none() {
        tracing::warn!(
            op = "system_prompt.set",
            outcome = "rejected",
            file = name,
            "system prompts: unknown file refused"
        );
        return Err(t!(
            th: format!("❌ ไม่มีไฟล์ system prompt ชื่อ `{name}` ในตัวโปรแกรม (ต้อง build ใหม่หลังเพิ่มไฟล์)"),
            en: format!("❌ No embedded system prompt file named `{name}` (rebuild after adding a file)")
        ));
    }
    let change = Change::Set(profiles::ANVIL_SECTION.into(), KEY_NAME.into(), name.into());
    write::apply(config_file, &[change]).map(drop).map_err(|e| {
        tracing::error!(
            op = "system_prompt.set",
            outcome = "error",
            path = %config_file.display(),
            file = name,
            error = %e,
            "system prompts: config write failed"
        );
        t!(
            th: format!("❌ บันทึก system prompt ไม่ได้: {e}"),
            en: format!("❌ Cannot save the system prompt: {e}")
        )
    })
}

type Files = &'static [(&'static str, &'static str)];

thread_local! {
    static OVERRIDE: Cell<Option<Files>> = const { Cell::new(None) };
}

/// Replaces [`EMBEDDED`] for the calling thread only (`None` = back to it). Test seam for the
/// turn wiring, whose callers (`Backends::run`) run on the test's own thread; the real slice is
/// empty when the dir holds no `.md`. ponytail: a global would race parallel tests.
pub fn set_embedded_for_thread(files: Option<Files>) {
    OVERRIDE.set(files);
}

/// [`EMBEDDED`], or this thread's [`set_embedded_for_thread`] replacement.
pub fn embedded() -> Files {
    OVERRIDE.get().unwrap_or(EMBEDDED)
}

/// [`names_in`] of [`embedded`].
pub fn names() -> Vec<String> {
    names_in(embedded())
}

/// [`new_thread_pick_in`] of [`embedded`].
pub fn new_thread_pick(settings: &Settings) -> Option<String> {
    new_thread_pick_in(embedded(), settings)
}

/// [`set_pick_in`] of [`embedded`].
pub fn set_pick(config_file: &Path, name: Option<&str>) -> Result<(), String> {
    set_pick_in(embedded(), config_file, name)
}

/// The value a first turn pins: the picked name, or [`NONE_PIN`].
pub fn pin_value(pick: Option<&str>) -> &str {
    pick.unwrap_or(NONE_PIN)
}

/// Writes the pinned file's text to `path` (atomic; unchanged content is not rewritten) and
/// returns the path the run's env names. `None` = no env: pinned `-`, a name no longer
/// embedded (WARN) or a failed write (ERROR); the turn goes on either way.
pub fn turn_file(all: &[(&str, &str)], pinned: &str, path: &Path) -> Option<PathBuf> {
    let pinned = pinned.trim();
    if pinned.is_empty() || pinned == NONE_PIN {
        return None;
    }
    let Some(text) = text_in(all, pinned) else {
        tracing::warn!(
            op = "system_prompt.turn",
            outcome = "missing",
            file = pinned,
            "system prompts: pinned file is not embedded"
        );
        return None;
    };
    // silent-ok: no file yet is the first write, there is nothing to compare
    if fs::read_to_string(path).ok().as_deref() != Some(text) {
        if let Err(error) = write_atomic(path, text) {
            tracing::error!(
                op = "system_prompt.turn",
                outcome = "write_failed",
                file = pinned,
                path = %path.display(),
                error = %error,
                "system prompts: turn file not written, the turn runs without it"
            );
            return None;
        }
        tracing::info!(
            op = "system_prompt.turn",
            outcome = "written",
            file = pinned,
            path = %path.display(),
            chars = text.chars().count(),
            "system prompts: turn file written"
        );
    }
    Some(path.to_path_buf())
}

/// Write `<path>.tmp`, then rename over `path`, so a spawning harness never reads half a file.
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)
}
