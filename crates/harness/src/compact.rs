// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Mechanical context compaction: no model call, history rewritten into
//! `[summary, ...verbatim tail, live prompt | continuation]`.
//! Rules: docs/harness.md#context-compaction.
//!
//! Rust history has no tags or timestamps: the caller passes the live prompt index and the cache
//! gap. Not handled (no Rust tool or message shape): images, INSTRUCTIONS/STEP scaffolding,
//! spawn_agents output.

use std::path::Path;

use common::llm::{LlmError, Message, ToolDef};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::session::RunState;
use crate::tools::files::count_tokens;

const CHARS_PER_TOKEN: usize = 3;
/// Context window when the profile sets none (the hosted ceiling).
pub const DEFAULT_CONTEXT_TOKENS: usize = 400_000;
// Budget shares of the window (owner 2026-11-03): fixed values over the 400000 default,
// so 400000 keeps them exactly; every result is rounded by [`round_k`].
/// Assistant + tool summary entries (20000 at 400000).
pub const ASSISTANT_TOOL_SHARE: f64 = 0.05;
/// User summary entries (50000 at 400000).
pub const USER_SHARE: f64 = 0.125;
/// Newest history kept verbatim (64000 at 400000).
pub const VERBATIM_TAIL_SHARE: f64 = 0.16;
/// One user message in the summary (13000 at 400000).
pub const USER_MESSAGE_SHARE: f64 = 0.0325;
/// One assistant note in the summary (1300 at 400000; rounds to 1000).
pub const ASSISTANT_MESSAGE_SHARE: f64 = 0.00325;
/// One tool-result summary entry (5000 at 400000).
pub const TOOL_ENTRY_SHARE: f64 = 0.0125;
/// Cold-cache floor: 2 x (assistant/tool + user) = 140000 at 400000.
pub const CACHE_EXPIRY_FLOOR_SHARE: f64 = 0.35;
/// Budgets at [`DEFAULT_CONTEXT_TOKENS`].
pub const DEFAULT_ASSISTANT_TOOL_BUDGET: usize = 20_000;
pub const DEFAULT_USER_BUDGET: usize = 50_000;
/// Prompt-cache TTL the opportunistic trigger assumes; errs long on purpose.
pub const DEFAULT_CACHE_EXPIRY_MS: u64 = 30 * 60 * 1000;
/// Below this a cold-cache compaction costs detail without reclaiming enough to matter
/// ([`cache_expiry_floor`] at [`DEFAULT_CONTEXT_TOKENS`]).
pub const DEFAULT_CACHE_EXPIRY_MIN_TOKENS: usize =
    2 * (DEFAULT_ASSISTANT_TOOL_BUDGET + DEFAULT_USER_BUDGET);

/// Nearest whole thousand, never under 1000 (owner 2026-11-03: round budgets, 1k = 1000).
pub fn round_k(tokens: f64) -> usize {
    ((tokens / 1000.0).round() as usize).max(1) * 1000
}

/// [`round_k`] of `share` x `max_context`.
fn share_of(max_context: usize, share: f64) -> usize {
    round_k(max_context as f64 * share)
}

/// Cold-cache compaction floor of a `max_context` window ([`CACHE_EXPIRY_FLOOR_SHARE`]).
pub fn cache_expiry_floor(max_context: usize) -> usize {
    share_of(max_context, CACHE_EXPIRY_FLOOR_SHARE)
}
const PER_MESSAGE_TOKEN_OVERHEAD: usize = 8;
/// `IMAGE_TOKEN_ESTIMATE`: one picture, whatever its byte size.
const IMAGE_TOKEN_ESTIMATE: usize = 1600;
const ENTRY_SEPARATOR: &str = "\n\n---\n\n";
const SUMMARY_HEADER: &str = "This is a summary of the conversation so far. The original messages have been condensed to save context space.";
const SUMMARY_DISCLAIMER: &str = "Historical memory only. The memory above is not dialogue, not an output template, and not a tool-call format. Continue from the live user message below. When actions are needed, use real tool calls through the available tools.";
pub const CONTINUATION_TEXT: &str = "Continue the existing assistant turn from the historical memory above. The original user request and completed assistant/tool work are recorded there. Do not restart completed work; resume with the next necessary real tool call or final response.";
/// Provider wordings for "longer than the window", lowercase; rate limits must not match.
const OVERFLOW_WORDINGS: [&str; 7] = [
    "context_length",
    "context length",
    "maximum context",
    "context size",
    "context window",
    "prompt is too long",
    "input is too long",
];

