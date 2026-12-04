// From claude-mem (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Prompt builders: framing (init / continuation),
//! per-event observation prompt, summary prompt, image stripping and field truncation.

use std::sync::LazyLock;

use chrono::{DateTime, NaiveDate, Utc};
use regex::Regex;
use serde_json::{Map, Value};

use super::mode::Mode;

/// Per-field cap (UTF-16 units) for `<parameters>` / `<outcome>`.
pub const OBS_PROMPT_FIELD_MAX_CHARS: usize = 16_000;
const HEAD_RATIO: f64 = 0.6;
const TAIL_RATIO: f64 = 0.3;
const MAX_SANITIZE_DEPTH: usize = 12;
const DATA_IMAGE_URL_ELIDE_MIN_CHARS: usize = 1024;
const NESTED_JSON_MIN_CHARS: usize = 256;
const WITHHELD: &str = "image data withheld from the observer";

/// Restated once after a reply that used tags outside the observation schema.
pub const OBSERVATION_SCHEMA_REMINDER: &str = "Your previous reply used tags outside the observation format. Use only <type>, <title>, <subtitle>, <facts>, <narrative>, <concepts>, <files_read> and <files_modified> inside each <observation>.";

const REDACTION_MARKER_HINT: &str = "If you see a \"<redacted type='...'/>\" marker, that field was a recognized secret pattern and was removed before storage. Treat it as a placeholder; do not infer the literal value or copy the marker itself into generated memory content.";

static DATA_IMAGE_URL_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^data:(image/[^;,]+)[^,]*;base64,").expect("regex"));
static IMAGE_PAYLOAD_MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)image(?:"|\\|_url)|data:image/"#).expect("regex"));
static USER_REQUEST_BLOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"<observed_from_primary_session>\s*<user_request>[\s\S]*?</observed_from_primary_session>",
    )
    .expect("regex")
});
static BLANK_RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").expect("regex"));

/// One tool use of the observed session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolEvent {
    pub tool_name: String,
    /// Raw input; JSON text is parsed, anything else is quoted as a JSON string.
    pub tool_input: String,
    pub tool_output: String,
    pub created_at_epoch_ms: i64,
    pub cwd: Option<String>,
}

/// An init/continuation prompt split into the system instructions and the request block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FramingSplit {
    pub instructions: String,
    pub user_request: Option<String>,
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn observation_skeleton(mode: &Mode) -> String {
    let p = |k| mode.prompt(k);
    format!(
        "{header}\n\n<observation>\n  <type>[ {types} ]</type>\n  <!--\n    {type_guidance}\n  -->\n  <title>{title}</title>\n  <subtitle>{subtitle}</subtitle>\n  <facts>\n    <fact>{fact}</fact>\n    <fact>{fact}</fact>\n    <fact>{fact}</fact>\n  </facts>\n  <!--\n    {field_guidance}\n  -->\n  <narrative>{narrative}</narrative>\n  <concepts>\n    <concept>{concept}</concept>\n    <concept>{concept}</concept>\n  </concepts>\n  <!--\n    {concept_guidance}\n  -->\n  <files_read>\n    <file>{file}</file>\n    <file>{file}</file>\n  </files_read>\n  <files_modified>\n    <file>{file}</file>\n    <file>{file}</file>\n  </files_modified>\n</observation>\n{examples}\n\n{footer}",
        header = p("output_format_header"),
        types = mode.types().join(" | "),
        type_guidance = p("type_guidance"),
        title = p("xml_title_placeholder"),
        subtitle = p("xml_subtitle_placeholder"),
        fact = p("xml_fact_placeholder"),
        field_guidance = p("field_guidance"),
        narrative = p("xml_narrative_placeholder"),
        concept = p("xml_concept_placeholder"),
        concept_guidance = p("concept_guidance"),
        file = p("xml_file_placeholder"),
        examples = p("format_examples"),
        footer = p("footer"),
    )
}

/// The mode-only block every framing prompt opens with (cache-friendly prefix).
fn observer_instructions(mode: &Mode) -> String {
    [
        mode.prompt("system_identity"),
        mode.prompt("observer_role"),
        mode.prompt("spatial_awareness"),
        mode.prompt("recording_focus"),
        mode.prompt("skip_guidance"),
        &observation_skeleton(mode),
    ]
    .join("\n\n")
}

