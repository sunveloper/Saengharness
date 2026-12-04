//! Rules payload : the standing rules every backend thread
//! gets, as a prime section or through the backend's own global instruction file.
//!
//! Source: `<data>/prompts/<name>` when present, else the embedded text the caller passes
//! (`assets/prompts/…`). The global files under the home dir are touched only when
//! `SAENGHARNESS_GLOBAL_RULES_SYNC` is on.

use common::config::keys::{self, BoolKey};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use common::config::Settings;
use serde_json::{Value, json};

/// `[saengharness] global_rules_sync`, default on (owner 2026-11-06).
pub const GLOBAL_RULES_SYNC_KEY: BoolKey = keys::SAENGHARNESS_GLOBAL_RULES_SYNC;
/// A global file starting with this (after whitespace) was written by the sync, so it is
/// replaced without a `.bak`. Coupled to the payload's first line on purpose.
pub const GLOBAL_RULES_MARKER: &str = "<!-- PAYLOAD";
/// The shipped owner rules payload; `<data>/prompts/backend_rules.md` overrides it.
pub const BACKEND_RULES: &str = include_str!("../../../../assets/prompts/backend_rules.md");
/// The shipped `!eval` target rules; `<data>/prompts/eval_rules.md` overrides it.
pub const EVAL_RULES: &str = include_str!("../../../../assets/prompts/eval_rules.md");
/// The shipped sub-agent rules (owner 2026-11-23: a child run gets its own payload, not the
/// main thread's); `<data>/prompts/sub_agent_rules.md` overrides it.
pub const SUB_AGENT_RULES: &str = include_str!("../../../../assets/prompts/sub_agent_rules.md");
pub const RULES_VIA_GLOBAL_FILE: &str = "global_file";
pub const RULES_VIA_PRIME: &str = "prime";
/// Override file names under `<data>/prompts/`.
pub const PAYLOAD_FILE: &str = "backend_rules.md";
pub const EVAL_FILE: &str = "eval_rules.md";
/// Also the file name beside the session a child's system prompt fences
/// (`crates/harness` `prompt::RULES_LABEL`).
pub const SUB_AGENT_FILE: &str = "sub_agent_rules.md";
/// Heading the rules travel under in a prime (every backend recognises `AGENTS.md`).
const HEADING: &str = "AGENTS.md";

/// The sync gate.
pub fn global_rules_sync(settings: &Settings) -> bool {
    settings.bool(GLOBAL_RULES_SYNC_KEY)
}

/// `CLAUDE_SETTINGS_PATCH`: Claude Code's commit attribution off (old and 2.1.x keys).
pub fn claude_settings_patch() -> Value {
    json!({"includeCoAuthoredBy": false, "attribution": {"commit": "", "pr": ""}})
}

/// `_merge_settings`: recursive, non-mutating; only keys in `patch` are set, objects merge.
pub fn merge_settings(base: &Value, patch: &Value) -> Value {
    let (Value::Object(base_map), Value::Object(patch_map)) = (base, patch) else {
        return patch.clone();
    };
    let mut out = base_map.clone();
    for (key, value) in patch_map {
        let merged = match (out.get(key), value) {
            (Some(old @ Value::Object(_)), Value::Object(_)) => merge_settings(old, value),
            _ => value.clone(),
        };
        out.insert(key.clone(), merged);
    }
    Value::Object(out)
}

/// `_sync_claude_settings`: patch [`claude_settings_patch`] into a settings.json, other keys
/// kept. Missing file starts from `{}`; unreadable, invalid or non-object JSON is left alone
/// (`false`). `true` when the file holds the patch values afterwards.
///
/// ponytail: serde_json without `preserve_order` writes keys sorted, so a rewrite reorders the
/// owner's keys (content kept). Enable the feature workspace-wide if order matters.
pub fn sync_claude_settings(path: &Path) -> bool {
    let data: Value = match fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, reason = "not valid JSON; left untouched", "rules: claude settings skipped");
                return false;
            }
        },
        Err(err) if err.kind() == io::ErrorKind::NotFound => json!({}),
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, reason = "unreadable; left untouched", "rules: claude settings skipped");
            return false;
        }
    };
    if !data.is_object() {
        tracing::warn!(path = %path.display(), reason = "not a JSON object; left untouched", "rules: claude settings skipped");
        return false;
    }
    let merged = merge_settings(&data, &claude_settings_patch());
    if merged == data {
        tracing::info!(path = %path.display(), "rules: claude settings unchanged");
        return true;
    }
    let text = serde_json::to_string_pretty(&merged).unwrap_or_default();
    match write_atomic(path, &text) {
        Ok(()) => {
            tracing::info!(path = %path.display(), reason = "commit attribution off", "rules: claude settings patched");
            true
        }
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, outcome = "error", "rules: claude settings patch failed");
            false
        }
    }
}

