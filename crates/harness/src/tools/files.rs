// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! `read_files` plus the shared file reader the edit tools use.
//! Rules: docs/harness.md#tools.
//!
//! Lengths and caps count UTF-16 code units like a JavaScript `string.length`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use common::llm::ToolDef;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::{Tool, ToolCtx, ToolError, coerce_to_array, expected, ignore, invalid, log, paths};
use crate::log::Level;

pub const MAX_READ_FILE_LINES: usize = 2_000;
pub const MAX_READ_FILE_CHARS: usize = 50_000;
pub const MAX_READ_FILES_CHARS: usize = 100_000;
pub const MAX_READ_FILES_TOKENS: usize = 20_000;
const TOKEN_CHUNK_CHARS: usize = 1_024;
const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;

pub const BLOCKED: &str = "[BLOCKED]";
pub const DOES_NOT_EXIST: &str = "[FILE_DOES_NOT_EXIST]";
pub const OUTSIDE_PROJECT: &str = "[FILE_OUTSIDE_PROJECT]";
pub const TOO_LARGE: &str = "[FILE_TOO_LARGE]";
pub const READ_ERROR: &str = "[FILE_READ_ERROR]";
pub const TEMPLATE: &str = "[TEMPLATE]";
/// `read_one`'s answer for an image `read_files` may read: `ReadFiles::call` swaps in the picture.
const IMAGE_PENDING: &str = "\u{0}[IMAGE_PENDING]";

/// Read gate: `(absolute paths, cwd)` of one read_files call's whole-file reads to
/// `{absolute path: note}`; a note replaces that file's text. Set once by the host (the bin
/// wires `bot::read_gate`); must fail open itself (empty map). docs/harness.md#read-gate.
pub type ReadGate = Box<dyn Fn(&[String], &Path) -> HashMap<String, String> + Send + Sync>;

static READ_GATE: OnceLock<ReadGate> = OnceLock::new();

/// Install the process-wide read gate; `false` when one is already set.
pub fn set_read_gate(gate: ReadGate) -> bool {
    READ_GATE.set(gate).is_ok()
}

/// Gate key: lexical absolute path, lowercased on Windows.
fn gate_key(path: &Path) -> String {
    let key = paths::normalize(path).to_string_lossy().into_owned();
    if cfg!(windows) {
        key.to_lowercase()
    } else {
        key
    }
}

/// One gate call for the whole-file reads among `raw_paths`; notes keyed by [`gate_key`].
fn gate_notes(
    ctx: &ToolCtx,
    raw_paths: &[String],
    windows: &HashMap<String, Vec<Window>>,
) -> HashMap<String, String> {
    let Some(gate) = READ_GATE.get() else {
        return HashMap::new();
    };
    let whole = |raw: &String| {
        windows.get(raw).is_some_and(|list| {
            !list.is_empty() && list.iter().all(|w| w.offset.is_none() && w.limit.is_none())
        })
    };
    let mut asked: Vec<String> = Vec::new();
    for raw in raw_paths.iter().filter(|r| !r.is_empty() && whole(r)) {
        let full = paths::resolve(&ctx.cwd, raw)
            .full
            .to_string_lossy()
            .into_owned();
        if !asked.contains(&full) {
            asked.push(full);
        }
    }
    if asked.is_empty() {
        return HashMap::new();
    }
    let notes: HashMap<String, String> = gate(&asked, &ctx.cwd)
        .into_iter()
        .filter(|(_, note)| !note.is_empty())
        .map(|(path, note)| (gate_key(Path::new(&path)), note))
        .collect();
    log(
        Level::Info,
        "read_files: gated",
        json!({"asked": asked.len(), "notes": notes.len()}),
    );
    notes
}