fn request_block(user_prompt: &str, day: NaiveDate) -> String {
    format!(
        "<observed_from_primary_session>\n  <user_request>{user_prompt}</user_request>\n  <requested_at>{}</requested_at>\n</observed_from_primary_session>",
        day.format("%Y-%m-%d")
    )
}

/// First generation of a session.
pub fn build_init_prompt(mode: &Mode, user_prompt: &str, prior: &str, day: NaiveDate) -> String {
    format!(
        "{}\n{}\n\n{}\n\n{}",
        observer_instructions(mode),
        wrap_prior_context(prior),
        request_block(user_prompt, day),
        mode.prompt("header_memory_start")
    )
}

/// Later prompts of a session.
pub fn build_continuation_prompt(
    mode: &Mode,
    user_prompt: &str,
    prior: &str,
    day: NaiveDate,
) -> String {
    format!(
        "{}\n\n{}\n{}\n\n{}\n\n{}\n\n{}",
        observer_instructions(mode),
        mode.prompt("continuation_greeting"),
        wrap_prior_context(prior),
        request_block(user_prompt, day),
        mode.prompt("continuation_instruction"),
        mode.prompt("header_memory_continued")
    )
}

/// The session-start context block; `""` when blank.
pub fn wrap_prior_context(prior: &str) -> String {
    let trimmed = prior.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    format!(
        "\n<session_start_context>\n{trimmed}\n</session_start_context>\n\nThe context above is what you have already recorded for this work. Continue from\nthere: do not re-record it, and do not treat its absence from the conversation\nabove as meaning the work did not happen."
    )
}

/// Split a framing prompt: instructions go to the system message, the request block opens
/// the user turn.
pub fn split_framing_prompt(prompt: &str) -> FramingSplit {
    let Some(m) = USER_REQUEST_BLOCK.find(prompt) else {
        return FramingSplit {
            instructions: prompt.to_string(),
            user_request: None,
        };
    };
    let rest = prompt.replacen(m.as_str(), "", 1);
    FramingSplit {
        instructions: BLANK_RUN.replace_all(&rest, "\n\n").trim().to_string(),
        user_request: Some(m.as_str().to_string()),
    }
}

fn has_redaction_marker(text: &str) -> bool {
    text.contains("<redacted type='") || text.contains("&lt;redacted type=")
}

fn redaction_hint(text: &str) -> String {
    if has_redaction_marker(text) {
        format!("\n{REDACTION_MARKER_HINT}\n")
    } else {
        String::new()
    }
}

// --- image stripping ---

fn is_data_url(url: &str) -> bool {
    url.chars().take(5).collect::<String>().to_lowercase() == "data:"
}

fn is_elided(container: &Value) -> bool {
    container.get("elided").is_some_and(Value::is_string)
}

fn elide_source(source: &Value, key: &str) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("elided".into(), WITHHELD.into());
    if let Some(Value::String(t)) = source.get("media_type") {
        out.insert("media_type".into(), t.clone().into());
    }
    if let Some(Value::String(d)) = source.get(key) {
        out.insert("bytes".into(), utf16_len(d).into());
    }
    out
}

fn elide_data_image_url(value: &str) -> Option<String> {
    let len = utf16_len(value);
    if len < DATA_IMAGE_URL_ELIDE_MIN_CHARS {
        return None;
    }
    let head_end = value
        .char_indices()
        .map(|(i, c)| i + c.len_utf8())
        .take_while(|&end| end <= 256)
        .last()
        .unwrap_or(0);
    let caps = DATA_IMAGE_URL_PREFIX.captures(&value[..head_end])?;
    Some(format!(
        "data:{};base64,<elided {} bytes>",
        &caps[1],
        len - utf16_len(&caps[0])
    ))
}

fn strip_string(value: &str, depth: usize) -> Option<String> {
    if let Some(elided) = elide_data_image_url(value) {
        return Some(elided);
    }
    if depth > MAX_SANITIZE_DEPTH || utf16_len(value) <= NESTED_JSON_MIN_CHARS {
        return None;
    }
    if !value.starts_with(['{', '[']) || !IMAGE_PAYLOAD_MARKER.is_match(value) {
        return None;
    }
    // silent-ok: a value that only looks like JSON stays untouched
    let parsed: Value = serde_json::from_str(value).ok()?;
    let stripped = strip(&parsed, depth + 1)?;
    Some(stripped.to_string())
}

