//! File attachments by marker (the `send_user_file` tool's replacement, owner 2026-10-27): the
//! final answer names each file as `<send_file>{"path": "...", "caption": "..."}</send_file>`.
//! [`deliver`] strips the blocks, checks each file ([`check`]: exists, a file, size cap, not
//! ignored/secret unless allowed) and returns one `send_file` event per accepted file; the bot
//! uploads them after the answer (`bot::harness::sent_files`). A refused file becomes a
//! `File not sent` note in the answer. Rules: docs/harness.md#send-file-marker.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use crate::events::Event;
use crate::log::Level;
use crate::tools::files::{BLOCKED, DOES_NOT_EXIST, is_read_allowed};
use crate::tools::{ToolCtx, ignore, log, paths};

/// Discord's attachment cap without boosts.
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Extensions a gitignored file may still be sent with (owner 2026-11-06, gate B): screenshots,
/// reports and build output agents write under ignored dirs. Any other ignored type stays
/// blocked; `.env` secrets always do.
pub const IGNORED_SENDABLE: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "svg", "pdf", "mp4", "txt", "log", "md", "csv", "json",
    "html", "zip",
];

fn sendable_when_ignored(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IGNORED_SENDABLE.contains(&e.to_ascii_lowercase().as_str()))
}

/// Tag name in any case (`<SEND_FILE>`): models vary the case (jobs 3a4746e4, 069c4e79).
static BLOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<send_file>(.*?)</send_file>").unwrap());
/// Attribute form (thread TH10, deepseek-v4.1-flash 2026-11-13):
/// `<send_file path=".." caption=".."></send_file>`, `<send_file path='..' />` or an unclosed
/// `<send_file path="..">`; group 1 = the attribute list.
static ATTR_BLOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<send_file(\s+[^>]*?)\s*/?>(?:\s*</send_file>)?"#).unwrap()
});
static ATTR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(\w+)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());

/// One `send_file` marker: the whole block, the body shown in notes, the parsed spec (`None`
/// = a JSON body that does not parse).
struct Spec {
    block: String,
    raw: String,
    spec: Option<Value>,
}

impl Spec {
    fn path(&self) -> Option<&str> {
        self.spec.as_ref()?.get("path")?.as_str()
    }
}

/// Every `send_file` spec in `text`, both forms, in document order.
fn specs(text: &str) -> Vec<Spec> {
    let mut out: Vec<(usize, Spec)> = BLOCK
        .captures_iter(text)
        .map(|c| {
            let raw = c[1].trim().to_string();
            // silent-ok: bad JSON becomes the `File not sent` note in `deliver`
            let spec = serde_json::from_str::<Value>(&raw).ok();
            let block = c[0].to_string();
            (c.get(0).unwrap().start(), Spec { block, raw, spec })
        })
        .collect();
    for c in ATTR_BLOCK.captures_iter(text) {
        let mut obj = serde_json::Map::new();
        for a in ATTR.captures_iter(&c[1]) {
            let value = a.get(2).or(a.get(3)).map_or("", |m| m.as_str());
            obj.insert(a[1].to_ascii_lowercase(), Value::String(value.to_string()));
        }
        let block = c[0].to_string();
        out.push((
            c.get(0).unwrap().start(),
            Spec {
                raw: block.clone(),
                block,
                spec: Some(Value::Object(obj)),
            },
        ));
    }
    out.sort_by_key(|(at, _)| *at);
    out.into_iter().map(|(_, s)| s).collect()
}

/// The checked absolute path and size, or why the file is refused.
pub fn check(ctx: &ToolCtx, path: &str) -> Result<(std::path::PathBuf, u64), String> {
    let resolved = paths::resolve(&ctx.cwd, path);
    let shown = resolved.display.to_string_lossy().into_owned();
    if ignore::is_sensitive_env(&shown)
        || (!ctx.read_allow_all
            && resolved.within
            && !is_read_allowed(&resolved.full, &ctx.read_allow)
            && !sendable_when_ignored(&resolved.full)
            && ignore::is_file_ignored(&ctx.cwd, &shown, false))
    {
        log(Level::Info, "send_file: blocked", json!({"path": shown}));
        return Err(BLOCKED.into());
    }
    let meta = match std::fs::metadata(&resolved.full) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(DOES_NOT_EXIST.into()),
        Err(e) => return Err(format!("Cannot read file: {e}")),
    };
    if !meta.is_file() {
        return Err("Not a file".into());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!(
            "File is {} bytes; Discord takes at most {MAX_FILE_BYTES} bytes per file",
            meta.len()
        ));
    }
    Ok((resolved.full, meta.len()))
}

