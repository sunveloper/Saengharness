// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! `write_file` and `str_replace` (`edit_files` dropped 2026-10-27: several str_replace calls).
//! Rules: docs/harness.md#tools.
//!
//! The final content is written directly to disk (no patch round trip).

use common::llm::ToolDef;
use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};

use super::files::read_optional;
use super::{Tool, ToolCtx, ToolError, coerce_to_array, expected, log, paths};
use crate::log::Level;

const SAME_CONTENT: &str = "The new content was the same as the old content, skipping.";
const WRITE_FAILED: &str =
    "Failed to write to file: file path caused an error or file could not be written";
const NO_FILE: &str =
    "The file does not exist, skipping. Please use the write_file tool to create the file.";
const STR_REPLACE_HINT: &str = "Expected shape: { \"path\": string, \"replacements\": [{ \"oldString\": string, \"newString\": string, \"allowMultiple\"?: boolean }] }.";
const WRITE_FILE_HINT: &str = "Expected shape: { \"path\": string, \"instructions\"?: string, \"content\": string }. Quote string values and escape newlines/quotes inside content.";

/// One model-visible edit result, keys in a fixed order. `str_replace` adds `eol` (`lf` | `crlf` |
/// `mixed`, the file after the edit) and `replaced` (one line per replacement: the strategy that
/// matched and the 1-based line(s); feedback theme 19 / +L#50, docs/llm-feedback-triage.md).
enum FileResult {
    Ok {
        file: String,
        message: String,
        eol: Option<&'static str>,
        replaced: Vec<String>,
    },
    Err {
        file: String,
        error: String,
    },
}

impl FileResult {
    fn to_json(&self) -> String {
        let s = |v: &str| Value::String(v.to_string()).to_string();
        match self {
            FileResult::Ok {
                file,
                message,
                eol,
                replaced,
            } => {
                let mut out = format!("{{\"file\":{},\"message\":{}", s(file), s(message));
                if let Some(eol) = eol {
                    out.push_str(&format!(",\"eol\":{}", s(eol)));
                }
                if !replaced.is_empty() {
                    out.push_str(&format!(",\"replaced\":{}", Value::from(replaced.clone())));
                }
                out.push('}');
                out
            }
            FileResult::Err { file, error } => {
                format!("{{\"file\":{},\"errorMessage\":{}}}", s(file), s(error))
            }
        }
    }
}

// ---- validation ---------------------------------------------------------------------------

struct Issue {
    path: String,
    message: String,
    /// `(file index, replacement index, field)` for a missing oldString/newString.
    missing: Option<(Option<usize>, usize, &'static str)>,
}

impl Issue {
    fn new(path: String, message: String) -> Self {
        Issue {
            path,
            message,
            missing: None,
        }
    }
}

#[derive(Debug, Clone)]
struct Replacement {
    old: String,
    new: String,
    allow_multiple: bool,
}

const REPLACEMENT_KEYS: [&str; 9] = [
    "oldString",
    "newString",
    "allowMultiple",
    "old",
    "old_str",
    "old_string",
    "new",
    "new_str",
    "new_string",
];

/// [`StrReplace`]'s extra keys: the flat replacement keys, plus `write_file`'s `instructions`
/// (owner 2026-10-30, job b2b1d30e: models mix the two up), which is dropped.
const STR_REPLACE_ALIASES: [&str; 10] = [
    "oldString",
    "newString",
    "allowMultiple",
    "old",
    "old_str",
    "old_string",
    "new",
    "new_str",
    "new_string",
    "instructions",
];

/// `nestFlatReplacement`: `{path, oldString, newString}` becomes `{path, replacements: [{..}]}`.
fn nest_flat_replacement(v: Value) -> Value {
    let Value::Object(entry) = v else { return v };
    if entry.contains_key("replacements")
        || !REPLACEMENT_KEYS.iter().any(|k| entry.contains_key(*k))
    {
        return Value::Object(entry);
    }
    let (mut rest, mut replacement) = (Map::new(), Map::new());
    for (k, v) in entry {
        if REPLACEMENT_KEYS.contains(&k.as_str()) {
            replacement.insert(k, v);
        } else {
            rest.insert(k, v);
        }
    }
    rest.insert("replacements".into(), json!([replacement]));
    Value::Object(rest)
}

/// Tool-call markup that leaks into a string `replacements` (2026-10-31, real sub-agent logs):
/// the model's own `[{"oldString">` / `<parameter name="oldString">` opener. `(marker, escaped)`:
/// `escaped` = the JSON-escaped spelling, whose text is escaped too.
const LEAKED_OPENERS: [(&str, bool); 3] = [
    ("[{\"oldString\">", false),
    ("[{\\\"oldString\\\">", true),
    ("<parameter name=\"oldString\">", false),
];
const NEW_STRING_KEYS: [&str; 4] = ["newString", "new_string", "new_str", "new"];
const NEW_STRING_SEAM: &str = "\",\"newString\":\"";

/// JSON string escapes (`\n \t \r \" \ \/`) resolved leniently: anything else stays as written.
fn lenient_unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\u{5c}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('"') => out.push('"'),
            Some('/') => out.push('/'),
            Some('\u{5c}') => out.push('\u{5c}'),
            Some(other) => {
                out.push('\u{5c}');
                out.push(other);
            }
            None => out.push('\u{5c}'),
        }
    }
    out
}