/// en-US `toLocaleString()` for an integer: `100,001`.
pub fn commas(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// `floor(o200k_base tokens * 1.35)`, fallback `ceil(len / 3)` when the tokenizer cannot load.
pub fn count_tokens(text: &str) -> usize {
    static BPE: OnceLock<Option<tiktoken_rs::CoreBPE>> = OnceLock::new();
    let bpe = BPE.get_or_init(|| match tiktoken_rs::o200k_base() {
        Ok(bpe) => Some(bpe),
        Err(e) => {
            log(
                Level::Warn,
                "read_files: o200k tokenizer unavailable, estimating len/3",
                json!({"error": e.to_string()}),
            );
            None
        }
    });
    match bpe {
        Some(bpe) => (bpe.encode_with_special_tokens(text).len() as f64 * 1.35).floor() as usize,
        None => utf16_len(text).div_ceil(3),
    }
}

fn avoid_splitting_surrogate_pair(text: &[u16], end: usize) -> usize {
    if end > 0 && end < text.len() && (0xd800..=0xdbff).contains(&text[end - 1]) {
        end - 1
    } else {
        end
    }
}

/// Shared read_files output budget: 100,000 chars and 20,000 estimated tokens across one call.
pub struct Limiter {
    remaining_chars: usize,
    remaining_tokens: usize,
    counter: Box<dyn Fn(&str) -> usize + Send + Sync>,
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new()
    }
}

impl Limiter {
    pub fn new() -> Self {
        Self::with_counter(count_tokens)
    }

    pub fn with_counter(counter: impl Fn(&str) -> usize + Send + Sync + 'static) -> Self {
        Limiter {
            remaining_chars: MAX_READ_FILES_CHARS,
            remaining_tokens: MAX_READ_FILES_TOKENS,
            counter: Box::new(counter),
        }
    }

    /// `content` cut to the remaining budget plus a `[FILE_TOO_LARGE]: ...` notice.
    pub fn limit(&mut self, content: &str) -> String {
        self.limit_at(content, "", None)
    }

    /// [`Self::limit`] for a `read_files` entry (feedback theme 24, L#49): a cut notice ends
    /// with the 1-based line it stopped at and the `{path, offset}` call that continues from
    /// there, counted from `first_line` (the window's own offset; `None` = 1). A cut inside a
    /// line points at that line so the next read gets it whole. `path` empty = no pointer.
    pub fn limit_at(&mut self, content: &str, path: &str, first_line: Option<usize>) -> String {
        let units: Vec<u16> = content.encode_utf16().collect();
        let char_limit = units.len().min(self.remaining_chars);
        let char_limited = &units[..avoid_splitting_surrogate_pair(&units, char_limit)];
        let budget = self.remaining_tokens;
        let (mut chars, mut tokens, mut truncated) = (0, 0, false);
        while chars < char_limited.len() {
            let mut end = (chars + TOKEN_CHUNK_CHARS).min(char_limited.len());
            end = avoid_splitting_surrogate_pair(char_limited, end);
            if end == chars {
                end += 1;
            }
            let chunk_tokens = (self.counter)(&String::from_utf16_lossy(&char_limited[chars..end]));
            if tokens + chunk_tokens > budget {
                truncated = true;
                break;
            }
            chars = end;
            tokens += chunk_tokens;
        }
        self.remaining_chars = self.remaining_chars.saturating_sub(chars);
        self.remaining_tokens = self.remaining_tokens.saturating_sub(tokens);
        if chars == units.len() {
            return content.to_string();
        }
        let notice = if truncated {
            if budget < MAX_READ_FILES_TOKENS {
                format!(
                    "{TOO_LARGE}: The combined read_files output exceeded the {} estimated-token limit. This file was truncated after {} estimated tokens. Read it separately or use code_search for the relevant section.",
                    commas(MAX_READ_FILES_TOKENS),
                    commas(tokens)
                )
            } else {
                format!(
                    "{TOO_LARGE}: This file exceeded the {} estimated-token per-file limit. It was truncated after {} estimated tokens. Use code_search or a more targeted read for the relevant section.",
                    commas(MAX_READ_FILES_TOKENS),
                    commas(tokens)
                )
            }
        } else if self.remaining_chars + chars < MAX_READ_FILES_CHARS {
            format!(
                "{TOO_LARGE}: The combined read_files output exceeded the {} character hard limit. This file was truncated after {} characters. Read it separately or use code_search for the relevant section.",
                commas(MAX_READ_FILES_CHARS),
                commas(chars)
            )
        } else {
            format!(
                "{TOO_LARGE}: This file is {} characters, exceeding the {} character hard limit. The content above has been truncated. Use code_search or a more targeted read for the relevant section.",
                commas(units.len()),
                commas(MAX_READ_FILES_CHARS)
            )
        };
        let pointer = if path.is_empty() {
            String::new()
        } else {
            // Lines before the cut: a cut right after a newline stopped at the next line, a cut
            // mid-line stopped at that line (re-read whole).
            let kept = &units[..chars];
            let newlines = kept.iter().filter(|&&u| u == u16::from(b'\n')).count();
            let stopped = first_line.unwrap_or(1).max(1) + newlines;
            format!(
                " Stopped at line {}; continue with {{path: {}, offset: {stopped}}}.",
                commas(stopped),
                serde_json::Value::String(path.to_owned())
            )
        };
        log(
            Level::Info,
            "read_files: output truncated by the shared budget",
            json!({"path": path, "kept_chars": chars, "total_chars": units.len(),
                   "first_line": first_line, "has_pointer": !pointer.is_empty()}),
        );
        if chars == 0 {
            format!("{notice}{pointer}")
        } else {
            format!(
                "{}\n\n{notice}{pointer}",
                String::from_utf16_lossy(&units[..chars])
            )
        }
    }
}