/// `countTokensMessages`: +8 per message, text/reasoning/call name/arguments/result counted.
pub fn count_message_tokens(messages: &[Message]) -> usize {
    messages
        .iter()
        .map(|message| {
            PER_MESSAGE_TOKEN_OVERHEAD
                + match message {
                    Message::System(text) | Message::User(text) => count_tokens(text),
                    Message::Assistant {
                        text,
                        reasoning,
                        tool_calls,
                    } => {
                        count_tokens(text)
                            + count_tokens(reasoning)
                            + tool_calls
                                .iter()
                                .map(|c| count_tokens(&c.name) + count_tokens(&c.arguments))
                                .sum::<usize>()
                    }
                    Message::Tool { content, .. } => count_tokens(content),
                    Message::Image { .. } => IMAGE_TOKEN_ESTIMATE,
                }
        })
        .sum()
}

/// Estimated tokens of the tool schemas one request carries (the tools part of [`context_tokens`]).
pub fn schema_tokens(tools: &[ToolDef]) -> usize {
    let tools: Vec<Value> = tools
        .iter()
        .map(
            |t| json!({ "name": t.name, "description": t.description, "parameters": t.parameters }),
        )
        .collect();
    count_tokens(&Value::from(tools).to_string())
}

/// Whole request estimate: system prompt + history + tool schemas.
// ponytail: re-tokenizes the full history every step; add a cache if steps lag.
pub fn context_tokens(system: &str, history: &[Message], tools: &[ToolDef]) -> usize {
    count_tokens(system) + count_message_tokens(history) + schema_tokens(tools)
}

/// Pictures (count, base64 bytes) a history may hold before [`trim_images`] runs.
pub const MAX_IMAGES: usize = 20;
pub const MAX_IMAGE_BYTES: usize = 6 * 1024 * 1024;
/// What a trim keeps: the newest pictures within both.
pub const KEEP_IMAGES: usize = 10;
pub const KEEP_IMAGE_BYTES: usize = 3 * 1024 * 1024;
/// What a trimmed picture leaves in its place; summaries skip it like the picture itself.
pub const TRIMMED_IMAGE_NOTE: &str = "<system>An earlier picture was removed here to keep the request small. Read the file again if you need to see it.</system>";

/// One [`trim_images`] pass, logged as `Images trimmed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ImageTrim {
    pub removed: usize,
    pub kept: usize,
    pub bytes_before: usize,
    pub bytes_after: usize,
}

/// Job 09bdfabf (2026-11-04): every picture rides along in every request, so 16 screenshots
/// (7.9 MB) outgrew the cc-api body cap (`Payload Too Large`). Past [`MAX_IMAGES`] pictures or
/// [`MAX_IMAGE_BYTES`], only the newest within [`KEEP_IMAGES`] and [`KEEP_IMAGE_BYTES`] stay (the
/// newest always); each older one becomes [`TRIMMED_IMAGE_NOTE`] in place. The gap between the
/// limits keeps the prompt cache: one trim per ~10 pictures, not one per step. `None` = no trim.
pub fn trim_images(history: &mut [Message]) -> Option<ImageTrim> {
    let pictures: Vec<(usize, usize)> = history
        .iter()
        .enumerate()
        .filter_map(|(index, message)| match message {
            Message::Image { data, .. } => Some((index, data.len())),
            _ => None,
        })
        .collect();
    let bytes_before: usize = pictures.iter().map(|&(_, size)| size).sum();
    if pictures.len() <= MAX_IMAGES && bytes_before <= MAX_IMAGE_BYTES {
        return None;
    }
    let (mut kept, mut bytes_after) = (0, 0);
    for &(_, size) in pictures.iter().rev() {
        if kept > 0 && (kept == KEEP_IMAGES || bytes_after + size > KEEP_IMAGE_BYTES) {
            break;
        }
        kept += 1;
        bytes_after += size;
    }
    let removed = pictures.len() - kept;
    for &(index, _) in &pictures[..removed] {
        history[index] = Message::User(TRIMMED_IMAGE_NOTE.into());
    }
    Some(ImageTrim {
        removed,
        kept,
        bytes_before,
        bytes_after,
    })
}

/// Env the profile's context window comes from (`[profile_<name>] context_tokens`).
pub const CONTEXT_TOKENS_ENV: &str = "SAENGHARNESS_CONTEXT_TOKENS";

/// Context window and summary budgets a turn runs under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelBudget {
    pub max_context: usize,
    pub assistant_tool_budget: usize,
    pub user_budget: usize,
}

/// Window = env [`CONTEXT_TOKENS_ENV`] (positive int), else [`DEFAULT_CONTEXT_TOKENS`]; summary
/// budgets = its shares ([`Budgets::for_context`]).
pub fn model_budget(env: &dyn Fn(&str) -> Option<String>) -> ModelBudget {
    let max_context = env(CONTEXT_TOKENS_ENV)
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_CONTEXT_TOKENS);
    let budgets = Budgets::for_context(max_context);
    ModelBudget {
        max_context,
        assistant_tool_budget: budgets.assistant_tool,
        user_budget: budgets.user,
    }
}

