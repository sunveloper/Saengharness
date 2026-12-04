//! claude stream-json parsing: result, usage, compact boundary, push detection, follow-up chips,
//! stale `--resume` detection (M3). Pure functions over the CLI's stdout/stderr text; saving the
//! session id, recording usage and marking the turn finished are the caller's job.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::t;
use crate::tag_block::{self, Tags};

pub use crate::kill_job::is_error_result;

/// Reply when the CLI printed nothing usable (`_parse_claude_result`).
pub fn no_reply_text() -> &'static str {
    t!(
        th: "⚠️ Claude ไม่ส่งข้อความอะไรกลับมา",
        en: "⚠️ Claude sent no message back"
    )
}
/// Error reply prefix (`_parse_claude_result`).
pub const ERROR_PREFIX: &str = "⚠️ Claude error: ";
/// Shown when the CLI auto-compacted mid-turn (`COMPACT_NOTICE`); `{pre}` = k tokens or `?`.
pub fn compact_notice_template() -> &'static str {
    t!(
        th: "🗜️ Claude CLI compact context แล้ว (~{pre}k tokens) — รายละเอียดเก่าถูกสรุป",
        en: "🗜️ Claude CLI compacted the context (~{pre}k tokens) — older details were summarised"
    )
}
/// Discord button label limit (`_CHIP_LABEL_MAX`).
pub const CHIP_LABEL_MAX: usize = 80;
/// Tools whose `command` input is a shell line (`_SHELL_TOOLS`).
pub const SHELL_TOOLS: [&str; 2] = ["Bash", "PowerShell"];

/// One follow-up chip (`{"prompt", "label"}`), rendered as a button by the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FollowupChip {
    pub prompt: String,
    pub label: String,
}

/// `_scan_stream_json_result`: what the NDJSON stream carried.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StreamScan {
    /// Last non-empty `session_id` of any event.
    pub session_id: Option<String>,
    /// `result` of the last `result` event (`None` = no result event, or `result: null`).
    pub result_text: Option<String>,
    pub is_error: bool,
    /// At least one line decoded as JSON.
    pub saw_json: bool,
    /// `usage` of the last `result` event that had one.
    pub usage: Option<Value>,
    /// `total_cost_usd` of the last `result` event that had one (the CLI's own price).
    pub cost_usd: Option<f64>,
    /// The `modelUsage` key with the highest `costUSD` of that event (the turn's main model).
    pub model: Option<String>,
    /// `connection` / `retry` events seen.
    pub reconnect_count: u32,
    /// `unifiedWindows` of the last `rate_limit_event` that had one, in the usage API shape
    /// ([`rate_limit_windows`]).
    pub rate_limits: Option<Value>,
}

/// `_parse_claude_result` output.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClaudeResult {
    pub reply: String,
    pub chips: Vec<FollowupChip>,
    /// A `result` event arrived (`_mark_turn_finished`).
    pub finished: bool,
    /// Session id to save (the caller skips it for a ping).
    pub session_id: Option<String>,
    /// Token usage of the `result` event (`_record_job_token_usage`).
    pub usage: Option<Value>,
    /// [`StreamScan::cost_usd`].
    pub cost_usd: Option<f64>,
    /// [`StreamScan::model`].
    pub model: Option<String>,
    /// [`StreamScan::rate_limits`].
    pub rate_limits: Option<Value>,
}