/// One line window of a file: 1-indexed `offset`, at most 2,000 lines and 50,000 chars.
pub fn window_file_read(content: &str, offset: Option<i64>, limit: Option<i64>) -> String {
    let mut lines: Vec<&str> = content.split('\n').collect();
    if lines.len() > 1 && lines.last() == Some(&"") {
        lines.pop();
    }
    let total = lines.len();
    let start = offset.unwrap_or(1).max(1) as usize;
    let max_lines =
        (limit.unwrap_or(MAX_READ_FILE_LINES as i64).max(1) as usize).min(MAX_READ_FILE_LINES);
    if start > total {
        return format!(
            "[read_files: {total} lines total; offset {start} is beyond the end of the file.]"
        );
    }
    let mut end = total.min(start - 1 + max_lines);
    let mut selected = lines[start - 1..end].join("\n");
    let char_capped = utf16_len(&selected) > MAX_READ_FILE_CHARS;
    if char_capped {
        let (mut chars, mut count) = (0, 0);
        for line in &lines[start - 1..end] {
            let len = utf16_len(line) + usize::from(count > 0);
            if chars + len > MAX_READ_FILE_CHARS && count > 0 {
                break;
            }
            chars += len;
            count += 1;
        }
        end = start - 1 + count;
        selected = lines[start - 1..end].join("\n");
    }
    if start == 1 && end == total {
        return content.to_string();
    }
    let cap_note = if char_capped {
        format!(
            " The window was shortened to stay under {} characters.",
            commas(MAX_READ_FILE_CHARS)
        )
    } else {
        String::new()
    };
    let continue_note = if end < total {
        format!(
            " Use code_search to locate the part you need and read a window around it, or call read_files again with offset={} to continue.",
            end + 1
        )
    } else {
        String::new()
    };
    format!(
        "{selected}\n\n[read_files: showing lines {start}-{end} of {total}.{cap_note}{continue_note}]"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Window {
    pub offset: Option<i64>,
    pub limit: Option<i64>,
}

/// `isReadAllowedPath`: `full` sits in (or is) one of the allow dirs, case-insensitive on Windows.
pub fn is_read_allowed(full: &Path, allow: &[PathBuf]) -> bool {
    allow
        .iter()
        .filter(|d| !d.as_os_str().is_empty())
        .any(|d| paths::relative(&paths::normalize(d), full).is_some())
}

/// Up to 5 tracked files (`git ls-files` in `root`) whose name contains the stem of `requested`'s
/// basename, case-insensitive, as `Did you mean: a, b`. `None` when not a git repo, git fails or
/// nothing matches: callers keep their old message. Shared by read_files and code_search.
pub fn did_you_mean(root: &Path, requested: &str) -> Option<String> {
    use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};
    let stem = Path::new(requested.trim_end_matches(['/', '\\']))
        .file_stem()?
        .to_string_lossy()
        .to_lowercase();
    if stem.is_empty() {
        return None;
    }
    let spec = SpawnSpec {
        program: &Program::Git,
        inputs: &ProgramInputs::default(),
        args: vec!["ls-files".into()],
        cwd: Some(root.to_path_buf()),
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let mut cmd = match std_command(&spec) {
        Ok(c) => c,
        Err(e) => {
            log(
                Level::Warn,
                "did_you_mean: git unavailable",
                json!({"root": root.display().to_string(), "error": e.to_string(), "reason": "no suggestion"}),
            );
            return None;
        }
    };
    let out = match cmd
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    {
        Ok(o) if o.status.success() => o,
        other => {
            log(
                Level::Info,
                "did_you_mean: git ls-files failed",
                json!({"root": root.display().to_string(), "ok": other.is_ok(), "reason": "no suggestion"}),
            );
            return None;
        }
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let hits: Vec<&str> = text
        .lines()
        .filter(|l| {
            let name = l.rsplit('/').next().unwrap_or(l); // silent-ok: rsplit always yields one item
            name.to_lowercase().contains(&stem)
        })
        .take(5)
        .collect();
    (!hits.is_empty()).then(|| format!("Did you mean: {}", hits.join(", ")))
}

/// One getFiles entry: content or a status string. `limiter`/`windows` only for read_files;
/// `env_policy` is the read_files-only `.env` rule.
fn read_one(
    ctx: &ToolCtx,
    resolved: &paths::Resolved,
    windows: Option<&[Window]>,
    limiter: Option<&mut Limiter>,
    env_policy: bool,
    note: Option<&str>,
) -> String {
    let shown = resolved.display.to_string_lossy();
    if env_policy && ignore::is_sensitive_env(&shown) {
        log(
            Level::Info,
            "read_files: sensitive env file blocked",
            json!({"path": shown.to_string()}),
        );
        return BLOCKED.to_string();
    }
    let is_template = env_policy && ignore::is_env_template(&shown);
    if (!ctx.read_allow_all || is_template)
        && resolved.within
        && !is_read_allowed(&resolved.full, &ctx.read_allow)
        && ignore::is_file_ignored(&ctx.cwd, &shown, is_template)
    {
        log(
            Level::Info,
            "read_files: ignored file blocked",
            json!({"path": shown.to_string()}),
        );
        return BLOCKED.to_string();
    }
    let meta = match std::fs::metadata(&resolved.full) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // read_files only (edit callers pass no windows and match on the bare marker).
            return match windows.and_then(|_| did_you_mean(&ctx.cwd, &shown)) {
                Some(hint) => format!("{DOES_NOT_EXIST} {hint}"),
                None => DOES_NOT_EXIST.to_string(),
            };
        }
        Err(e) => {
            log(
                Level::Warn,
                "read_files: metadata failed",
                json!({"path": shown.to_string(), "error": e.to_string(), "reason": "read error returned to model"}),
            );
            return READ_ERROR.to_string();
        }
    };
    if meta.len() > MAX_FILE_BYTES {
        return format!(
            "{TOO_LARGE} [{:.1}MB exceeds 10MB limit. Use code_search or glob to find specific content.]",
            meta.len() as f64 / (1024.0 * 1024.0)
        );
    }
    if let Some(note) = note {
        return note.to_string();
    }
    // read_files only (edit callers pass no windows): an image becomes a picture + OCR text.
    if windows.is_some() && super::image::is_image(&resolved.full) {
        return IMAGE_PENDING.to_string();
    }
    let bytes = match std::fs::read(&resolved.full) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return DOES_NOT_EXIST.to_string(),
        Err(e) => {
            log(
                Level::Warn,
                "read_files: read failed",
                json!({"path": shown.to_string(), "error": e.to_string(), "reason": "read error returned to model"}),
            );
            return READ_ERROR.to_string();
        }
    };
    let content = String::from_utf8_lossy(&bytes);
    if content.contains('\0') {
        return format!(
            "{TOO_LARGE} [{shown} is a binary file ({} bytes). Use run_terminal_command to inspect it.",
            commas(meta.len() as usize)
        );
    }
    // The line the returned text starts at, for the cut pointer: one window's own offset; the
    // whole file or several windows = 1 (a multi-window read is re-read by its own windows).
    let first_line = match windows {
        Some([w]) => Some(w.offset.unwrap_or(1).max(1) as usize),
        _ => Some(1),
    };
    let windowed = match windows {
        Some(list) => {
            let whole = [Window::default()];
            let list = if list.is_empty() { &whole[..] } else { list };
            list.iter()
                .map(|w| window_file_read(&content, w.offset, w.limit))
                .collect::<Vec<_>>()
                .join("\n\n")
        }
        None => content.into_owned(),
    };
    let returned = match limiter {
        Some(l) => l.limit_at(&windowed, &shown, first_line),
        None => windowed,
    };
    if is_template {
        format!("{TEMPLATE}\n{returned}")
    } else {
        returned
    }
}