/// `replacements` arrived as a JSON-encoded string: the parsed array (an object becomes a
/// one-element array) replaces it. A string that is no JSON array/object and starts with leaked
/// tool-call markup: `{old} + the top-level newString` (or a trailing `","newString":"..."}]`
/// inside the string) becomes the one replacement it meant. Anything else is returned as is, so
/// validation reports it.
fn recover_string_replacements(v: Value) -> Value {
    let Value::Object(mut entry) = v else {
        return v;
    };
    let Some(Value::String(text)) = entry.get("replacements") else {
        return Value::Object(entry);
    };
    match serde_json::from_str::<Value>(text) {
        Ok(parsed @ Value::Array(_)) => {
            entry.insert("replacements".into(), parsed);
            return Value::Object(entry);
        }
        Ok(parsed @ Value::Object(_)) => {
            entry.insert("replacements".into(), json!([parsed]));
            return Value::Object(entry);
        }
        _ => {}
    }
    let trimmed = text.trim_start();
    let Some((marker, escaped)) = LEAKED_OPENERS
        .iter()
        .find(|(marker, _)| trimmed.starts_with(marker))
    else {
        return Value::Object(entry);
    };
    let mut rest = &trimmed[marker.len()..];
    if marker.starts_with("<parameter") {
        rest = rest
            .strip_prefix("\r\n")
            .or_else(|| rest.strip_prefix('\n'))
            .unwrap_or(rest);
    }
    let top_new = NEW_STRING_KEYS
        .iter()
        .find_map(|key| entry.get(*key).and_then(Value::as_str))
        .map(str::to_owned);
    let (old, new, escaped) = match top_new {
        Some(new) => (rest.to_owned(), new, *escaped),
        None => {
            let Some(at) = rest.rfind(NEW_STRING_SEAM) else {
                return Value::Object(entry);
            };
            let tail = &rest[at + NEW_STRING_SEAM.len()..];
            let tail = tail
                .strip_suffix("\"}]")
                .or_else(|| tail.strip_suffix("\"}"))
                .or_else(|| tail.strip_suffix('"'))
                .unwrap_or(tail);
            (rest[..at].to_owned(), lenient_unescape(tail), true)
        }
    };
    let old = old.strip_suffix("</parameter>").unwrap_or(&old);
    let old = if escaped {
        lenient_unescape(old)
    } else {
        old.to_owned()
    };
    let mut replacement = Map::new();
    replacement.insert("oldString".into(), Value::String(old));
    replacement.insert("newString".into(), Value::String(new));
    if let Some(Value::Bool(multiple)) = entry.get("allowMultiple") {
        replacement.insert("allowMultiple".into(), Value::Bool(*multiple));
    }
    log(
        Level::Info,
        "str_replace: recovered a string replacements",
        json!({"shape": marker}),
    );
    entry.insert("replacements".into(), json!([replacement]));
    Value::Object(entry)
}

/// `normalizeReplacementAliases`: `old_str` etc. fill a missing `oldString` / `newString`.
fn normalize_aliases(v: Value) -> Value {
    let Value::Object(mut o) = v else { return v };
    for (target, aliases) in [
        ("oldString", ["old", "old_str", "old_string"]),
        ("newString", ["new", "new_str", "new_string"]),
    ] {
        if o.contains_key(target) {
            continue;
        }
        if let Some(v) = aliases
            .iter()
            .find_map(|a| o.get(*a).filter(|v| v.is_string()))
        {
            o.insert(target.into(), v.clone());
        }
    }
    Value::Object(o)
}

fn check_path(value: Option<&Value>, at: String, issues: &mut Vec<Issue>) -> String {
    match value {
        Some(Value::String(s)) if s.is_empty() => {
            issues.push(Issue::new(at, "Path cannot be empty".into()));
            String::new()
        }
        Some(Value::String(s)) => s.clone(),
        other => {
            issues.push(Issue::new(at, expected("string", other)));
            String::new()
        }
    }
}

/// About 20 chars of `s` around the serde error position (1-based line and column).
fn error_snippet(s: &str, line: usize, column: usize) -> String {
    let text = s.lines().nth(line.saturating_sub(1)).unwrap_or("");
    let chars: Vec<char> = text.chars().collect();
    let at = column.saturating_sub(1).min(chars.len());
    chars[at.saturating_sub(10)..(at + 10).min(chars.len())]
        .iter()
        .collect()
}