/// A `<followups>` / `<suggest_followups>` block whose body holds no readable chip: no `{`
/// (so neither an object, an array of objects nor one object per line, the shapes the bot's
/// `claude::stream` reads). The bot owns the real chip parser; this only spots the shapes it
/// can never read, so the model hears about them ([`unreadable_markers`]).
static FOLLOWUPS_ANY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<(suggest_followups\w*|followups)>(.*?)</(?:suggest_followups\w*|followups)>")
        .unwrap()
});

/// Expected marker forms, quoted back to the model.
const SEND_FILE_BODY: &str = r#"{"path": "...", "caption": "..."}"#;
const SEND_FILE_FORM: &str = r#"<send_file>{"path": "...", "caption": "..."}</send_file>"#;
const FOLLOWUPS_FORM: &str =
    r#"<suggest_followups>{"followups":[{"prompt":"...","label":"..."}]}</suggest_followups>"#;

/// Every marker block in the final answer the parsers cannot read, as `(block, expected form)`:
/// a `<send_file>` with no `path`, a followups block with no object. Empty = nothing to say.
pub fn unreadable_markers(text: &str) -> Vec<(String, &'static str)> {
    let mut out: Vec<(String, &'static str)> = specs(text)
        .into_iter()
        .filter(|s| s.path().is_none())
        .map(|s| (s.block, SEND_FILE_FORM))
        .collect();
    out.extend(
        FOLLOWUPS_ANY
            .captures_iter(text)
            .filter(|c| !c[2].trim().is_empty() && !c[2].contains('{'))
            .map(|c| (c[0].to_string(), FOLLOWUPS_FORM)),
    );
    out
}

/// The `<system>` note body the next turn starts with when [`unreadable_markers`] found any:
/// each block quoted with the form it should have had. `None` when the answer was clean.
pub fn marker_feedback(text: &str) -> Option<String> {
    let bad = unreadable_markers(text);
    if bad.is_empty() {
        return None;
    }
    let mut note = String::from(
        "Your previous final answer held a marker the bot could not read, so it reached the user \
         as raw text and had no effect. Write the exact form next time:",
    );
    for (block, form) in bad {
        note.push_str(&format!("\n- got: {block}\n  expected: {form}"));
    }
    Some(note)
}

/// The answer without its `<send_file>` blocks (plus a note per refused file) and the
/// `send_file` events of the accepted files, in order.
pub fn deliver(ctx: &ToolCtx, text: &str) -> (String, Vec<Event>) {
    deliver_as(ctx, text, None)
}

/// [`deliver`] for a role run: a path the role may not read (`policy::check_read`) is refused
/// with the `[BLOCKED] policy: ...` reason (docs/orchestrator.md#guard-engine).
pub fn deliver_as(
    ctx: &ToolCtx,
    text: &str,
    role: Option<common::policy::Role>,
) -> (String, Vec<Event>) {
    let mut events = Vec::new();
    let mut notes = Vec::new();
    for spec in specs(text) {
        let Some(path) = spec.path() else {
            notes.push(format!(
                "File not sent: {}: expected {SEND_FILE_BODY}",
                spec.raw
            ));
            continue;
        };
        if let Some(why) = role.and_then(|r| crate::policy_guard::read_refusal(r, ctx, path)) {
            log(
                Level::Info,
                "policy: read refused",
                json!({"op": "send_file", "path": path, "next": "file not sent"}),
            );
            notes.push(format!("File not sent: {path}: {why}"));
            continue;
        }
        match check(ctx, path) {
            Ok((full, bytes)) => events.push(Event::SendFile {
                path: full.to_string_lossy().into_owned(),
                caption: spec
                    .spec
                    .as_ref()
                    .and_then(|s| s.get("caption")?.as_str())
                    .unwrap_or_default() // silent-ok: caption is optional
                    .trim()
                    .to_string(),
                bytes,
            }),
            Err(why) => notes.push(format!("File not sent: {path}: {why}")),
        }
    }
    if events.is_empty() && notes.is_empty() {
        return (text.to_string(), events);
    }
    let shown = BLOCK.replace_all(text, "");
    let mut shown = ATTR_BLOCK.replace_all(&shown, "").trim().to_string();
    for note in notes {
        shown.push_str(&format!("\n\n({note})"));
    }
    (shown, events)
}