/// `requestOptionalFile` + `toOptionalFile`: the whole file for an edit, or `None` when missing,
/// ignored, binary, over 10 MB or unreadable. No `.env` rule, no output budget.
pub fn read_optional(ctx: &ToolCtx, raw: &str) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let content = read_one(ctx, &paths::resolve(&ctx.cwd, raw), None, None, false, None);
    let hidden = [
        DOES_NOT_EXIST,
        BLOCKED,
        OUTSIDE_PROJECT,
        TOO_LARGE,
        READ_ERROR,
    ];
    if hidden.iter().any(|s| content.starts_with(s)) {
        log(
            Level::Info,
            "edit: base file unavailable, treated as missing",
            json!({"path": raw}),
        );
        None
    } else {
        Some(content)
    }
}

/// JS object key order: canonical array-index keys first ascending, then insertion order.
fn js_key_order(entries: &mut [(String, String)]) {
    let index = |k: &str| {
        (k == "0"
            || (!k.starts_with('0') && !k.is_empty() && k.bytes().all(|b| b.is_ascii_digit())))
        .then(|| k.parse::<u64>().ok().filter(|n| *n < u32::MAX as u64))
        .flatten()
    };
    entries.sort_by_key(|(k, _)| index(k).map_or((1, 0), |n| (0, n)));
}