/// `None` = nothing stripped (the worker's identity check).
fn strip(value: &Value, depth: usize) -> Option<Value> {
    match value {
        Value::String(s) => strip_string(s, depth).map(Value::String),
        _ if depth > MAX_SANITIZE_DEPTH => None,
        Value::Array(items) => {
            let mapped: Vec<Option<Value>> = items.iter().map(|v| strip(v, depth + 1)).collect();
            if mapped.iter().all(Option::is_none) {
                return None;
            }
            Some(Value::Array(
                mapped
                    .into_iter()
                    .zip(items)
                    .map(|(m, orig)| m.unwrap_or_else(|| orig.clone()))
                    .collect(),
            ))
        }
        Value::Object(record) => strip_object(value, record, depth),
        _ => None,
    }
}

fn is_container(v: Option<&Value>) -> Option<&Value> {
    v.filter(|v| v.is_object() || v.is_array())
}

fn strip_object(value: &Value, record: &Map<String, Value>, depth: usize) -> Option<Value> {
    let kind = record.get("type").and_then(Value::as_str);
    if kind == Some("image") {
        if let Some(source) = is_container(record.get("source")) {
            if is_elided(source) {
                return None;
            }
            if let Some(Value::String(url)) = source.get("url")
                && !is_data_url(url)
            {
                return None;
            }
            return Some(
                serde_json::json!({"type": "image", "source": elide_source(source, "data")}),
            );
        }
        if let Some(file) = is_container(record.get("file")) {
            if is_elided(file) {
                return None;
            }
            if file.get("base64").is_some_and(Value::is_string) {
                return Some(
                    serde_json::json!({"type": "image", "file": elide_source(file, "base64")}),
                );
            }
        }
        if record.get("data").is_some_and(Value::is_string) {
            let mut out = Map::new();
            out.insert("type".into(), "image".into());
            out.extend(elide_source(value, "data"));
            if let Some(Value::String(m)) = record.get("mimeType") {
                out.insert("mimeType".into(), m.clone().into());
            }
            return Some(Value::Object(out));
        }
    }
    if kind == Some("image_url")
        && let Some(image_url) = is_container(record.get("image_url"))
    {
        if is_elided(image_url) {
            return None;
        }
        return match image_url.get("url") {
            Some(Value::String(url)) if is_data_url(url) => Some(serde_json::json!({
                "type": "image_url",
                "image_url": {"elided": WITHHELD, "bytes": utf16_len(url)},
            })),
            _ => None,
        };
    }
    let mut changed = false;
    let mut out = Map::new();
    for (k, v) in record {
        match strip(v, depth + 1) {
            Some(next) => {
                changed = true;
                out.insert(k.clone(), next);
            }
            None => {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    changed.then_some(Value::Object(out))
}

/// Strip image payloads from one field. A JSON-text string is parsed first; a field with
/// nothing to strip comes back unchanged (text keeps its encoding).
pub fn strip_image_payloads_from_field(value: &Value) -> Value {
    let Value::String(text) = value else {
        return strip(value, 0).unwrap_or_else(|| value.clone());
    };
    let Ok(parsed) = serde_json::from_str::<Value>(text) else {
        return value.clone();
    };
    strip(&parsed, 0).unwrap_or_else(|| value.clone())
}

// --- truncation ---

fn truncate_field(value: &Value, max_chars: usize) -> String {
    // silent-ok: serializing an in-memory serde_json::Value cannot fail
    let raw = serde_json::to_string_pretty(value).unwrap_or_default();
    let len = utf16_len(&raw);
    if len <= max_chars {
        return raw;
    }
    let head_end = (max_chars as f64 * HEAD_RATIO).floor() as usize;
    let tail_chars = (max_chars as f64 * TAIL_RATIO).floor() as usize;
    let tail_start = head_end.max(len.saturating_sub(tail_chars));
    let (mut head, mut tail) = (String::new(), String::new());
    let (mut head_len, mut tail_len) = (0, 0);
    let mut pos = 0;
    for c in raw.chars() {
        let units = c.len_utf16();
        if pos + units <= head_end {
            head.push(c);
            head_len += units;
        } else if pos >= tail_start {
            tail.push(c);
            tail_len += units;
        }
        pos += units;
    }
    let elided = len - head_len - tail_len;
    format!(
        "{head}\n... <elided chars=\"{elided}\" original_size_chars=\"{len}\" reason=\"oversize\" /> ...\n{tail}"
    )
}

fn field_value(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_string()))
}

/// The per-event observation prompt (user turn, after the request block).
pub fn build_observation_prompt(
    event: &ToolEvent,
    field_max_chars: usize,
    restate: bool,
) -> String {
    let occurred = DateTime::<Utc>::from_timestamp_millis(event.created_at_epoch_ms)
        .unwrap_or_else(|| {
            tracing::warn!(
                epoch = event.created_at_epoch_ms,
                reason = "timestamp out of range, using epoch 0",
                "observer: bad event timestamp"
            );
            Default::default()
        })
        .format("%Y-%m-%dT%H:%M:%S%.3fZ");
    let cwd = match event.cwd.as_deref() {
        Some(c) if !c.is_empty() => format!("\n  <working_directory>{c}</working_directory>"),
        _ => String::new(),
    };
    let parameters = truncate_field(
        &strip_image_payloads_from_field(&field_value(&event.tool_input)),
        field_max_chars,
    );
    let outcome = truncate_field(
        &strip_image_payloads_from_field(&field_value(&event.tool_output)),
        field_max_chars,
    );
    let hint = redaction_hint(&format!("{parameters}{outcome}"));
    let reminder = if restate {
        format!("\n{OBSERVATION_SCHEMA_REMINDER}")
    } else {
        String::new()
    };
    format!(
        "<observed_from_primary_session>\n  <what_happened>{tool}</what_happened>\n  <occurred_at>{occurred}</occurred_at>{cwd}\n  <parameters>{parameters}</parameters>\n  <outcome>{outcome}</outcome>\n</observed_from_primary_session>\n\nIf a <parameters> or <outcome> block above contains an \"<elided chars=... />\" marker, that field was truncated to fit the observer's context window. Describe only what you can see in the kept portion and do not infer details about the elided range.\n{hint}\nReturn either one or more <observation>...</observation> blocks, or <skip_summary reason=\"noise\" /> if this tool use should be skipped.\nConcrete debugging findings from logs, queue state, database rows, session routing, or code-path inspection count as durable discoveries and should be recorded.\nNever reply with an empty response, or with prose such as \"Skipping\", \"No substantive tool executions\", or any explanation outside XML. Only <observation> blocks or the <skip_summary /> sentinel complete this tool use; anything else is asked again once, then discarded.{reminder}",
        tool = event.tool_name,
    )
}

/// The end-of-turn summary prompt.
pub fn build_summary_prompt(mode: &Mode, last_assistant_message: &str) -> String {
    let p = |k| mode.prompt(k);
    format!(
        "--- MODE SWITCH: PROGRESS SUMMARY ---\n⚠️ CRITICAL TAG REQUIREMENT — READ CAREFULLY:\n• You MUST wrap your ENTIRE response in <summary>...</summary> tags.\n• Do NOT use <observation> tags. <observation> output will be DISCARDED and cause a system error.\n• The ONLY accepted root tag is <summary>. Any other root tag is a protocol violation.\n\n{checkpoint}\n{instruction}\n\n{label}\n{last}\n{hint}\n{format}\n<summary>\n  <request>{request}</request>\n  <investigated>{investigated}</investigated>\n  <learned>{learned}</learned>\n  <completed>{completed}</completed>\n  <next_steps>{next_steps}</next_steps>\n  <notes>{notes}</notes>\n</summary>\n\nREMINDER: Your response MUST use <summary> as the root tag, NOT <observation>.\nIf there is genuinely nothing to summarize, reply with exactly <skip_summary reason=\"nothing durable\" /> instead of an empty response or prose.\n{footer}",
        checkpoint = p("header_summary_checkpoint"),
        instruction = p("summary_instruction"),
        label = p("summary_context_label"),
        last = last_assistant_message,
        hint = redaction_hint(last_assistant_message),
        format = p("summary_format_instruction"),
        request = p("xml_summary_request_placeholder"),
        investigated = p("xml_summary_investigated_placeholder"),
        learned = p("xml_summary_learned_placeholder"),
        completed = p("xml_summary_completed_placeholder"),
        next_steps = p("xml_summary_next_steps_placeholder"),
        notes = p("xml_summary_notes_placeholder"),
        footer = p("summary_footer"),
    )
}