/// Write `<path>.tmp`, then rename over `path`, so a spawning CLI never reads half a file.
fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut raw = path.as_os_str().to_owned();
    raw.push(suffix);
    PathBuf::from(raw)
}

/// Where the rules come from and whether the global files may be written.
#[derive(Debug, Clone)]
pub struct Rules {
    data_dir: PathBuf,
    home: PathBuf,
    sync: bool,
    embedded_payload: String,
    embedded_eval: String,
    /// Empty = no sub-agent text of its own; a child then gets [`Self::payload_text`].
    embedded_sub_agent: String,
    line: Option<String>,
}

impl Rules {
    /// `sync` = [`global_rules_sync`]; `home` = the user's home dir; the embedded texts are the
    /// `assets/prompts/` copies.
    pub fn new(
        data_dir: PathBuf,
        home: PathBuf,
        sync: bool,
        embedded_payload: &str,
        embedded_eval: &str,
    ) -> Self {
        Self {
            data_dir,
            home,
            sync,
            embedded_payload: embedded_payload.to_owned(),
            embedded_eval: embedded_eval.to_owned(),
            embedded_sub_agent: String::new(),
            line: None,
        }
    }

    /// The embedded sub-agent rules ([`SUB_AGENT_RULES`]); without it a child falls back to
    /// the main payload.
    pub fn with_sub_agent(mut self, embedded: &str) -> Self {
        self.embedded_sub_agent = embedded.to_owned();
        self
    }

    /// A line appended to the payload after a blank line (e.g. [`crate::craft::RULE`]).
    pub fn with_line(mut self, line: Option<&str>) -> Self {
        self.line = line.map(str::to_owned);
        self
    }