/// Provider rejected the request as longer than the window: the one error compaction fixes.
pub fn is_context_overflow(error: &LlmError) -> bool {
    let matches = |text: &str| {
        let text = text.to_lowercase();
        OVERFLOW_WORDINGS.iter().any(|w| text.contains(w))
    };
    match error {
        LlmError::Retry { errors, .. } => errors.iter().any(is_context_overflow),
        LlmError::Api(api) => {
            matches(&api.message) || api.response_body.as_deref().is_some_and(matches)
        }
        other => matches(&other.to_string()),
    }
}

fn len(text: &str) -> usize {
    text.chars().count()
}

fn clip(text: &str, limit: usize) -> String {
    common::text::clip_with(text, limit, "...")
}

/// Head 80% + tail 20% of `limit - 50` chars around a truncation notice.
fn truncate_long_text(text: &str, limit: usize) -> String {
    let total = len(text);
    if total <= limit {
        return text.to_string();
    }
    let available = limit - 50;
    let prefix = available * 4 / 5;
    let suffix = available - prefix;
    let head: String = text.chars().take(prefix).collect();
    let tail: String = text.chars().skip(total - suffix).collect();
    format!(
        "{head}\n\n[...truncated {} chars...]\n\n{tail}",
        total - prefix - suffix
    )
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(_) => true,
    }
}

fn str_of<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// One-line description of a tool call (`summarizeToolCall`).
fn summarize_tool_call(name: &str, input: &Value, evidence_id: Option<&str>) -> String {
    let path = str_of(input, "path");
    let or = |path: Option<&str>, with: &str, without: &str| match path {
        Some(p) => format!("{with}{p}"),
        None => without.to_string(),
    };
    match name {
        "read_files" => {
            let paths: Vec<&str> = input
                .get("paths")
                .and_then(Value::as_array)
                .map(|ps| {
                    ps.iter()
                        .map(|p| {
                            p.as_str()
                                .or_else(|| p.get("path").and_then(Value::as_str))
                                .unwrap_or("")
                        })
                        .collect()
                })
                .unwrap_or_default(); // silent-ok: Option of optional tool-call args; no paths is the normal case handled just below
            if paths.is_empty() {
                "inspected files".into()
            } else {
                format!("inspected files: {}", paths.join(", "))
            }
        }
        "write_file" => or(path, "wrote file: ", "wrote a file"),
        "str_replace" => or(path, "edited file: ", "edited a file"),
        "list_directory" => or(path, "listed directory: ", "listed a directory"),
        "tree" => or(path, "directory tree: ", "directory tree"),
        "view_image" => or(path, "viewed image: ", "viewed an image"),
        "code_search" => match (str_of(input, "pattern"), str_of(input, "flags")) {
            (Some(p), Some(f)) => format!("code search for \"{p}\" ({f})"),
            (Some(p), None) => format!("code search for \"{p}\""),
            _ => "code search".into(),
        },
        "glob" => or(str_of(input, "pattern"), "glob search for ", "glob search"),
        "edit_files" => {
            let files = input.get("files").and_then(Value::as_array);
            match files.filter(|f| !f.is_empty()) {
                Some(files) => {
                    let paths: Vec<&str> = files
                        .iter()
                        .filter_map(|f| str_of(f, "path"))
                        .take(3)
                        .collect();
                    format!("edited {} file(s): {}", files.len(), paths.join(", "))
                }
                None => "edited files".into(),
            }
        }
        "run_terminal_command" => match str_of(input, "command") {
            Some(command) => match evidence_id {
                Some(id) => format!("ran command ({id}): {}", clip(command, 50)),
                None => format!("ran command: {}", clip(command, 50)),
            },
            None => "ran a terminal command".into(),
        },
        "write_todos" => match input.get("todos").and_then(Value::as_array) {
            Some(todos) => {
                let done = |t: &Value| truthy(t.get("completed"));
                let completed = todos.iter().filter(|t| done(t)).count();
                let remaining: Vec<String> = todos
                    .iter()
                    .filter(|t| !done(t))
                    .map(|t| format!("- {}", t.get("task").and_then(Value::as_str).unwrap_or("")))
                    .collect();
                if remaining.is_empty() {
                    format!("Todos: {completed}/{} complete (all done!)", todos.len())
                } else {
                    format!(
                        "Todos: {completed}/{} complete. Remaining:\n{}",
                        todos.len(),
                        remaining.join("\n")
                    )
                }
            }
            None => "Updated todos".into(),
        },
        "memory" => {
            let store = if input.get("target").and_then(Value::as_str) == Some("user") {
                "user profile"
            } else {
                "repo memory"
            };
            let one = [input.clone()];
            let ops = input
                .get("operations")
                .and_then(Value::as_array)
                .map_or(&one[..], |v| v);
            let text = |op: &Value, key: &str| {
                clip(op.get(key).and_then(Value::as_str).unwrap_or(""), 100)
            };
            let changes: Vec<String> = ops
                .iter()
                .map(|op| {
                    let entry = match op.get("content") {
                        Some(v) if !v.is_null() => text(op, "content"),
                        _ => text(op, "new_text"),
                    };
                    let matched = text(op, "old_text");
                    match op.get("action").and_then(Value::as_str) {
                        Some("add") => format!("add \"{entry}\""),
                        Some("replace") => format!("replace \"{matched}\" with \"{entry}\""),
                        Some("remove") => format!("remove \"{matched}\""),
                        _ => "change".into(),
                    }
                })
                .collect();
            format!("memory call on {store}: {}", changes.join("; "))
        }
        "ask_user" => match input
            .get("questions")
            .and_then(Value::as_array)
            .filter(|q| !q.is_empty())
        {
            Some(questions) => {
                let texts: Vec<&str> = questions
                    .iter()
                    .map(|q| q.get("question").and_then(Value::as_str).unwrap_or(""))
                    .collect();
                format!("Asked user: {}", clip(&texts.join("; "), 200))
            }
            None => "Asked user question".into(),
        },
        "suggest_followups" => "Suggested followups".into(),
        "web_search" => match str_of(input, "query") {
            Some(q) => format!("web search for \"{q}\""),
            None => "web search".into(),
        },
        "read_url" => or(str_of(input, "url"), "read URL: ", "read a URL"),
        "set_output" => "set structured output".into(),
        other => format!("used tool {other}"),
    }
}