static RAISE_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<raise>.*?</raise>").unwrap());
/// Any tag whose name holds `follow`, open or close, any case: the marker's own spellings
/// (`<suggest_followups>`, `<followups>`, `<followup>`) and every name a model invents
/// (`<next_followups>`, `<suggest_followings>`, `<follow-ups>`, `<followups_v2>`), with optional
/// whitespace and attributes (`< followups >`, `<followups type="json">`). Group 1 = `/` on a
/// close tag, group 2 = the name. Owner 2026-11-21: a fixed list of spellings left an invented
/// tag's block in the Discord reply; 2026-11-27: `<suggest_followings>` still did.
static FOLLOWUP_TAG: LazyLock<Regex> = LazyLock::new(|| tag_block::tag("follow"));
/// A markdown fence marker (` ``` ` plus its language) inside a block body.
static FENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"```[A-Za-z]*").unwrap());
static TRAILING_COMMA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r",\s*([\]}])").unwrap());
/// An unclosed `<raise>`: everything from it to the end is marker junk, never the owner's text.
/// (An unclosed followup tag cuts the same way, see [`followup_blocks`].)
static RAISE_OPEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<raise>").unwrap());
/// Start of a bare `{"<list key>": …}` object (optionally fenced); the list key is any of
/// [`list_key`]'s aliases.
static BARE_START: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(?:```(?:json)?\s*)?\{\s*["“”](?:follow[_-]?ups|suggestions|next[_-]?steps)["“”]\s*:"#,
    )
    .unwrap()
});
/// Keys that make a fenced block worth parsing ([`tag_block::Masked::keeping`]).
const LIST_KEYS: [&str; 6] = [
    "\"followups\"",
    "\"follow_ups\"",
    "\"followUps\"",
    "\"follow-ups\"",
    "\"suggestions\"",
    "\"next_steps\"",
];
static PRE_TOKENS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""pre_?[Tt]okens"\s*:\s*(\d+)"#).unwrap());
static STALE_SESSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)No conversation found with session ID").unwrap());
static STALE_SESSION_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)No conversation found with session ID:?\s*([0-9a-f\-]{8,})").unwrap()
});
static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""[^"]*"|'[^']*'"#).unwrap());
static COMMAND_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[;&|\n]+").unwrap());

/// Split on every Unicode line boundary (`\n`, `\r`, `\r\n`, VT, FF, FS, GS, RS, NEL, LS, PS), no terminators kept.
pub fn splitlines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let boundary = matches!(
            c,
            '\n' | '\r'
                | '\x0b'
                | '\x0c'
                | '\x1c'
                | '\x1d'
                | '\x1e'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if !boundary {
            continue;
        }
        out.push(&text[start..i]);
        let mut end = i + c.len_utf8();
        if c == '\r'
            && let Some(&(j, '\n')) = chars.peek()
        {
            chars.next();
            end = j + 1;
        }
        start = end;
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// Whether a JSON value is non-empty: false for absent, null, false, 0, "", `[]` and `{}`.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// The text of the JSON scalars a chip or error list carries.
fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

fn parse_line(line: &str) -> Option<Value> {
    serde_json::from_str(line).ok()
}

/// The first truthy value among `keys` (a chip's `prompt`/`task`, `label`/`title`).
fn pick<'a>(obj: &'a serde_json::Map<String, Value>, keys: [&str; 2]) -> Option<&'a Value> {
    keys.iter()
        .filter_map(|k| obj.get(*k))
        .find(|v| truthy(Some(v)))
}

/// The chip list of a marker object: the value under the first key that, lowercased with `_`
/// and `-` removed, is `followups`, `suggestions` or `nextsteps`.
fn list_key(obj: &serde_json::Map<String, Value>) -> Option<&Vec<Value>> {
    obj.iter()
        .find(|(k, _)| {
            let k = k.to_lowercase().replace(['_', '-'], "");
            matches!(k.as_str(), "followups" | "suggestions" | "nextsteps")
        })
        .and_then(|(_, v)| v.as_array())
}

/// Curly quotes as `"` and trailing commas removed: the lenient retry after a strict parse fails.
fn lenient(s: &str) -> String {
    TRAILING_COMMA
        .replace_all(&s.replace(['“', '”'], "\""), "$1")
        .into_owned()
}

/// Strict parse first; only when it fails, the [`lenient`] one.
fn parse_chip_json(s: &str) -> Option<Value> {
    parse_line(s).or_else(|| parse_line(&lenient(s)))
}

/// `_valid_followup_chip`: needs a truthy `prompt` (alias `task`); a missing label falls back to the prompt, cut
/// to [`CHIP_LABEL_MAX`] chars with `…`.
pub fn valid_chip(chip: &Value) -> Option<FollowupChip> {
    let obj = chip.as_object()?;
    let prompt = py_str(pick(obj, ["prompt", "task"])?);
    let label = pick(obj, ["label", "title"])
        .map(|l| py_str(l).trim().to_string())
        // silent-ok: Option: no label means the prompt is the label
        .unwrap_or_default();
    let mut label = if label.is_empty() {
        prompt.clone()
    } else {
        label
    };
    if label.chars().count() > CHIP_LABEL_MAX {
        label = label.chars().take(CHIP_LABEL_MAX - 1).collect::<String>() + "…";
    }
    Some(FollowupChip { prompt, label })
}

/// `_split_bare_followups`: cut a trailing `{"followups": [...]}` object (optionally fenced; list
/// key aliases in [`list_key`]) off `text`. Only the last such object counts, and only when
/// nothing but whitespace, a closing fence or followup close tags follows it.
pub fn split_bare_followups(text: &str) -> (String, Vec<FollowupChip>) {
    let untouched = || (text.to_string(), vec![]);
    let Some(start) = BARE_START.find_iter(text).last() else {
        return untouched();
    };
    let brace = start.start() + text[start.start()..].find('{').unwrap_or(0);
    let slice = &text[brace..];
    let Some(obj) = tag_block::json_to_end_closing(slice, Some(&FOLLOWUP_TAG))
        .or_else(|| tag_block::json_to_end_closing(&lenient(slice), Some(&FOLLOWUP_TAG)))
    else {
        return untouched();
    };
    let chips: Vec<FollowupChip> = obj
        .as_object()
        .and_then(list_key)
        .map(|items| items.iter().filter_map(valid_chip).collect())
        // silent-ok: Option: no followups array means no chips
        .unwrap_or_default();
    if chips.is_empty() {
        return untouched();
    }
    (text[..start.start()].trim_end().to_string(), chips)
}

/// Every outermost followup block of `text` ([`tag_block::extract`]), plus the close tags no open
/// tag matched: a mismatched pair (`<suggest_followups> … </followups>`) is one block, and repeated
/// wrapper tags around the body (`<followups><followups>[…]</followups></followups>`, thread
/// TH10, 2026-11-13) stay part of the wrapper, never the body. An open tag without
/// its close is no block: everything from it to the end is cut (`unclosed`), the way `<raise>` is.
fn followup_blocks(text: &str) -> Tags {
    tag_block::extract(&FOLLOWUP_TAG, text)
}

/// Chips of one block body: a nested tag is a line break (one object per line or per `<followup>`
/// tag, job 1e88117c), then a `{"followups": …}` object, a bare `[…]` array of chips (S11.83
/// 2026-11-12: DeepSeek wrote the array form too), else one JSON object per line; malformed lines
/// are skipped.
fn body_chips(body: &str) -> Vec<FollowupChip> {
    let body = FOLLOWUP_TAG.replace_all(body, "\n");
    let body = FENCE.replace_all(&body, "\n");
    let bare = split_bare_followups(&body).1;
    if !bare.is_empty() {
        return bare;
    }
    if let Some(Value::Array(items)) = parse_chip_json(body.trim()) {
        return items.iter().filter_map(valid_chip).collect();
    }
    splitlines(&body)
        .into_iter()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(parse_chip_json)
        .filter_map(|v| valid_chip(&v))
        .collect()
}

/// `_extract_suggested_followups`: the chips of the first block whose body reads.
fn extract_suggested(text: &str) -> Vec<FollowupChip> {
    let mut chips = Vec::new();
    let tags = followup_blocks(text);
    for block in tags.blocks {
        chips = body_chips(&text[block.body.0..block.body.1]);
        if !chips.is_empty() {
            break;
        }
    }
    // An open tag nothing closes: the JSON after it still counts (it is cut from the text anyway).
    if chips.is_empty()
        && let Some(open) = tags
            .unclosed
            .first()
            .and_then(|&at| FOLLOWUP_TAG.find_at(text, at))
    {
        // Only a list object or array: a lone chip line after an unclosed tag stays cut, no chip.
        let rest = FENCE.replace_all(
            &text[open.end()..],
            "
",
        );
        chips = match parse_chip_json(rest.trim()) {
            Some(Value::Array(items)) => items.iter().filter_map(valid_chip).collect(),
            _ => split_bare_followups(&rest).1,
        };
    }
    chips
}

/// A body that is marker data, not prose: tags and whitespace only, or an object/array body that
/// gave no chip (a malformed marker: strip it, no chip). A body with words and no chip stays, so no
/// model text is lost.
fn marker_junk(body: &str) -> bool {
    let bare = FOLLOWUP_TAG.replace_all(body, "");
    let bare = FENCE.replace_all(&bare, "");
    let trimmed = bare.trim();
    trimmed.is_empty() || trimmed.starts_with('{') || trimmed.starts_with('[')
}

/// `_strip_and_extract_followup_suggestions`: drop the `<raise><suggest_followups>` hint block
/// (closed form, then anything from an unclosed tag to the end), every followup block that gave
/// chips (any tag name holding `followup`), an empty or malformed one, and the bare trailing JSON
/// form; return the stripped text and the chips.
/// A tag named inside code (`` `<suggest_followups>` ``) is text, never a block (job 1e55a78f:
/// the reply was cut at such a mention): code spans are masked while parsing, then restored. A
/// fence holding `"followups"` is left unmasked (the bare form may come fenced).
pub fn strip_and_extract_followups(text: &str) -> (String, Vec<FollowupChip>) {
    let masked = tag_block::Masked::keeping(text, &LIST_KEYS);
    if masked.spans.is_empty() {
        return strip_unmasked(text);
    }
    let (text, chips) = strip_unmasked(&masked.text);
    let chips = chips
        .into_iter()
        .map(|c| FollowupChip {
            prompt: masked.unmask(&c.prompt),
            label: masked.unmask(&c.label),
        })
        .collect();
    (masked.unmask(&text), chips)
}

fn strip_unmasked(text: &str) -> (String, Vec<FollowupChip>) {
    let chips = extract_suggested(text);
    let (text, bare) = split_bare_followups(text);
    let chips = if chips.is_empty() { bare } else { chips };
    let text = RAISE_BLOCK.replace_all(&text, "").into_owned();
    let tags = followup_blocks(&text);
    let mut drop: Vec<(usize, usize)> = tags
        .blocks
        .iter()
        .filter(|b| !chips.is_empty() || marker_junk(&text[b.body.0..b.body.1]))
        .map(|b| (b.start, b.end))
        .collect();
    // With a chip read, a close tag that closes nothing is the same marker junk.
    if !chips.is_empty() {
        drop.extend(tags.strays);
    }
    let stripped = tag_block::cut(&text, drop);
    // Everything from an unclosed tag to the end is the model's hint footer, not the reply.
    let cut = followup_blocks(&stripped)
        .unclosed
        .first()
        .copied()
        .into_iter()
        .chain(RAISE_OPEN.find(&stripped).map(|m| m.start()))
        .min()
        .unwrap_or(stripped.len());
    (stripped[..cut].trim().to_string(), chips)
}

/// `_scan_stream_json_result`.
pub fn scan_stream_json_result(stdout: &str) -> StreamScan {
    let mut scan = StreamScan::default();
    for line in splitlines(stdout) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(data) = parse_line(line) else {
            continue;
        };
        scan.saw_json = true;
        let Some(obj) = data.as_object() else {
            continue;
        };
        if truthy(obj.get("session_id")) {
            scan.session_id = Some(py_str(&obj["session_id"]));
        }
        match obj.get("type").and_then(Value::as_str) {
            Some("result") => {
                scan.is_error = truthy(obj.get("is_error"));
                if let Some(result) = obj.get("result") {
                    scan.result_text = match result {
                        Value::Null => None,
                        other => Some(py_str(other)),
                    };
                }
                if let Some(usage) = obj.get("usage").filter(|u| u.is_object()) {
                    scan.usage = Some(usage.clone());
                }
                if let Some(cost) = obj.get("total_cost_usd").and_then(Value::as_f64) {
                    scan.cost_usd = Some(cost);
                }
                if let Some(models) = obj.get("modelUsage").and_then(Value::as_object) {
                    let cost = |m: &Value| m.get("costUSD").and_then(Value::as_f64).unwrap_or(0.0);
                    scan.model = models
                        .iter()
                        .max_by(|a, b| cost(a.1).total_cmp(&cost(b.1)))
                        .map(|(name, _)| name.clone());
                }
            }
            Some("connection" | "retry") => scan.reconnect_count += 1,
            Some("rate_limit_event") => {
                if let Some(windows) = obj
                    .get("rate_limit_info")
                    .and_then(|i| i.get("unifiedWindows"))
                    .and_then(rate_limit_windows)
                {
                    scan.rate_limits = Some(windows);
                }
            }
            _ => {}
        }
    }
    scan
}