/// The `replacements` schema at `at` (`replacements` or `files.N.replacements`).
fn check_replacements(
    value: Option<&Value>,
    at: &str,
    file: Option<usize>,
    issues: &mut Vec<Issue>,
) -> Vec<Replacement> {
    // A string `coerce_to_array` cannot parse as an array would be wrapped and fail as
    // `.0 expected object, received string`; name the real cause instead.
    if let Some(Value::String(s)) = value
        && let parsed = serde_json::from_str::<Value>(s)
        && !matches!(parsed, Ok(Value::Array(_)))
    {
        let detail = match parsed {
            Err(e) => format!(" ({e}, near `{}`)", error_snippet(s, e.line(), e.column())),
            Ok(_) => String::new(),
        };
        issues.push(Issue::new(
            at.into(),
            format!("{at} is a string that is not a valid JSON array{detail}; send a raw array of {{oldString, newString}} objects, not a string. Edit and str_replace are one tool with the same arguments."),
        ));
        return Vec::new();
    }
    let items = match coerce_to_array(value.cloned()) {
        Some(Value::Array(a)) => a,
        other => {
            issues.push(Issue::new(at.into(), expected("array", other.as_ref())));
            return Vec::new();
        }
    };
    if items.is_empty() {
        issues.push(Issue::new(at.into(), "Replacements cannot be empty".into()));
    }
    let mut out = Vec::new();
    for (i, item) in items.into_iter().enumerate() {
        let o = match normalize_aliases(item) {
            Value::Object(o) => o,
            other => {
                issues.push(Issue::new(
                    format!("{at}.{i}"),
                    expected("object", Some(&other)),
                ));
                continue;
            }
        };
        let mut string_field = |field: &'static str| match o.get(field) {
            Some(Value::String(s)) => Some(s.clone()),
            None => {
                issues.push(Issue {
                    path: format!("{at}.{i}.{field}"),
                    message: expected("string", None),
                    missing: Some((file, i, field)),
                });
                None
            }
            other => {
                issues.push(Issue::new(
                    format!("{at}.{i}.{field}"),
                    expected("string", other),
                ));
                None
            }
        };
        let old = string_field("oldString");
        let new = string_field("newString");
        if old.as_deref() == Some("") {
            issues.push(Issue::new(
                format!("{at}.{i}.oldString"),
                "oldString cannot be empty".into(),
            ));
        }
        let allow_multiple = match o.get("allowMultiple") {
            None => false,
            Some(Value::Bool(b)) => *b,
            other => {
                issues.push(Issue::new(
                    format!("{at}.{i}.allowMultiple"),
                    expected("boolean", other),
                ));
                false
            }
        };
        if let (Some(old), Some(new)) = (old, new) {
            out.push(Replacement {
                old,
                new,
                allow_multiple,
            });
        }
    }
    out
}