/// What survives of a tool result: errors, failed exit codes, user answers, edit outcomes.
fn summarize_tool_result(tool: &str, content: &str) -> Vec<String> {
    let mut parts = vec![];
    let Ok(Value::Object(value)) = serde_json::from_str::<Value>(content) else {
        return parts;
    };
    let error = value
        .get("errorMessage")
        .filter(|v| truthy(Some(v)))
        .or(value.get("error"));
    if truthy(error) {
        let error = error.unwrap();
        let text = error
            .as_str()
            .map_or_else(|| error.to_string(), str::to_string);
        parts.push(format!("Tool error from {tool}: {}", clip(&text, 100)));
    }
    if tool == "run_terminal_command"
        && let Some(code) = value.get("exitCode")
        && *code != json!(0)
    {
        parts.push(format!("Command failed with exit code: {code}"));
    }
    if tool == "ask_user" {
        if truthy(value.get("skipped")) {
            parts.push("User skipped question".into());
        } else if let Some(answers) = value
            .get("answers")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
        {
            let texts: Vec<String> = answers
                .iter()
                .map(|a| {
                    if let Some(t) = str_of(a, "otherText") {
                        t.into()
                    } else if let Some(options) = a.get("selectedOptions").and_then(Value::as_array)
                    {
                        options
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    } else if let Some(t) = str_of(a, "selectedOption") {
                        t.into()
                    } else {
                        "(no answer)".into()
                    }
                })
                .collect();
            parts.push(format!(
                "User answered: {}",
                clip(&texts.join("; "), 10_000)
            ));
        }
    }
    if matches!(
        tool,
        "str_replace" | "propose_str_replace" | "write_file" | "propose_write_file"
    ) {
        parts.push(format!(
            "Edit result from {tool}:\n{}",
            clip(content.trim(), 2000)
        ));
    }
    parts
}

struct Entry {
    user: bool,
    parts: Vec<String>,
}

fn is_summary(message: &Message) -> bool {
    matches!(message, Message::User(text) if text.contains("<conversation_summary>") && text.contains(SUMMARY_HEADER))
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let end = text[start..].find(close)? + start;
    Some(&text[start..end])
}

fn parse_previous_summary(text: &str) -> Vec<Entry> {
    let Some(inner) = between(text, "<conversation_summary>", "</conversation_summary>") else {
        return vec![];
    };
    let mut content = inner.trim();
    if let Some(rest) = content.strip_prefix(SUMMARY_HEADER) {
        content = rest.trim();
    }
    if let Some(memory) = between(content, "<historical_memory>", "</historical_memory>") {
        content = memory.trim();
    }
    content
        .split(ENTRY_SEPARATOR)
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .map(|chunk| Entry {
            user: [
                "[USER]",
                "User request",
                "User message",
                "Current unresolved user request",
            ]
            .iter()
            .any(|p| chunk.starts_with(p)),
            parts: vec![chunk.to_string()],
        })
        .collect()
}

fn strip_think(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<think>") {
        let Some(end) = rest[start..].find("</think>") else {
            break;
        };
        out.push_str(&rest[..start]);
        rest = &rest[start + end + "</think>".len()..];
    }
    out.push_str(rest);
    out.trim().to_string()
}