/// getFiles over `paths` (raw, in order) with read_files windows and the shared limiter.
fn get_files(
    ctx: &ToolCtx,
    raw_paths: &[String],
    windows: &HashMap<String, Vec<Window>>,
) -> Vec<(String, String)> {
    let notes = gate_notes(ctx, raw_paths, windows);
    let mut limiter = Limiter::new();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in raw_paths {
        if raw.is_empty() {
            continue;
        }
        let resolved = paths::resolve(&ctx.cwd, raw);
        let key = resolved.display.to_string_lossy().into_owned();
        if !seen.insert(key.clone()) {
            continue;
        }
        let list = windows.get(raw).map(Vec::as_slice).unwrap_or(&[]);
        let note = notes.get(&gate_key(&resolved.full)).map(String::as_str);
        let content = read_one(ctx, &resolved, Some(list), Some(&mut limiter), true, note);
        out.push((key, content));
    }
    js_key_order(&mut out);
    out
}

fn validate_entry(
    i: usize,
    entry: &Value,
    issues: &mut Vec<(String, String)>,
) -> Option<(String, Window)> {
    match entry {
        Value::String(s) => {
            if s.is_empty() {
                issues.push((format!("paths.{i}"), "Paths cannot be empty".into()));
            }
            Some((s.clone(), Window::default()))
        }
        Value::Object(o) => {
            let int = |key: &str| match o.get(key) {
                None => Ok(None),
                Some(v) => v.as_i64().map(Some).ok_or(()),
            };
            let (Some(Value::String(path)), Ok(offset), Ok(limit)) =
                (o.get("path"), int("offset"), int("limit"))
            else {
                issues.push((format!("paths.{i}"), "Invalid input".into()));
                return None;
            };
            if path.is_empty() {
                issues.push((format!("paths.{i}.path"), "Paths cannot be empty".into()));
            }
            if offset.is_some_and(|n| n < 1) {
                issues.push((
                    format!("paths.{i}.offset"),
                    "Too small: expected number to be >=1".into(),
                ));
            }
            if limit.is_some_and(|n| n <= 0) {
                issues.push((
                    format!("paths.{i}.limit"),
                    "Too small: expected number to be >0".into(),
                ));
            }
            Some((path.clone(), Window { offset, limit }))
        }
        _ => {
            issues.push((format!("paths.{i}"), "Invalid input".into()));
            None
        }
    }
}