/// `unifiedWindows` (`{"five_hour": {"utilization": 0.04, "resetsAt": <epoch s>}}`) in the
/// usage API shape (`{"five_hour": {"utilization": 4.0, "resets_at": "<RFC 3339>"}}`); windows
/// without a numeric utilization are dropped, `None` when none is left.
pub fn rate_limit_windows(unified: &Value) -> Option<Value> {
    let windows: serde_json::Map<String, Value> = unified
        .as_object()?
        .iter()
        .filter_map(|(name, w)| {
            let fraction = w.get("utilization")?.as_f64()?;
            let mut out = serde_json::json!({"utilization": (fraction * 10_000.0).round() / 100.0});
            if let Some(at) = w
                .get("resetsAt")
                .and_then(Value::as_i64)
                .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
            {
                out["resets_at"] = Value::String(at.to_rfc3339());
            }
            Some((name.clone(), out))
        })
        .collect();
    (!windows.is_empty()).then_some(Value::Object(windows))
}

/// `_claude_result_errors`: the `errors[]` (joined `; `) of the LAST error `result` event.
pub fn claude_result_errors(stdout: &str) -> Option<String> {
    let mut message = None;
    for line in splitlines(stdout) {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Some(data) = parse_line(line) else {
            continue;
        };
        if data.get("type").and_then(Value::as_str) != Some("result")
            || !truthy(data.get("is_error"))
        {
            continue;
        }
        if let Some(errors) = data.get("errors").and_then(Value::as_array) {
            let joined = errors
                .iter()
                .filter(|e| truthy(Some(e)))
                .map(py_str)
                .collect::<Vec<_>>()
                .join("; ");
            if !joined.is_empty() {
                message = Some(joined);
            }
        }
    }
    message
}