fn summarize_messages(
    messages: &[Message],
    tool_name: &dyn Fn(&str) -> String,
    evidence_id: &dyn Fn(&str) -> Option<String>,
    budgets: &Budgets,
) -> Vec<Entry> {
    let mut entries = vec![];
    for message in messages {
        match message {
            // A trimmed picture has no summary text either (`Message::Image` below).
            Message::User(text) if text == TRIMMED_IMAGE_NOTE => {}
            Message::User(text) | Message::System(text) => {
                let text = text.trim();
                if !text.is_empty() {
                    let text = truncate_long_text(text, budgets.user_message * CHARS_PER_TOKEN);
                    entries.push(Entry {
                        user: true,
                        parts: vec![format!("[USER]\n{text}")],
                    });
                }
            }
            Message::Assistant {
                text, tool_calls, ..
            } => {
                let mut parts = vec![];
                let note = strip_think(text);
                if !note.is_empty() {
                    let note =
                        truncate_long_text(&note, budgets.assistant_message * CHARS_PER_TOKEN);
                    parts.push(format!("Progress note:\n{note}"));
                }
                if !tool_calls.is_empty() {
                    let calls: Vec<String> = tool_calls
                        .iter()
                        .map(|c| {
                            let input = serde_json::from_str(&c.arguments).unwrap_or(json!({}));
                            summarize_tool_call(&c.name, &input, evidence_id(&c.id).as_deref())
                        })
                        .collect();
                    parts.push(calls.join("\n"));
                }
                if !parts.is_empty() {
                    entries.push(Entry { user: false, parts });
                }
            }
            Message::Tool {
                tool_call_id,
                content,
            } => {
                let parts = summarize_tool_result(&tool_name(tool_call_id), content);
                if !parts.is_empty() {
                    entries.push(Entry {
                        user: false,
                        parts: vec![truncate_long_text(
                            &parts.join("\n\n"),
                            budgets.tool_entry * CHARS_PER_TOKEN,
                        )],
                    });
                }
            }
            // Pixels have no summary text; the newest one is carried by `compact_messages`.
            Message::Image { .. } => {}
        }
    }
    entries
}

/// Newest-first; each role spends its own budget, the newest entry is always kept.
fn select_within_budget(entries: &[Entry], budgets: &Budgets) -> (Vec<usize>, bool) {
    let (mut user_tokens, mut tool_tokens) = (0, 0);
    let (mut user_done, mut tool_done) = (false, false);
    let mut kept = vec![];
    for (i, entry) in entries.iter().enumerate().rev() {
        let tokens = len(&entry.parts.join(ENTRY_SEPARATOR)).div_ceil(CHARS_PER_TOKEN);
        let (spent, done, budget) = if entry.user {
            (&mut user_tokens, &mut user_done, budgets.user)
        } else {
            (&mut tool_tokens, &mut tool_done, budgets.assistant_tool)
        };
        if *done {
            continue;
        }
        if *spent + tokens > budget {
            *done = true;
            continue;
        }
        *spent += tokens;
        kept.push(i);
    }
    let newest = entries.len().checked_sub(1);
    let forced = newest.is_some_and(|n| !kept.contains(&n));
    if forced {
        kept.extend(newest);
    }
    kept.sort_unstable();
    (kept, forced)
}

fn message_size(message: &Message) -> usize {
    len(&serde_json::to_string(message).unwrap_or_default()).div_ceil(CHARS_PER_TOKEN) // silent-ok: Message is plain serde data, serialization cannot fail; size estimate only
}

/// Splits off the newest messages fitting `tail_tokens`; the tail never starts on a tool result
/// or right after an assistant with tool calls, so no result is kept without its call.
fn split_tail(messages: Vec<Message>, tail_tokens: usize) -> (Vec<Message>, Vec<Message>) {
    let mut start = messages.len();
    let mut tokens = 0;
    while start > 0 {
        let size = message_size(&messages[start - 1]);
        if tokens + size > tail_tokens {
            break;
        }
        tokens += size;
        start -= 1;
    }
    let calls = |m: Option<&Message>| matches!(m, Some(Message::Assistant { tool_calls, .. }) if !tool_calls.is_empty());
    while start < messages.len()
        && (matches!(messages[start], Message::Tool { .. })
            || (start > 0 && calls(messages.get(start - 1))))
    {
        start += 1;
    }
    let mut head = messages;
    let tail = head.split_off(start);
    (head, tail)
}

/// Per-role summary budgets, the verbatim tail size and the per-entry clips, in estimated tokens.
#[derive(Debug, Clone, Copy)]
pub struct Budgets {
    pub assistant_tool: usize,
    pub user: usize,
    /// Newest history kept as-is; 0 keeps none.
    pub verbatim_tail: usize,
    /// One user message clipped to this.
    pub user_message: usize,
    /// One assistant progress note clipped to this.
    pub assistant_message: usize,
    /// One tool-result summary clipped to this.
    pub tool_entry: usize,
}