const WINDOW_NEEDS_ENTRY: &str = "offset/limit go inside each paths entry: {path, offset, limit}";

/// Top-level `offset` / `limit` (2026-10-31, real sub-agent logs) belong to the one path: a string
/// entry becomes `{path, offset, limit}`, an object entry keeps the values it has. With several
/// paths it is an error (which file?). The per-entry checks then validate the values.
fn apply_top_level_window(
    input: &Value,
    paths: &mut Option<Value>,
    issues: &mut Vec<(String, String)>,
) {
    let window: Vec<(&str, &Value)> = ["offset", "limit"]
        .into_iter()
        .filter_map(|key| input.get(key).filter(|v| !v.is_null()).map(|v| (key, v)))
        .collect();
    if window.is_empty() {
        return;
    }
    let Some(Value::Array(entries)) = paths else {
        return; // reported as a bad `paths`
    };
    if entries.len() != 1 {
        issues.push((String::new(), WINDOW_NEEDS_ENTRY.into()));
        return;
    }
    let mut entry = match entries.remove(0) {
        Value::String(path) => {
            let mut o = serde_json::Map::new();
            o.insert("path".into(), Value::String(path));
            o
        }
        Value::Object(o) => o,
        other => {
            entries.push(other); // reported by the entry check
            return;
        }
    };
    for (key, value) in window {
        entry.entry(key).or_insert_with(|| value.clone());
    }
    entries.push(Value::Object(entry));
}

pub struct ReadFiles;

const READ_FILES_DESCRIPTION: &str = "Read files from disk; paths relative to the project root. A whole-file read of a big source file may return a folded outline; read the part you need with offset/limit.";