    /// `_resolve_rules_file_path` + read: the `<data>/prompts/<name>` override, else the
    /// embedded text; trimmed.
    fn read(&self, name: &str, embedded: &str) -> String {
        let path = self.data_dir.join("prompts").join(name);
        let (text, source) = match fs::read_to_string(&path) {
            Ok(text) => (text, "data-dir override"),
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    tracing::warn!(path = %path.display(), %error, reason = "override unreadable; embedded used", "rules: override unreadable");
                }
                (embedded.to_owned(), "embedded")
            }
        };
        let text = text.trim().to_owned();
        if text.is_empty() {
            tracing::warn!(name, source, path = %path.display(), "rules: payload empty");
        } else {
            tracing::info!(name, source, path = %path.display(), len = text.chars().count(), "rules: payload source");
        }
        text
    }

    /// `_rules_payload_text`: verbatim, no heading (what a global file holds).
    pub fn payload_text(&self) -> String {
        let payload = self.read(PAYLOAD_FILE, &self.embedded_payload);
        match &self.line {
            Some(line) if payload.is_empty() => line.clone(),
            Some(line) => format!(
                "{payload}

{line}"
            ),
            None => payload,
        }
    }

    /// `_load_rules_text`: `## AGENTS.md\n{payload}`, `""` without a payload.
    pub fn load_rules_text(&self) -> String {
        let payload = self.payload_text();
        if payload.is_empty() {
            return String::new();
        }
        format!("## {HEADING}\n{payload}")
    }

    /// What a sub-agent's system prompt gets (owner 2026-11-23): the `<data>/prompts/`
    /// override of [`SUB_AGENT_FILE`], else the embedded sub-agent text, plus [`Self::with_line`].
    /// A `Rules` built with no sub-agent text (tests, older callers) falls back to
    /// [`Self::payload_text`] with a WARN, so a child is never left without rules.
    pub fn sub_agent_text(&self) -> String {
        let own = self.read(SUB_AGENT_FILE, &self.embedded_sub_agent);
        if own.is_empty() {
            tracing::warn!(
                name = SUB_AGENT_FILE,
                reason = "no sub-agent rules text; main payload used",
                "rules: sub-agent payload fallback"
            );
            return self.payload_text();
        }
        match &self.line {
            Some(line) => format!("{own}\n\n{line}"),
            None => own,
        }
    }

    /// [`Self::sub_agent_text`] as a file: what a sub-agent's system prompt fences
    /// (`SAENGHARNESS_BACKEND_RULES_FILE`, `crates/harness` `prompt::RULES_FILE_ENV`). A child
    /// never sees the new-thread fold, so the turn writes the payload beside the session and
    /// names it on the run. Unchanged content is not rewritten. `false` = no payload, nothing
    /// written (the run must not name the file).
    pub fn write_payload(&self, path: &Path) -> io::Result<bool> {
        let payload = self.sub_agent_text();
        if payload.is_empty() {
            tracing::info!(
                path = %path.display(),
                reason = "payload empty",
                "rules: sub-agent file skipped"
            );
            return Ok(false);
        }
        let content = format!("{payload}\n");
        // silent-ok: no file yet is the first write, there is nothing to compare
        let current = fs::read_to_string(path).ok();
        if current.as_deref() == Some(content.as_str()) {
            return Ok(true);
        }
        write_atomic(path, &content)?;
        tracing::info!(
            path = %path.display(),
            len = content.chars().count(),
            "rules: sub-agent file written"
        );
        Ok(true)
    }

    /// `_eval_rules_text`.
    pub fn eval_rules_text(&self) -> String {
        self.read(EVAL_FILE, &self.embedded_eval)
    }

    /// `_global_rules_target`: claude `~/.claude/CLAUDE.md` (or `<config_dir>/CLAUDE.md` for
    /// another account), agy `~/.gemini/GEMINI.md`, others none.
    pub fn global_rules_target(&self, backend: &str, config_dir: Option<&Path>) -> Option<PathBuf> {
        match backend {
            "claude" => Some(match config_dir {
                Some(dir) => dir.join("CLAUDE.md"),
                None => self.home.join(".claude").join("CLAUDE.md"),
            }),
            crate::model_resolve::AGY => Some(self.home.join(".gemini").join("GEMINI.md")),
            _ => None,
        }
    }

    /// `_sync_global_rules`: make the backend's global file hold the payload verbatim (plus a
    /// newline); a foreign file is copied to `<name>.bak` once before the first overwrite;
    /// claude also gets [`sync_claude_settings`] beside it. `true` when the target holds the
    /// payload. Always `false` with the gate off: nothing is read or written.
    pub fn sync_global_rules(&self, backend: &str, config_dir: Option<&Path>) -> bool {
        if !self.sync {
            tracing::info!(
                backend,
                reason = "global rules sync gate off",
                "rules: global sync skipped"
            );
            return false;
        }
        let Some(target) = self.global_rules_target(backend, config_dir) else {
            tracing::info!(
                backend,
                reason = "backend has no global rules file",
                "rules: global sync skipped"
            );
            return false;
        };
        if backend == "claude"
            && let Some(parent) = target.parent()
        {
            sync_claude_settings(&parent.join("settings.json"));
        }
        let payload = self.payload_text();
        if payload.is_empty() {
            tracing::warn!(backend, path = %target.display(), reason = "payload empty", "rules: global sync skipped");
            return false;
        }
        let content = format!("{payload}\n");
        let current = fs::read_to_string(&target).ok();
        if current.as_deref() == Some(content.as_str()) {
            tracing::info!(backend, path = %target.display(), "rules: global sync unchanged");
            return true;
        }
        let result = (|| -> io::Result<()> {
            if let Some(current) = &current
                && !current.trim_start().starts_with(GLOBAL_RULES_MARKER)
            {
                let backup = with_suffix(&target, ".bak");
                if !backup.exists() {
                    fs::copy(&target, &backup)?;
                    tracing::warn!(
                        path = %target.display(),
                        backup = %backup.display(),
                        reason = "foreign file; previous content kept before overwrite",
                        "rules: global file backed up"
                    );
                }
            }
            write_atomic(&target, &content)
        })();
        match result {
            Ok(()) => {
                tracing::info!(backend, path = %target.display(), len = content.chars().count(), "rules: global sync written");
                true
            }
            Err(err) => {
                tracing::warn!(backend, path = %target.display(), error = %err, outcome = "error", "rules: global sync failed");
                false
            }
        }
    }

    /// `_rules_section`: `("", global_file)` when the sync confirmed the backend's global file
    /// holds the payload, else `("### Project rules\n\n…", prime)`; no payload = `("", None)`.
    pub fn rules_section(&self, backend: &str) -> (String, Option<&'static str>) {
        let text = self.load_rules_text();
        if text.is_empty() {
            return (String::new(), None);
        }
        if self.sync_global_rules(backend, None) {
            return (String::new(), Some(RULES_VIA_GLOBAL_FILE));
        }
        (
            format!("### Project rules\n\n{text}"),
            Some(RULES_VIA_PRIME),
        )
    }

    /// `_eval_rules_section`: `(section, via, sha1)` for an `!eval` target's prime. `via` joins
    /// `prime` (eval text present) and `global_file` (sync confirmed) with `+`; `sha1` is the
    /// hex sha1 of the eval text, `None` without one.
    pub fn eval_rules_section(&self, backend: &str) -> (String, Option<String>, Option<String>) {
        let text = self.eval_rules_text();
        let mut sources = Vec::new();
        if !text.is_empty() {
            sources.push(RULES_VIA_PRIME);
        }
        if self.sync_global_rules(backend, None) {
            sources.push(RULES_VIA_GLOBAL_FILE);
        }
        let via = (!sources.is_empty()).then(|| sources.join("+"));
        if text.is_empty() {
            return (String::new(), via, None);
        }
        let sha = sha1_smol::Sha1::from(text.as_bytes()).digest().to_string();
        (format!("### Evaluation rules\n\n{text}"), via, Some(sha))
    }
}