/// `_claude_resume_rejected`: the CLI itself rejected `--resume <resume_id>`. Only stderr, plain
/// stdout lines and an error `result` event (text and `errors[]`) count; a named id must be ours.
pub fn claude_resume_rejected(stdout: &str, stderr: &str, resume_id: &str) -> bool {
    if resume_id.is_empty() {
        return false;
    }
    let mut candidates: Vec<String> = Vec::new();
    if !stderr.is_empty() {
        candidates.push(stderr.to_string());
    }
    for line in splitlines(stdout) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(data) = parse_line(line) else {
            candidates.push(line.to_string());
            continue;
        };
        if data.get("type").and_then(Value::as_str) == Some("result")
            && truthy(data.get("is_error"))
        {
            if let Some(text) = data.get("result").and_then(Value::as_str) {
                candidates.push(text.to_string());
            }
            if let Some(errors) = data.get("errors").and_then(Value::as_array) {
                candidates.extend(errors.iter().filter(|e| truthy(Some(e))).map(py_str));
            }
        }
    }
    candidates.iter().any(|text| {
        STALE_SESSION.is_match(text)
            && STALE_SESSION_ID
                .captures(text)
                .is_none_or(|c| c[1].to_lowercase() == resume_id.to_lowercase())
    })
}

/// `_stream_json_text`: the main agent's text blocks (no sub-agent turns), joined by a blank
/// line — the reply of a stream that never reached its `result` event.
pub fn stream_json_text(stdout: &str) -> String {
    let mut parts = Vec::new();
    for line in splitlines(stdout) {
        let Some(data) = parse_line(line) else {
            continue;
        };
        if data.get("type").and_then(Value::as_str) != Some("assistant")
            || truthy(data.get("parent_tool_use_id"))
        {
            continue;
        }
        let content = match data.get("message") {
            Some(Value::Object(m)) => m.get("content"),
            _ => data.get("content"),
        };
        for block in content.and_then(Value::as_array).into_iter().flatten() {
            if block.get("type").and_then(Value::as_str) != Some("text") {
                continue;
            }
            let text = block.get("text").filter(|t| truthy(Some(t))).map(py_str);
            if let Some(text) = text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                parts.push(text.to_string());
            }
        }
    }
    parts.join("\n\n")
}