impl Tool for ReadFiles {
    fn aliases(&self) -> &'static [&'static str] {
        &["cwd", "offset", "limit"]
    }

    fn media(&self) -> bool {
        true
    }

    fn def(&self) -> ToolDef {
        ToolDef {
            name: "read_files".into(),
            description: Some(READ_FILES_DESCRIPTION.into()),
            parameters: json!({
                "type": "object",
                "description": "Read files (several per call). Cut at 2,000 lines; for big files code_search first, then read a window {path, offset, limit}. Images (png, jpg, gif, webp, bmp, tif) come back as the picture plus OCR text.",
                "properties": {
                    "paths": {
                        "type": "array",
                        "description": "Paths, or {path, offset, limit} for a line range.",
                        "minItems": 1,
                        "items": {
                            "anyOf": [
                                {
                                    "type": "string",
                                    "minLength": 1
                                },
                                {
                                    "type": "object",
                                    "properties": {
                                        "path": {
                                            "type": "string",
                                            "minLength": 1
                                        },
                                        "offset": {
                                            "type": "integer",
                                            "minimum": 1
                                        },
                                        "limit": {
                                            "type": "integer",
                                            "exclusiveMinimum": 0
                                        }
                                    },
                                    "required": ["path"],
                                    "additionalProperties": false
                                }
                            ]
                        }
                    },
                    "fresh": {
                        "type": "boolean",
                        "description": "Re-send content you already read unchanged in this run (default false)."
                    }
                },
                "required": ["paths"],
                "additionalProperties": false
            }),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            let mut paths_value = coerce_to_array(input.get("paths").cloned());
            let mut issues = Vec::new();
            apply_top_level_window(&input, &mut paths_value, &mut issues);
            let entries = match &paths_value {
                Some(Value::Array(a)) if a.is_empty() => {
                    issues.push(("paths".to_string(), "Paths cannot be empty".to_string()));
                    Vec::new()
                }
                Some(Value::Array(a)) => a
                    .iter()
                    .enumerate()
                    .filter_map(|(i, e)| validate_entry(i, e, &mut issues))
                    .collect(),
                other => {
                    issues.push(("paths".to_string(), expected("array", other.as_ref())));
                    Vec::new()
                }
            };
            if !issues.is_empty() {
                return Err(invalid("read_files", &issues, None));
            }
            // `cwd` (owner 2026-10-30, job 6e85d5ba): relative paths resolve against it; an
            // absolute path ignores it (`Path::join` keeps the absolute side).
            let base = input.get("cwd").and_then(Value::as_str).map(str::trim);
            let entries: Vec<(String, Window)> = match base.filter(|b| !b.is_empty()) {
                Some(base) => entries
                    .into_iter()
                    .map(|(path, window)| {
                        let joined = std::path::Path::new(base).join(&path);
                        (joined.to_string_lossy().into_owned(), window)
                    })
                    .collect(),
                None => entries,
            };
            let mut requested: Vec<String> = Vec::new();
            let mut windows: HashMap<String, Vec<Window>> = HashMap::new();
            let mut seen: HashMap<String, HashSet<String>> = HashMap::new();
            for (path, window) in entries {
                if !requested.contains(&path) {
                    requested.push(path.clone());
                }
                let fmt = |n: Option<i64>| n.map(|n| n.to_string()).unwrap_or_default(); // silent-ok: absent offset/limit is part of the dedupe key, empty is the right value
                let key = format!("{}:{}", fmt(window.offset), fmt(window.limit));
                let seen = seen.entry(path.clone()).or_default();
                if seen.contains(&key) || seen.contains(":") {
                    continue;
                }
                seen.insert(key.clone());
                if key == ":" {
                    windows.insert(path, vec![window]);
                } else {
                    windows.entry(path).or_default().push(window);
                }
            }
            log(
                Level::Info,
                "read_files: reading",
                json!({"files": requested.len()}),
            );
            let mut media = Vec::new();
            let mut files = get_files(ctx, &requested, &windows);
            for (path, content) in files.iter_mut().filter(|(_, c)| c == IMAGE_PENDING) {
                let parts = super::image::ViewImage::new().view(path, &ctx.cwd).await;
                let (text, picture) = super::image::content_and_media(&parts);
                *content = text;
                media.extend(picture);
            }
            let items: Vec<String> = files
                .into_iter()
                .map(|(path, content)| {
                    format!(
                        "{{\"path\":{},\"content\":{},\"referencedBy\":{{}}}}",
                        Value::String(path),
                        Value::String(content)
                    )
                })
                .collect();
            let out = format!("[{}]", items.join(","));
            if media.is_empty() {
                return Ok(out);
            }
            // Parts: the loop sends the file list as the tool message, each picture after it.
            let list: Value = serde_json::from_str(&out).unwrap_or(Value::Null); // silent-ok: built just above from valid JSON
            let mut parts = vec![json!({"type": "json", "value": list})];
            parts.extend(media);
            Ok(Value::Array(parts).to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commas_group_thousands() {
        assert_eq!(commas(0), "0");
        assert_eq!(commas(999), "999");
        assert_eq!(commas(1_000), "1,000");
        assert_eq!(commas(100_001), "100,001");
        assert_eq!(commas(1_234_567), "1,234,567");
    }

    #[test]
    fn js_key_order_puts_index_keys_first() {
        let mut v: Vec<(String, String)> = ["b", "10", "a", "2", "02"]
            .iter()
            .map(|k| (k.to_string(), String::new()))
            .collect();
        js_key_order(&mut v);
        let keys: Vec<&str> = v.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["2", "10", "b", "a", "02"]);
    }

    #[test]
    fn real_tokenizer_counts_with_fudge_factor() {
        assert_eq!(count_tokens(""), 0);
        assert!(count_tokens("hello world") >= 2);
    }
}