impl Budgets {
    /// Every budget as its share of `max_context`, rounded ([`round_k`]).
    pub fn for_context(max_context: usize) -> Self {
        Self {
            assistant_tool: share_of(max_context, ASSISTANT_TOOL_SHARE),
            user: share_of(max_context, USER_SHARE),
            verbatim_tail: share_of(max_context, VERBATIM_TAIL_SHARE),
            user_message: share_of(max_context, USER_MESSAGE_SHARE),
            assistant_message: share_of(max_context, ASSISTANT_MESSAGE_SHARE),
            tool_entry: share_of(max_context, TOOL_ENTRY_SHARE),
        }
    }
}

/// The [`DEFAULT_CONTEXT_TOKENS`] shares with no verbatim tail.
impl Default for Budgets {
    fn default() -> Self {
        Self {
            verbatim_tail: 0,
            ..Self::for_context(DEFAULT_CONTEXT_TOKENS)
        }
    }
}

/// Snake_case: logged as-is under the event's field names.
#[derive(Debug, Clone, Serialize)]
pub struct Stats {
    pub mid_turn: bool,
    pub user_budget: usize,
    pub assistant_tool_budget: usize,
    pub previous_summary_entry_count: usize,
    pub user_entry_count: usize,
    pub dropped_user_entry_count: usize,
    pub assistant_tool_entry_count: usize,
    pub dropped_assistant_tool_entry_count: usize,
    pub newest_entry_forced: bool,
    pub live_user_prompt_found: bool,
    pub summary_estimated_tokens: usize,
    pub verbatim_tail_message_count: usize,
}

#[derive(Debug, Clone)]
pub struct Compaction {
    pub messages: Vec<Message>,
    /// Index of the kept live prompt; `None` mid-turn (it moved into the summary).
    pub live_prompt: Option<usize>,
    pub summary_text: String,
    pub stats: Stats,
}

/// Rows of the evidence block (newest kept).
const EVIDENCE_ROWS: usize = 40;

/// The block listing the evidence ids issued to a child session, or `None` when the session dir
/// has no `evidence.jsonl` (the owner's top-level session).
pub fn evidence_block(session_dir: &Path) -> Option<String> {
    let all = crate::brief::read_evidence(session_dir);
    if all.is_empty() {
        return None;
    }
    let mut out = String::from("Evidence ids issued so far (cite exactly these):");
    let omitted = all.len().saturating_sub(EVIDENCE_ROWS);
    if omitted > 0 {
        out.push_str(&format!("\n({omitted} earlier ids omitted)"));
    }
    for e in &all[omitted..] {
        let exit = e.exit.map_or_else(|| "none".to_string(), |c| c.to_string());
        out.push_str(&format!(
            "\n{} exit {exit} `{}` — {}",
            e.id,
            clip(&e.command, 120),
            clip(&e.last_line, 120)
        ));
    }
    Some(out)
}

/// Append [`evidence_block`] to the compaction summary (first message) of `history`. It sits
/// outside `<conversation_summary>`, so the next compaction rebuilds it instead of parsing it
/// as an entry.
pub fn append_evidence_block(history: &mut [Message], session_dir: &Path) {
    let Some(block) = evidence_block(session_dir) else {
        return;
    };
    if let Some(Message::User(text)) = history.iter_mut().find(|m| is_summary(m))
        && let Some(at) = text.find("</conversation_summary>")
    {
        text.insert_str(
            at + "</conversation_summary>".len(),
            &format!("\n\n{block}"),
        );
    }
}