fn no_reply(stderr: &str) -> String {
    let error = stderr.trim();
    if error.is_empty() {
        no_reply_text().to_string()
    } else {
        format!("{}: {error}", no_reply_text())
    }
}

/// `_parse_claude_result`: the reply text for Discord plus what the caller records.
pub fn parse_claude_result(stdout: &str, stderr: &str) -> ClaudeResult {
    let stdout = stdout.trim();
    if stdout.is_empty() {
        return ClaudeResult {
            reply: no_reply(stderr),
            ..Default::default()
        };
    }
    let scan = scan_stream_json_result(stdout);
    if !scan.saw_json {
        return ClaudeResult {
            reply: stdout.to_string(),
            ..Default::default()
        };
    }
    let mut out = ClaudeResult {
        finished: scan.result_text.is_some(),
        session_id: scan.session_id,
        usage: scan.usage,
        cost_usd: scan.cost_usd,
        model: scan.model,
        rate_limits: scan.rate_limits,
        ..Default::default()
    };
    if scan.is_error {
        let detail = scan
            .result_text
            .or_else(|| claude_result_errors(stdout))
            .unwrap_or_else(|| stdout.to_string());
        out.reply = format!("{ERROR_PREFIX}{detail}");
        return out;
    }
    let source = match scan.result_text {
        Some(text) => text,
        None => {
            let partial = stream_json_text(stdout);
            if partial.is_empty() {
                out.reply = no_reply(stderr);
                return out;
            }
            partial
        }
    };
    let (cleaned, chips) = strip_and_extract_followups(&source);
    out.chips = chips;
    out.reply = if cleaned.is_empty() { source } else { cleaned };
    out
}