/// `Invalid parameters for <tool>:` + the missing-field summary (when every issue is a missing
/// oldString/newString) or one line per issue, + the tool's shape hint.
fn invalid_error(tool: &str, issues: &[Issue], hint: &str) -> ToolError {
    let missing: Vec<String> = issues
        .iter()
        .filter_map(|i| i.missing)
        .map(|(file, idx, field)| match file {
            Some(f) => format!("- files[{f}].replacements[{idx}].{field}"),
            None => format!("- replacements[{idx}].{field}"),
        })
        .collect();
    let body = if tool != "write_file" && !missing.is_empty() && missing.len() == issues.len() {
        format!(
            "Missing required replacement fields:\n{}\n\nIf the intent is deletion, set \"newString\": \"\" explicitly.",
            missing.join("\n")
        )
    } else {
        issues
            .iter()
            .map(|i| {
                let path = if i.path.is_empty() { "(root)" } else { &i.path };
                format!("- {path}: {}", i.message)
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    log(
        Level::Info,
        "edit: invalid parameters",
        json!({"tool": tool, "issues": issues.len()}),
    );
    ToolError::Invalid(format!("Invalid parameters for {tool}:\n{body}\n\n{hint}"))
}

// ---- processing ---------------------------------------------------------------------------

/// Strips one fenced block: "```lang\n...\n```" becomes its inner text.
pub fn clean_markdown_code_block(content: &str) -> String {
    let inner = content
        .strip_prefix("```")
        .map(|r| r.trim_start_matches(|c: char| c.is_ascii_alphabetic()))
        .and_then(|r| r.strip_prefix('\n'))
        .and_then(|r| r.strip_suffix("\n```"));
    inner.unwrap_or(content).to_string()
}

fn line_ending(content: &str) -> &'static str {
    if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn net_brackets(s: &str) -> i64 {
    s.chars()
        .map(|c| match c {
            '(' | '[' | '{' => 1,
            ')' | ']' | '}' => -1,
            _ => 0,
        })
        .sum()
}

/// `detectTruncatedRewrite`: a much shorter rewrite of a balanced file that ends with open
/// brackets is a cut-off copy. Returns the refusal message.
fn truncated_rewrite(raw: &str, old: &str, new: &str) -> Option<String> {
    let old_lines = old.split('\n').count();
    if old_lines < 30 || (utf16_len(new) as f64) >= utf16_len(old) as f64 * 0.6 {
        return None;
    }
    if net_brackets(old) != 0 {
        return None;
    }
    let open = net_brackets(new);
    if open <= 0 {
        return None;
    }
    let trimmed = new.trim_end();
    let last = trimmed[trimmed.rfind('\n').map_or(0, |i| i + 1)..].trim();
    let units: Vec<u16> = last.encode_utf16().collect();
    let last = if units.len() > 120 {
        format!("…{}", String::from_utf16_lossy(&units[units.len() - 120..]))
    } else {
        last.to_string()
    };
    let new_lines = new.split('\n').count();
    let s = if open == 1 { "" } else { "s" };
    log(
        Level::Warn,
        "write_file: refused a cut-off rewrite",
        json!({"path": raw, "old_lines": old_lines, "new_lines": new_lines, "open": open}),
    );
    Some(format!(
        "Refused to write `{raw}`: the new content ({new_lines} lines) is far shorter than the current file ({old_lines} lines) and ends with {open} unclosed bracket{s} (last line: `{last}`), so it looks like a cut-off copy of the file. Nothing was written; the file on disk is unchanged. To change part of this file, use str_replace. If you really mean to replace the whole file, send its complete new content in a single write_file call."
    ))
}

/// What to put on disk after processing a block.
struct Planned {
    content: String,
    /// Whole-file write (create/overwrite) vs an edit of an existing file.
    whole: bool,
    messages: Vec<String>,
    /// `str_replace` only: one line per applied replacement (strategy + 1-based line numbers).
    replaced: Vec<String>,
    /// `str_replace` only: entries that did not apply.
    failed: usize,
}

/// `processFileBlock` for write_file.
fn process_file_block(raw: &str, initial: Option<&str>, content: &str) -> Result<Planned, String> {
    let Some(initial) = initial else {
        return Ok(Planned {
            content: clean_markdown_code_block(content),
            whole: true,
            messages: Vec::new(),
            replaced: Vec::new(),
            failed: 0,
        });
    };
    if content == initial {
        return Err(SAME_CONTENT.into());
    }
    let eol = line_ending(initial);
    let old = initial.replace("\r\n", "\n");
    let new = content.replace("\r\n", "\n");
    if let Some(msg) = truncated_rewrite(raw, &old, &new) {
        return Err(msg);
    }
    if old == new {
        return Err(SAME_CONTENT.into());
    }
    Ok(Planned {
        content: new.replace('\n', eol),
        whole: false,
        messages: Vec::new(),
        replaced: Vec::new(),
        failed: 0,
    })
}

fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

fn indented(text: &str, prefix: &str) -> String {
    text.split('\n')
        .map(|l| {
            if l.is_empty() {
                l.to_string()
            } else {
                format!("{prefix}{l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Byte ranges of `content` to replace.
type Ranges = Vec<(usize, usize)>;

/// Which `match_old` strategy found the ranges; the model reads it back in `replaced`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Strategy {
    Exact,
    /// The whitespace prefix every `oldString` line needed to match.
    Indented(String),
    Whitespace,
}

impl Strategy {
    fn label(&self) -> String {
        match self {
            Strategy::Exact => "exact".into(),
            Strategy::Indented(p) => {
                let (n, unit) = if p.starts_with('\t') {
                    (p.len(), "tab")
                } else {
                    (p.len(), "space")
                };
                format!("indented by {n} {unit}{}", if n == 1 { "" } else { "s" })
            }
            Strategy::Whitespace => "ignoring whitespace".into(),
        }
    }
}

/// `"exact at line 3"` / `"exact at lines 1, 3"` from the 1-based lines of `starts` in
/// `content` (`folded` = the CRLF-folded text the ranges index).
fn replaced_line(folded: &str, ranges: &Ranges, strategy: &Strategy, suffix: &str) -> String {
    let lines: Vec<String> = ranges
        .iter()
        .map(|(s, _)| (folded[..*s].matches('\n').count() + 1).to_string())
        .collect();
    let at = if lines.len() == 1 {
        format!("line {}", lines[0])
    } else {
        format!("lines {}", lines.join(", "))
    };
    format!("{} at {at}{suffix}", strategy.label())
}

/// The EOL the model sees in the result: `lf`, `crlf`, or `mixed` when both occur.
fn eol_label(content: &str) -> &'static str {
    let crlf = content.matches("\r\n").count();
    let lf = content.matches('\n').count() - crlf;
    match (crlf, lf) {
        (0, _) => "lf",
        (_, 0) => "crlf",
        _ => "mixed",
    }
}

fn too_many(count: usize, old: &str) -> String {
    format!(
        "Found {count} occurrences of {} in the file. Please try again with a longer (more specified) old string or set allowMultiple to true.",
        Value::String(old.into())
    )
}

/// `tryMatchOldStr`: the ranges of `content` to replace and the strategy that found them, or the
/// model-visible error. Every strategy (exact, extra indentation, whitespace-insensitive) counts
/// its matches: more than one without `allow_multiple` is an error, never a replace-all.
fn match_old(content: &str, old: &str, allow_multiple: bool) -> Result<(Ranges, Strategy), String> {
    let all = |needle: &str| -> Ranges {
        content
            .match_indices(needle)
            .map(|(i, m)| (i, i + m.len()))
            .collect()
    };
    let exact = all(old);
    if exact.len() == 1 || (exact.len() > 1 && allow_multiple) {
        return Ok((exact, Strategy::Exact));
    }
    if exact.len() > 1 {
        return Err(too_many(exact.len(), old));
    }
    let prefixes = (1..=12)
        .map(|i| " ".repeat(i))
        .chain((1..=6).map(|i| "\t".repeat(i)));
    for prefix in prefixes {
        let hits = all(&indented(old, &prefix));
        if hits.is_empty() {
            continue;
        }
        if hits.len() > 1 && !allow_multiple {
            log(
                Level::Warn,
                "str_replace: indented match ambiguous",
                json!({"count": hits.len()}),
            );
            return Err(too_many(hits.len(), old));
        }
        log(
            Level::Info,
            "str_replace: matched with extra indentation",
            json!({"count": hits.len(), "prefix": prefix.len()}),
        );
        return Ok((hits, Strategy::Indented(prefix)));
    }
    let search: String = old.chars().filter(|c| !is_js_whitespace(*c)).collect();
    if search.is_empty() {
        log(
            Level::Warn,
            "str_replace: whitespace-only oldString not found",
            json!({}),
        );
        return Err(not_found(old, content));
    }
    let chars: Vec<(usize, char)> = content.char_indices().collect();
    // Char index (into `chars`) of each non-whitespace char, in order.
    let solid: Vec<usize> = (0..chars.len())
        .filter(|&i| !is_js_whitespace(chars[i].1))
        .collect();
    let squashed: String = solid.iter().map(|&i| chars[i].1).collect();
    let want = search.chars().count();
    let byte = |i: usize| chars.get(i).map_or(content.len(), |c| c.0);
    let hits: Ranges = squashed
        .match_indices(&search)
        .map(|(b, _)| {
            let t = squashed[..b].chars().count();
            // The walk starts right after the last counted char, so leading blanks on
            // the match's own line join (newString's indentation replaces oldString's). A newline
            // before it does not join: the line above was merged into the replacement (feedback
            // theme 19, docs/llm-feedback-triage.md).
            let start = if t == 0 { 0 } else { solid[t - 1] + 1 };
            let start = (start..solid[t])
                .rev()
                .find(|&i| chars[i].1 == '\n')
                .map_or(start, |nl| nl + 1);
            (byte(start), byte(solid[t + want - 1] + 1))
        })
        .collect();
    if hits.len() > 1 && !allow_multiple {
        log(
            Level::Warn,
            "str_replace: whitespace-insensitive match ambiguous",
            json!({"count": hits.len()}),
        );
        return Err(too_many(hits.len(), old));
    }
    if !hits.is_empty() {
        log(
            Level::Warn,
            "str_replace: exact match failed, matched ignoring whitespace",
            json!({"count": hits.len()}),
        );
        return Ok((hits, Strategy::Whitespace));
    }
    Err(not_found(old, content))
}

/// The indentation arm's `newString`: when the model wrote `new` at `old`'s own indentation
/// (same leading whitespace on their first lines), the file's extra `prefix` is added to every
/// line of `new` as well, so the replacement lands at the depth the match was found. A `new`
/// written at another indentation is taken as given (the model chose it; feedback L#1's
/// IndentationError came from the first case).
fn reindent_new(old: &str, new: &str, prefix: &str) -> (String, &'static str) {
    let lead = |s: &str| -> String { s.chars().take_while(|c| *c == ' ' || *c == '\t').collect() };
    if lead(old) == lead(new) {
        (indented(new, prefix), " (newString indented the same)")
    } else {
        (new.to_string(), " (newString kept as given)")
    }
}

fn not_found(old: &str, content: &str) -> String {
    // Hint only when un-escaping the literal `\n` would make the text appear (never applied).
    let escaped =
        old.contains("\\n") && !old.contains('\n') && content.contains(&old.replace("\\n", "\n"));
    let hint = if escaped {
        " oldString contains literal \\n escapes; send real newlines."
    } else {
        ""
    };
    format!(
        "The old string {} was not found in the file, skipping. Please try again with a different old string that matches the file content exactly.{hint}",
        Value::String(old.into())
    )
}

/// `text` with CRLF folded to LF, plus each output byte's offset in `text` (one extra entry for
/// the end), so a match in the folded text maps back to the original.
fn fold_crlf(text: &str) -> (String, Vec<usize>) {
    let bytes = text.as_bytes();
    let (mut out, mut map) = (
        Vec::with_capacity(bytes.len()),
        Vec::with_capacity(bytes.len() + 1),
    );
    let mut i = 0;
    while i < bytes.len() {
        map.push(i);
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            out.push(b'\n');
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    map.push(bytes.len());
    // Only a `\r` before `\n` was dropped, so the bytes stay valid UTF-8.
    (String::from_utf8(out).unwrap_or_default(), map) // silent-ok: only CR before LF was dropped, bytes stay valid UTF-8
}

/// The line ending `new` gets when it replaces `text[start..end]`: the region's own EOL, else
/// the EOL of the line it sits on, else the file's.
fn eol_at(text: &str, start: usize, end: usize) -> &'static str {
    let region = &text[start..end];
    if region.contains("\r\n") {
        return "\r\n";
    }
    if region.contains('\n') {
        return "\n";
    }
    match text[end..].find('\n') {
        Some(p) if text[..end + p].ends_with('\r') => "\r\n",
        Some(_) => "\n",
        None => line_ending(text),
    }
}

/// `processStrReplace`. `Err` carries the model-visible error. Matching runs on CRLF-folded text;
/// replacements splice into the original, so untouched lines keep their own line endings.
fn process_str_replace(initial: Option<&str>, reps: &[Replacement]) -> Result<Planned, String> {
    let Some(initial) = initial else {
        return Err(NO_FILE.into());
    };
    let mut current = initial.to_string();
    let mut messages = Vec::new();
    let mut replaced = Vec::new();
    let mut failed = 0;
    for r in reps {
        if r.old.is_empty() {
            failed += 1;
            messages.push(
                "The old string was empty, which does not match any content, skipping.".to_string(),
            );
            continue;
        }
        let (folded, map) = fold_crlf(&current);
        let old = r.old.replace("\r\n", "\n");
        let new = r.new.replace("\r\n", "\n");
        match match_old(&folded, &old, r.allow_multiple) {
            Ok((ranges, strategy)) => {
                let (new, suffix) = match &strategy {
                    Strategy::Indented(prefix) => reindent_new(&old, &new, prefix),
                    _ => (new, ""),
                };
                replaced.push(replaced_line(&folded, &ranges, &strategy, suffix));
                let mut next = String::with_capacity(current.len());
                let mut last = 0;
                for (s, e) in ranges {
                    let (s, e) = (map[s], map[e]);
                    next.push_str(&current[last..s]);
                    next.push_str(&new.replace('\n', eol_at(&current, s, e)));
                    last = e;
                }
                next.push_str(&current[last..]);
                current = next;
            }
            Err(mut e) => {
                failed += 1;
                // `folded` is CRLF-normalised, so the file's real EOL is named here.
                if e.contains("was not found in the file") {
                    e.push_str(&format!(" File EOL: {}.", eol_label(&current)));
                }
                messages.push(e);
            }
        }
    }
    if current == initial {
        messages.push("No change to the file".into());
        return Err(messages.join("\n\n"));
    }
    if failed > 0 {
        let head = format!("{failed} of {} replacements NOT applied:", reps.len());
        messages = vec![format!(
            "{head} {}",
            messages.join(
                "

"
            )
        )];
    }
    Ok(Planned {
        content: current,
        whole: false,
        messages,
        replaced,
        failed,
    })
}

/// `changeFile`: writes the planned content and returns the client result. A sub-agent's write
/// into its parent's working tree is refused first (`super::worktree`, owner 2026-11-16).
fn change_file(ctx: &ToolCtx, raw: &str, planned: &Planned) -> FileResult {
    let resolved = paths::resolve(&ctx.cwd, raw);
    let file = resolved.display.to_string_lossy().into_owned();
    if let Some(error) = super::worktree::parent_tree_denial(&ctx.cwd, &resolved.full) {
        return FileResult::Err { file, error };
    }
    // In-place workspace (design thread-settings P1): no own write while an editing child runs.
    if crate::shell_guard::in_place()
        && let Some(holder) = super::editor_lock::holder(&ctx.session_dir)
    {
        super::log(
            crate::log::Level::Warn,
            "workspace: parent write refused while an editor runs",
            serde_json::json!({"op": "workspace.editor_lock", "action": "refused", "path": file, "holder": holder}),
        );
        let error = super::editor_lock::refusal(&format!("writing {file}"), &holder);
        return FileResult::Err { file, error };
    }
    let existed = resolved.full.is_file();
    let written = (|| {
        if planned.whole
            && let Some(parent) = resolved.full.parent()
        {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&resolved.full, &planned.content)
    })();
    match written {
        Ok(()) => {
            let message = if !planned.whole {
                "String replace applied successfully."
            } else if existed {
                "Overwrote file successfully."
            } else {
                "Created file successfully."
            };
            log(
                Level::Info,
                "edit: file written",
                json!({"path": file.to_string(), "message": message, "replaced": planned.replaced}),
            );
            crate::write_ledger::record(
                &ctx.session_dir,
                &crate::write_ledger::agent_id(),
                &resolved.full,
            );
            FileResult::Ok {
                file,
                message: message.into(),
                eol: (!planned.replaced.is_empty()).then(|| eol_label(&planned.content)),
                replaced: planned.replaced.clone(),
            }
        }
        Err(e) => {
            log(
                Level::Warn,
                "edit: write failed",
                json!({"path": file.to_string(), "error": e.to_string()}),
            );
            FileResult::Err {
                file,
                error: WRITE_FAILED.into(),
            }
        }
    }
}

/// One str_replace block against `base` (`None` = read disk), messages prepended to the result.
/// Returns the result and the content now on disk when the write succeeded.
fn apply_replacements(
    ctx: &ToolCtx,
    raw: &str,
    base: Option<String>,
    reps: &[Replacement],
) -> (FileResult, Option<String>) {
    match process_str_replace(base.as_deref(), reps) {
        Err(error) => {
            log(Level::Info, "str_replace: no change", json!({"path": raw}));
            (
                FileResult::Err {
                    file: raw.into(),
                    error,
                },
                None,
            )
        }
        Ok(planned) => match change_file(ctx, raw, &planned) {
            FileResult::Ok {
                file,
                message,
                eol,
                replaced,
            } => {
                let mut parts = planned.messages.clone();
                if planned.failed == 0 {
                    parts.push(message);
                }
                (
                    FileResult::Ok {
                        file,
                        message: parts.join("\n\n"),
                        eol,
                        replaced,
                    },
                    Some(planned.content),
                )
            }
            err => (err, None),
        },
    }
}

// ---- tools --------------------------------------------------------------------------------

fn replacement_schema() -> Value {
    json!({
        "type": "object",
        "description": "Pair of oldString and newString values.",
        "properties": {
            "oldString": {
                "type": "string",
                "minLength": 1,
                "description": "The string to replace. This must be an *exact match* of the string you want to replace, including whitespace and punctuation."
            },
            "newString": {
                "type": "string",
                "description": "The string to replace the corresponding oldString with. Can be empty to delete."
            },
            "allowMultiple": {
                "type": "boolean",
                "default": false,
                "description": "Whether to allow multiple replacements of oldString."
            }
        },
        "required": ["oldString", "newString"],
        "additionalProperties": false
    })
}

pub struct WriteFile;

const WRITE_FILE_DESCRIPTION: &str = r#"Create or replace a file with the given content.

Format the `content` parameter with the entire content of the file.

#### Additional Info

Do not use this tool to delete or rename a file. Instead run a terminal command for that.

Examples:

Example 1 - Simple file creation:
<write_file_params_example>
{
  "path": "new-file.ts",
  "instructions": "Prints Hello, world",
  "content": "console.log(\"Hello, world!\");"
}
</write_file_params_example>

Example 2 - Overwriting a file:
<write_file_params_example>
{
  "path": "foo.ts",
  "instructions": "Update foo function",
  "content": "function foo() {\n  doSomethingNew();\n}\n  \nfunction bar() {\n  doSomethingOld();\n}\n"
}
</write_file_params_example>"#;

impl Tool for WriteFile {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "write_file".into(),
            description: Some(WRITE_FILE_DESCRIPTION.into()),
            parameters: json!({
                "type": "object",
                "description": "Create or overwrite a file with the given content.",
                "properties": {
                    "path": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Path to the file relative to the **project root**"
                    },
                    "instructions": {
                        "type": "string",
                        "description": "What the change is intended to do in only one sentence."
                    },
                    "content": {
                        "type": "string",
                        "description": "Complete file content to write to the file."
                    }
                },
                "required": ["path", "content"],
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
            let mut issues = Vec::new();
            let raw = check_path(input.get("path"), "path".into(), &mut issues);
            match input.get("instructions") {
                None | Some(Value::String(_)) => {}
                other => issues.push(Issue::new("instructions".into(), expected("string", other))),
            }
            let content = match input.get("content") {
                Some(Value::String(s)) => s.strip_prefix('\n').unwrap_or(s).to_string(),
                other => {
                    issues.push(Issue::new("content".into(), expected("string", other)));
                    String::new()
                }
            };
            if !issues.is_empty() {
                return Err(invalid_error("write_file", &issues, WRITE_FILE_HINT));
            }
            log(
                Level::Info,
                "write_file: writing",
                json!({"path": raw.to_string()}),
            );
            let base = read_optional(ctx, &raw);
            let result = match process_file_block(&raw, base.as_deref(), &content) {
                Err(error) => {
                    log(
                        Level::Info,
                        "write_file: skipped",
                        json!({"path": raw.to_string(), "error": error.to_string()}),
                    );
                    FileResult::Err { file: raw, error }
                }
                Ok(planned) => change_file(ctx, &raw, &planned),
            };
            Ok(result.to_json())
        })
    }
}

pub struct StrReplace;

const STR_REPLACE_DESCRIPTION: &str = r#"Use this tool to make edits within existing files.

Important:
Write line breaks as plain \n in oldString/newString: matching ignores CRLF and the file keeps its own line endings.
Replacements apply in order; each one matches the text the earlier entries produced. If any entry fails, the result starts with `k of n replacements NOT applied` and the rest are still applied.
If you are making multiple edits in a row to a file, use only one str_replace call with multiple replacements instead of multiple str_replace tool calls.

Example:
<str_replace_params_example>
{
  "path": "path/to/file",
  "replacements": [
    {
      "oldString": "This is the old string",
      "newString": "This is the new string"
    },
    {
      "oldString": "\n\t\t// @saengharness delete this log line please\n\t\tconsole.log(\"Hello, world!\");\n",
      "newString": "\n"
    },
    {
      "oldString": "\nfoo:",
      "newString": "\nbar:",
      "allowMultiple": true
    }
  ]
}
</str_replace_params_example>"#;

impl Tool for StrReplace {
    fn aliases(&self) -> &'static [&'static str] {
        &STR_REPLACE_ALIASES
    }

    fn def(&self) -> ToolDef {
        ToolDef {
            name: "str_replace".into(),
            description: Some(STR_REPLACE_DESCRIPTION.into()),
            parameters: json!({
                "type": "object",
                "description": "Replace strings in a file with new strings.",
                "properties": {
                    "path": {
                        "type": "string",
                        "minLength": 1,
                        "description": "The path to the file to edit."
                    },
                    "replacements": {
                        "type": "array",
                        "description": "Array of replacements to make.",
                        "minItems": 1,
                        "items": replacement_schema()
                    }
                },
                "required": ["path", "replacements"],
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
            let input = recover_string_replacements(nest_flat_replacement(input));
            let mut issues = Vec::new();
            let raw = check_path(input.get("path"), "path".into(), &mut issues);
            let reps =
                check_replacements(input.get("replacements"), "replacements", None, &mut issues);
            if !issues.is_empty() {
                return Err(invalid_error("str_replace", &issues, STR_REPLACE_HINT));
            }
            log(
                Level::Info,
                "str_replace: editing",
                json!({"path": raw.to_string(), "replacements": reps.len()}),
            );
            let base = read_optional(ctx, &raw);
            Ok(apply_replacements(ctx, &raw, base, &reps).0.to_json())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_fallback_maps_back_to_real_text() {
        // The walk starts right after the last counted char, so leading blanks join.
        let text = "a  (x,\n  y)\n";
        let (ranges, strategy) = match_old(text, "(x, y)", false).unwrap();
        let (s, e) = ranges[0];
        assert_eq!(&text[s..e], "  (x,\n  y)");
        assert_eq!(strategy, Strategy::Whitespace);
        // A newline in that gap is not joined: the line above would merge into the replacement.
        let text = "a\n  f(x,  y)\n";
        let (ranges, _) = match_old(text, "f(x, y)", false).unwrap();
        let (s, e) = ranges[0];
        assert_eq!(&text[s..e], "  f(x,  y)");
    }

    #[test]
    fn replaced_lines_name_strategy_and_one_based_lines_and_eol_labels_mixed() {
        let folded = "a\nb\nc\n";
        assert_eq!(
            replaced_line(folded, &vec![(2, 3)], &Strategy::Exact, ""),
            "exact at line 2"
        );
        assert_eq!(
            replaced_line(
                folded,
                &vec![(0, 1), (4, 5)],
                &Strategy::Indented("\t".into()),
                ""
            ),
            "indented by 1 tab at lines 1, 3"
        );
        assert_eq!(
            Strategy::Indented("  ".into()).label(),
            "indented by 2 spaces"
        );
        assert_eq!(eol_label("a\nb\n"), "lf");
        assert_eq!(eol_label("a\r\nb\r\n"), "crlf");
        assert_eq!(eol_label("a\r\nb\n"), "mixed");
        assert_eq!(eol_label("one line"), "lf");
    }

    #[test]
    fn reindent_follows_old_only_when_new_shares_its_leading_whitespace() {
        assert_eq!(
            reindent_new("x = 1\ny = 2", "x = 10\ny = 20", "    "),
            (
                "    x = 10\n    y = 20".to_string(),
                " (newString indented the same)"
            )
        );
        assert_eq!(
            reindent_new("x = 1", "    z", "    "),
            ("    z".to_string(), " (newString kept as given)")
        );
        // Blank lines stay blank.
        assert_eq!(reindent_new("a\nb", "a\n\nb", "  ").0, "  a\n\n  b");
    }

    #[test]
    fn truncated_guard_ignores_short_or_balanced_rewrites() {
        let old: String = (0..40).map(|i| format!("f{i}();\n")).collect();
        assert!(truncated_rewrite("a", &old, "g(").is_some());
        assert!(truncated_rewrite("a", &old, "g()").is_none());
        assert!(truncated_rewrite("a", "x(\n", "(").is_none());
    }

    #[test]
    fn non_object_replacement_is_reported() {
        let mut issues = Vec::new();
        check_replacements(Some(&json!([[1]])), "replacements", None, &mut issues);
        assert_eq!(issues[0].path, "replacements.0");
    }
}