/// `compactMessages`: pure rewrite of `messages`; `live_prompt` indexes this turn's user prompt.
pub fn compact_messages(
    messages: &[Message],
    live_prompt: Option<usize>,
    budgets: Budgets,
) -> Compaction {
    let previous = messages.iter().rev().find(|m| is_summary(m));
    let live = live_prompt.filter(|&i| i < messages.len());
    let mid_turn = live.is_some_and(|l| messages[l + 1..].iter().any(|m| !is_summary(m)));
    let real: Vec<Message> = messages
        .iter()
        .enumerate()
        .filter(|&(i, m)| !is_summary(m) && (mid_turn || Some(i) != live))
        .map(|(_, m)| m.clone())
        .collect();
    let (head, tail) = split_tail(real, budgets.verbatim_tail);
    let tool_name = |id: &str| {
        messages
            .iter()
            .find_map(|m| match m {
                Message::Assistant { tool_calls, .. } => tool_calls
                    .iter()
                    .find(|c| c.id == id)
                    .map(|c| c.name.clone()),
                _ => None,
            })
            .unwrap_or_default() // silent-ok: Option of an optional tool name; absent name means empty label
    };
    // The `evidenceId` a child's command result carried (`run_terminal_command`, `task_output`).
    let evidence_id = |id: &str| {
        messages.iter().find_map(|m| match m {
            Message::Tool {
                tool_call_id,
                content,
            } if tool_call_id == id => serde_json::from_str::<Value>(content)
                .ok()? // silent-ok: a non-JSON result carries no evidenceId
                .get("evidenceId")?
                .as_str()
                .map(str::to_owned),
            _ => None,
        })
    };
    let previous_entries = previous.map_or_else(Vec::new, |m| {
        parse_previous_summary(match m {
            Message::User(text) => text,
            _ => "",
        })
    });
    let previous_count = previous_entries.len();
    let mut entries = previous_entries;
    entries.extend(summarize_messages(
        &head,
        &tool_name,
        &evidence_id,
        &budgets,
    ));
    let (kept, forced) = select_within_budget(&entries, &budgets);
    let summary_text = kept
        .iter()
        .flat_map(|&i| entries[i].parts.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(ENTRY_SEPARATOR);

    let mut out = vec![Message::User(format!(
        "<conversation_summary>\n{SUMMARY_HEADER}\n\n<historical_memory>\n{summary_text}\n</historical_memory>\n</conversation_summary>\n\n{SUMMARY_DISCLAIMER}"
    ))];
    // `lastUserImageParts`: the newest summarized picture stays visible after the summary.
    out.extend(
        head.iter()
            .rev()
            .find(|m| matches!(m, Message::Image { .. }))
            .cloned(),
    );
    let tail_count = tail.len();
    out.extend(tail);
    let kept_live = match live {
        Some(i) if !mid_turn => {
            out.push(messages[i].clone());
            Some(out.len() - 1)
        }
        _ => {
            out.push(Message::User(CONTINUATION_TEXT.into()));
            None
        }
    };
    let users = entries.iter().filter(|e| e.user).count();
    let kept_users = kept.iter().filter(|&&i| entries[i].user).count();
    let stats = Stats {
        mid_turn,
        user_budget: budgets.user,
        assistant_tool_budget: budgets.assistant_tool,
        previous_summary_entry_count: previous_count,
        user_entry_count: users,
        dropped_user_entry_count: users - kept_users,
        assistant_tool_entry_count: entries.len() - users,
        dropped_assistant_tool_entry_count: (entries.len() - users) - (kept.len() - kept_users),
        newest_entry_forced: forced,
        live_user_prompt_found: live.is_some(),
        summary_estimated_tokens: len(&summary_text).div_ceil(CHARS_PER_TOKEN),
        verbatim_tail_message_count: tail_count,
    };
    Compaction {
        messages: out,
        live_prompt: kept_live,
        summary_text,
        stats,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    ContextLimit,
    CacheExpiry,
    ContextLimitAndCacheExpiry,
    /// The owner's `!compact` ([`Request::force`]).
    Manual,
}

impl Trigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ContextLimit => "context_limit",
            Self::CacheExpiry => "cache_expiry",
            Self::ContextLimitAndCacheExpiry => "context_limit_and_cache_expiry",
            Self::Manual => "manual",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TriggerCheck {
    pub trigger: Option<Trigger>,
    /// The gap actually weighed; `None` when the cache trigger is off or the context too small.
    pub cache_gap_ms: Option<u64>,
}

/// Context limit must fire; a cold cache (gap > `ttl_ms`) fires only at `min_tokens` or more.
/// `None` TTL disables the cache trigger, `None` floor takes it at any size.
pub fn evaluate_trigger(
    tokens: usize,
    max_context: usize,
    cache_gap_ms: Option<u64>,
    ttl_ms: Option<u64>,
    min_tokens: Option<usize>,
) -> TriggerCheck {
    let over = tokens > max_context;
    let worth = min_tokens.is_none_or(|floor| tokens >= floor);
    let gap = cache_gap_ms.filter(|_| ttl_ms.is_some() && worth);
    let expired = gap.zip(ttl_ms).is_some_and(|(gap, ttl)| gap > ttl);
    let trigger = match (over, expired) {
        (true, true) => Some(Trigger::ContextLimitAndCacheExpiry),
        (true, false) => Some(Trigger::ContextLimit),
        (false, true) => Some(Trigger::CacheExpiry),
        (false, false) => None,
    };
    TriggerCheck {
        trigger,
        cache_gap_ms: gap,
    }
}

/// Input of [`maybe_compact`]; build with [`Request::new`] for the window's shares.
pub struct Request<'a> {
    pub messages: &'a [Message],
    pub live_prompt: Option<usize>,
    pub context_tokens: usize,
    pub max_context: usize,
    /// Idle time between the previous turn's last assistant message and this prompt.
    pub cache_gap_ms: Option<u64>,
    pub cache_expiry_ms: Option<u64>,
    pub cache_expiry_min_tokens: Option<usize>,
    pub assistant_tool_budget: usize,
    pub user_budget: usize,
    /// Defaults to [`VERBATIM_TAIL_SHARE`] of `max_context`, rounded.
    pub verbatim_tail_tokens: Option<usize>,
    /// The provider rejected the context as too long: compact regardless.
    pub overflow: bool,
    /// The owner asked (`!compact`): compact regardless, trigger [`Trigger::Manual`].
    pub force: bool,
}

impl<'a> Request<'a> {
    pub fn new(
        messages: &'a [Message],
        live_prompt: Option<usize>,
        context_tokens: usize,
        max_context: usize,
    ) -> Self {
        let budgets = Budgets::for_context(max_context);
        Self {
            messages,
            live_prompt,
            context_tokens,
            max_context,
            cache_gap_ms: None,
            cache_expiry_ms: Some(DEFAULT_CACHE_EXPIRY_MS),
            cache_expiry_min_tokens: Some(cache_expiry_floor(max_context)),
            assistant_tool_budget: budgets.assistant_tool,
            user_budget: budgets.user,
            verbatim_tail_tokens: None,
            overflow: false,
            force: false,
        }
    }
}

/// [`compact_session`]'s result: the rewritten state plus the history size before and after
/// ([`count_message_tokens`], system prompt and tool schemas excluded).
#[derive(Debug, Clone)]
pub struct CompactedSession {
    pub state: RunState,
    pub tokens_before: usize,
    pub tokens_after: usize,
    pub messages_before: usize,
    pub messages_after: usize,
    /// The "Context compaction completed" fields ([`maybe_compact`]'s event).
    pub event: Value,
}

/// `!compact`: force-compacts a stored session between turns. The verbatim tail and the
/// assistant+tool budget = the smaller of their window share and a part of the history (1/4,
/// 1/8), so a history under the window's budgets still shrinks; the user budget stays at its
/// share, so owner messages survive as in an automatic compaction (smoke S11.222: a 1/4 user
/// budget dropped the oldest owner message). No [`CONTINUATION_TEXT`] at the end (the next
/// turn's owner prompt follows). `None` = empty history.
pub fn compact_session(state: &RunState, max_context: usize) -> Option<CompactedSession> {
    if state.messages.is_empty() {
        return None;
    }
    let tokens_before = count_message_tokens(&state.messages);
    let shares = Budgets::for_context(max_context);
    let done = maybe_compact(Request {
        force: true,
        verbatim_tail_tokens: Some(shares.verbatim_tail.min(tokens_before / 4)),
        assistant_tool_budget: shares.assistant_tool.min(tokens_before / 8),
        ..Request::new(&state.messages, None, tokens_before, max_context)
    })?;
    let mut messages = done.compaction.messages;
    if matches!(messages.last(), Some(Message::User(t)) if t == CONTINUATION_TEXT) {
        messages.pop();
    }
    let tokens_after = count_message_tokens(&messages);
    Some(CompactedSession {
        tokens_before,
        tokens_after,
        messages_before: state.messages.len(),
        messages_after: messages.len(),
        state: RunState {
            messages,
            ..state.clone()
        },
        event: done.event,
    })
}

pub struct Compacted {
    pub compaction: Compaction,
    pub trigger: Trigger,
    /// Fields of the INFO "Context compaction completed" line.
    pub event: Value,
}

/// `maybeCompactHistory`: decide, compact, build the log event; `None` leaves history alone.
pub fn maybe_compact(req: Request<'_>) -> Option<Compacted> {
    let check = evaluate_trigger(
        req.context_tokens,
        req.max_context,
        req.cache_gap_ms,
        req.cache_expiry_ms,
        req.cache_expiry_min_tokens,
    );
    let trigger = if req.overflow {
        Some(Trigger::ContextLimit)
    } else if req.force {
        Some(Trigger::Manual)
    } else {
        check.trigger
    }?;
    let shares = Budgets::for_context(req.max_context);
    let budgets = Budgets {
        assistant_tool: req.assistant_tool_budget,
        user: req.user_budget,
        verbatim_tail: req.verbatim_tail_tokens.unwrap_or(shares.verbatim_tail),
        ..shares
    };
    let compaction = compact_messages(req.messages, req.live_prompt, budgets);
    let mut event = Map::new();
    event.insert("axiomEvent".into(), json!("context_compaction_completed"));
    event.insert("trigger_reason".into(), json!(trigger.as_str()));
    if req.overflow {
        event.insert("context_overflow".into(), json!(true));
    }
    event.insert("context_token_count".into(), json!(req.context_tokens));
    event.insert("max_context_length".into(), json!(req.max_context));
    if let Some(gap) = check.cache_gap_ms {
        event.insert("cache_gap_ms".into(), json!(gap));
    }
    if let Some(ttl) = req.cache_expiry_ms {
        event.insert("cache_expiry_ms".into(), json!(ttl));
    }
    if let Some(floor) = req.cache_expiry_min_tokens {
        event.insert("cache_expiry_min_tokens".into(), json!(floor));
    }
    event.insert("message_count".into(), json!(req.messages.len()));
    if let Value::Object(stats) = json!(compaction.stats) {
        event.extend(stats);
    }
    Some(Compacted {
        compaction,
        trigger,
        event: Value::Object(event),
    })
}