/// `_last_call_prefix_tokens`: input + cache_read + cache_creation tokens of the LAST assistant
/// event with a `usage` object (the current context size); `None` when there is none.
pub fn last_call_prefix_tokens(stdout: &str) -> Option<i64> {
    let mut prefix = None;
    for line in splitlines(stdout) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(event) = parse_line(line) else {
            continue;
        };
        if event.get("type").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(usage) = event
            .get("message")
            .and_then(|m| m.get("usage"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        let total = [
            "input_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
        ]
        .iter()
        .filter_map(|k| usage.get(*k).and_then(Value::as_i64))
        .sum();
        prefix = Some(total);
    }
    prefix
}

/// `_is_git_push`: one simple command of a shell line is `git … push …` (quoted text dropped
/// first; the first word's basename is `git` / `git.exe`, any case).
pub fn is_git_push(command: &str) -> bool {
    let unquoted = QUOTED.replace_all(command, " ");
    COMMAND_SPLIT.split(&unquoted).any(|part| {
        let mut words = part.split_whitespace();
        let Some(first) = words.next() else {
            return false;
        };
        let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
        matches!(base.to_lowercase().as_str(), "git" | "git.exe") && words.any(|w| w == "push")
    })
}

/// `_turn_pushed`: a Bash/PowerShell `tool_use` running `git push` whose `tool_result` is not an
/// error. A call without its result does not count.
pub fn turn_pushed(stdout: &str) -> bool {
    let mut push_ids: Vec<Value> = Vec::new();
    let mut ok_ids: Vec<Value> = Vec::new();
    for line in splitlines(stdout) {
        let Some(event) = parse_line(line) else {
            continue;
        };
        let Some(content) = event
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for block in content.iter().filter(|b| b.is_object()) {
            let id_of = |key: &str| block.get(key).filter(|v| !v.is_null()).cloned();
            match block.get("type").and_then(Value::as_str) {
                Some("tool_use") => {
                    let shell = block
                        .get("name")
                        .and_then(Value::as_str)
                        .is_some_and(|n| SHELL_TOOLS.contains(&n));
                    let push = block
                        .get("input")
                        .and_then(|i| i.get("command"))
                        .and_then(Value::as_str)
                        .is_some_and(is_git_push);
                    if shell && push {
                        push_ids.extend(id_of("id"));
                    }
                }
                Some("tool_result") if block.get("is_error") != Some(&Value::Bool(true)) => {
                    ok_ids.extend(id_of("tool_use_id"));
                }
                _ => {}
            }
        }
    }
    push_ids.iter().any(|id| ok_ids.contains(id))
}

/// The CLI auto-compacted during the turn (`'"subtype":"compact_boundary"' in stdout`).
pub fn compacted(stdout: &str) -> bool {
    stdout.contains("\"subtype\":\"compact_boundary\"")
}

/// `_compact_notice`: [`compact_notice_template`] with the last `pre_tokens` / `preTokens` in k, rounded
/// half to even; `?` when none.
pub fn compact_notice(stdout: &str) -> String {
    let pre = PRE_TOKENS
        .captures_iter(stdout)
        .last()
        .and_then(|c| c[1].parse::<u128>().ok())
        .map_or_else(|| "?".to_string(), |n| round_half_even_k(n).to_string());
    compact_notice_template().replace("{pre}", &pre)
}

pub(crate) fn round_half_even_k(n: u128) -> u128 {
    let (q, r) = (n / 1000, n % 1000);
    match r.cmp(&500) {
        std::cmp::Ordering::Less => q,
        std::cmp::Ordering::Greater => q + 1,
        std::cmp::Ordering::Equal => q + (q % 2),
    }
}
