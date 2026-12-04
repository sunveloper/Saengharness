// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Response side: SSE chunks to stream events (tool-call assembly, usage, finish reason) and the
//! non-stream body, plus call usage and live usage.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::Value;

use super::error::{ApiCallError, LlmError, error_chunk_to_api_error, error_data};
use super::recovery::StreamFinishInfo;
use super::wire::ToolCall;

/// Live usage goes out at most this often.
const LIVE_USAGE_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    Reasoning(String),
    Text(String),
    /// A complete call: arguments parse as JSON, or the stream ended.
    ToolCall(ToolCall),
    /// A chunk that failed schema validation; the stream goes on (AI SDK `error` part).
    ChunkError(String),
    /// Running counts, at most every 5 s while counts exist.
    LiveUsage(LiveUsage),
    /// Always the last event of a stream that ended cleanly.
    Finish(Finish),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Finish {
    pub reason: FinishReason,
    pub usage: Usage,
    /// `readCallUsage` over the stream; `None` without input or output counts.
    pub call_usage: Option<CallUsage>,
    /// `id` of the first chunk.
    pub response_id: Option<String>,
}

impl Finish {
    pub fn info(&self) -> StreamFinishInfo {
        StreamFinishInfo {
            finish_reason: self.reason,
            has_usage: self.usage.has_any(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FinishReason {
    Stop,
    Length,
    ContentFilter,
    ToolCalls,
    /// A chunk failed validation.
    Error,
    #[default]
    Unknown,
}

impl FinishReason {
    fn from_wire(reason: &str) -> Self {
        match reason {
            "stop" => Self::Stop,
            "length" => Self::Length,
            "content_filter" => Self::ContentFilter,
            "function_call" | "tool_calls" => Self::ToolCalls,
            _ => Self::Unknown,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Length => "length",
            Self::ContentFilter => "content-filter",
            Self::ToolCalls => "tool-calls",
            Self::Error => "error",
            Self::Unknown => "unknown",
        }
    }
}

/// The OpenAI-shaped `usage` object.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
}

impl Usage {
    /// Any of input, output or total present.
    pub fn has_any(&self) -> bool {
        self.input_tokens.is_some() || self.output_tokens.is_some() || self.total_tokens.is_some()
    }

    fn from_wire(usage: &WireUsage) -> Self {
        Self {
            input_tokens: tokens(usage.prompt_tokens),
            output_tokens: tokens(usage.completion_tokens),
            total_tokens: tokens(usage.total_tokens),
            reasoning_tokens: usage
                .completion_tokens_details
                .as_ref()
                .and_then(|details| tokens(details.reasoning_tokens)),
            cached_input_tokens: usage
                .prompt_tokens_details
                .as_ref()
                .and_then(|details| tokens(details.cached_tokens)),
        }
    }
}

/// Per-call counts for the usage marker: OpenAI `usage` first, llama.cpp `timings` second.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CallUsage {
    pub input: Option<u64>,
    pub output: Option<u64>,
    /// llama.cpp prefill tokens (`timings.prompt_n`), kept as sent.
    pub prompt_n: Option<u64>,
    /// DeepSeek `prompt_cache_hit_tokens`, else `prompt_tokens_details.cached_tokens`.
    pub cache_hit: Option<u64>,
    /// `prompt_tokens_details.cache_creation_tokens` (the bot's cc endpoint): the part of
    /// `input` written to the prompt cache, billed above the plain input rate.
    pub cache_write: Option<u64>,
    pub tok_per_s: Option<f64>,
    pub prompt_tok_per_s: Option<f64>,
}

impl CallUsage {
    pub(super) fn read(body: &Value) -> Self {
        let number = |pointer: &str| body.pointer(pointer).and_then(Value::as_f64);
        let rate = |pointer: &str| {
            number(pointer)
                .filter(|rate| rate.is_finite())
                .map(|rate| (rate * 10.0).round() / 10.0)
        };
        let prompt_n = tokens(number("/timings/prompt_n"));
        Self {
            input: tokens(number("/usage/prompt_tokens")).or(prompt_n),
            output: tokens(number("/usage/completion_tokens"))
                .or_else(|| tokens(number("/timings/predicted_n"))),
            prompt_n,
            cache_hit: tokens(number("/usage/prompt_cache_hit_tokens"))
                .or_else(|| tokens(number("/usage/prompt_tokens_details/cached_tokens"))),
            cache_write: tokens(number("/usage/prompt_tokens_details/cache_creation_tokens")),
            tok_per_s: rate("/timings/predicted_per_second"),
            prompt_tok_per_s: rate("/timings/prompt_per_second"),
        }
    }

    /// Field by field, `newer` wins where it has a value.
    fn merge(self, newer: Self) -> Self {
        Self {
            input: newer.input.or(self.input),
            output: newer.output.or(self.output),
            prompt_n: newer.prompt_n.or(self.prompt_n),
            cache_hit: newer.cache_hit.or(self.cache_hit),
            cache_write: newer.cache_write.or(self.cache_write),
            tok_per_s: newer.tok_per_s.or(self.tok_per_s),
            prompt_tok_per_s: newer.prompt_tok_per_s.or(self.prompt_tok_per_s),
        }
    }

    fn counted(self) -> Option<Self> {
        (self.input.is_some() || self.output.is_some()).then_some(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveUsage {
    /// llama.cpp: `prompt_n + cache_n`, else the call's input count.
    pub input: Option<u64>,
    pub output: u64,
    /// DeepSeek `prompt_cache_hit_tokens` / OpenAI `cached_tokens` / llama prefix cache.
    pub cache_hit: Option<u64>,
    /// [`CallUsage::cache_write`].
    pub cache_write: Option<u64>,
    pub tok_per_s: Option<f64>,
}

/// One non-stream call. Empty `text` / `reasoning` means none came back.
#[derive(Debug, Clone, PartialEq)]
pub struct Generation {
    pub text: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: FinishReason,
    pub usage: Usage,
    pub call_usage: Option<CallUsage>,
    pub response_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum AssistantRole {
    Assistant,
}

#[derive(Deserialize)]
struct WireUsage {
    prompt_tokens: Option<f64>,
    completion_tokens: Option<f64>,
    total_tokens: Option<f64>,
    prompt_tokens_details: Option<PromptTokensDetails>,
    completion_tokens_details: Option<CompletionTokensDetails>,
}

#[derive(Deserialize)]
struct PromptTokensDetails {
    cached_tokens: Option<f64>,
}

#[derive(Deserialize)]
struct CompletionTokensDetails {
    reasoning_tokens: Option<f64>,
    #[serde(rename = "accepted_prediction_tokens")]
    _accepted_prediction_tokens: Option<f64>,
    #[serde(rename = "rejected_prediction_tokens")]
    _rejected_prediction_tokens: Option<f64>,
}

/// Stream chunk schema; unknown keys pass, known keys must have the right type.
#[derive(Deserialize)]
struct Chunk {
    id: Option<String>,
    #[serde(rename = "created")]
    _created: Option<f64>,
    #[serde(rename = "model")]
    _model: Option<String>,
    choices: Vec<ChunkChoice>,
    usage: Option<WireUsage>,
}

#[derive(Deserialize)]
struct ChunkChoice {
    delta: Option<Delta>,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct Delta {
    #[serde(rename = "role")]
    _role: Option<AssistantRole>,
    content: Option<String>,
    reasoning_content: Option<String>,
    reasoning: Option<String>,
    #[serde(rename = "reasoning_details")]
    _reasoning_details: Option<Vec<IgnoredAny>>,
    tool_calls: Option<Vec<ToolCallDelta>>,
}

#[derive(Deserialize)]
struct ToolCallDelta {
    index: u64,
    id: Option<String>,
    function: FunctionDelta,
}

#[derive(Deserialize)]
struct FunctionDelta {
    name: Option<String>,
    arguments: Option<String>,
}

#[derive(Deserialize)]
struct GenerateResponse {
    id: Option<String>,
    #[serde(rename = "created")]
    _created: Option<f64>,
    #[serde(rename = "model")]
    _model: Option<String>,
    choices: Vec<GenerateChoice>,
    usage: Option<WireUsage>,
}

#[derive(Deserialize)]
struct GenerateChoice {
    message: GenerateMessage,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct GenerateMessage {
    #[serde(rename = "role")]
    _role: Option<AssistantRole>,
    content: Option<String>,
    reasoning_content: Option<String>,
    reasoning: Option<String>,
    #[serde(rename = "reasoning_details")]
    _reasoning_details: Option<Vec<IgnoredAny>>,
    tool_calls: Option<Vec<GenerateToolCall>>,
}

#[derive(Deserialize)]
struct GenerateToolCall {
    id: Option<String>,
    function: GenerateFunction,
}

#[derive(Deserialize)]
struct GenerateFunction {
    name: String,
    arguments: String,
}

struct ToolCallState {
    call: ToolCall,
    finished: bool,
}

/// Events from one SSE `data` payload; `active` when it produced output the idle timer counts
/// (reasoning, text, a tool-call delta, a validation error).
#[derive(Debug, Default)]
pub(super) struct Decoded {
    pub(super) events: Vec<StreamEvent>,
    pub(super) active: bool,
}

/// One stream's decoder state (`doStream` transform + the usage extractor).
pub(super) struct Decoder {
    url: String,
    finish_reason: FinishReason,
    usage: Usage,
    call_usage: CallUsage,
    response_id: Option<String>,
    first_chunk: bool,
    /// By wire `index`, so the end-of-stream flush runs in index order.
    tool_calls: BTreeMap<u64, ToolCallState>,
    last_live_at: Instant,
}

impl Decoder {
    /// `started` starts the live-usage clock.
    pub(super) fn new(url: &str, started: Instant) -> Self {
        Self {
            url: url.to_owned(),
            finish_reason: FinishReason::Unknown,
            usage: Usage::default(),
            call_usage: CallUsage::default(),
            response_id: None,
            first_chunk: true,
            tool_calls: BTreeMap::new(),
            last_live_at: started,
        }
    }

    /// Err ends the stream: invalid JSON, an in-band error chunk, a tool call without a name.
    pub(super) fn decode(&mut self, data: &str, now: Instant) -> Result<Decoded, LlmError> {
        let mut out = Decoded::default();
        if data == "[DONE]" {
            return Ok(out);
        }
        let raw: Value = serde_json::from_str(data).map_err(|error| {
            LlmError::InvalidResponse(format!(
                "JSON parsing failed: Text: {data}.\nError message: {error}"
            ))
        })?;
        if let Some(error) = error_data(&raw) {
            return Err(LlmError::from(error_chunk_to_api_error(error, &self.url)));
        }
        let chunk = match Chunk::deserialize(&raw) {
            Ok(chunk) => chunk,
            Err(error) => {
                self.finish_reason = FinishReason::Error;
                out.events.push(StreamEvent::ChunkError(format!(
                    "Type validation failed: Value: {data}.\nError message: {error}"
                )));
                out.active = true;
                return Ok(out);
            }
        };
        self.call_usage = self.call_usage.merge(CallUsage::read(&raw));
        if now.saturating_duration_since(self.last_live_at) >= LIVE_USAGE_INTERVAL {
            self.last_live_at = now;
            if let Some(live) = self.live_usage(&raw) {
                out.events.push(StreamEvent::LiveUsage(live));
            }
        }
        if self.first_chunk {
            self.first_chunk = false;
            self.response_id = chunk.id;
        }
        if let Some(usage) = &chunk.usage {
            let next = Usage::from_wire(usage);
            self.usage = Usage {
                reasoning_tokens: next.reasoning_tokens.or(self.usage.reasoning_tokens),
                cached_input_tokens: next.cached_input_tokens.or(self.usage.cached_input_tokens),
                ..next
            };
        }
        let Some(choice) = chunk.choices.into_iter().next() else {
            return Ok(out);
        };
        if let Some(reason) = &choice.finish_reason {
            self.finish_reason = FinishReason::from_wire(reason);
        }
        let Some(delta) = choice.delta else {
            return Ok(out);
        };
        // `reasoning_content ?? reasoning`: an empty reasoning_content still wins.
        if let Some(reasoning) = delta
            .reasoning_content
            .or(delta.reasoning)
            .filter(|text| !text.is_empty())
        {
            out.events.push(StreamEvent::Reasoning(reasoning));
            out.active = true;
        }
        if let Some(text) = delta.content.filter(|text| !text.is_empty()) {
            out.events.push(StreamEvent::Text(text));
            out.active = true;
        }
        for call in delta.tool_calls.into_iter().flatten() {
            let state = match self.tool_calls.entry(call.index) {
                Entry::Vacant(slot) => {
                    let Some(name) = call.function.name else {
                        return Err(LlmError::InvalidResponse(
                            "Expected 'function.name' to be a string.".to_owned(),
                        ));
                    };
                    slot.insert(ToolCallState {
                        call: ToolCall {
                            id: call.id.unwrap_or_else(generate_id),
                            name,
                            arguments: call.function.arguments.unwrap_or_default(), // silent-ok: Option arguments absent in a streamed tool call; empty string is the wire default
                        },
                        finished: false,
                    })
                }
                Entry::Occupied(slot) => {
                    let state = slot.into_mut();
                    if state.finished {
                        // Triage #29 H2: a delta after the call was marked finished is dropped.
                        // The argument text is never logged (it may hold secrets).
                        if let Some(arguments) = call.function.arguments.filter(|a| !a.is_empty()) {
                            tracing::warn!(
                                op = "llm.stream.delta_dropped",
                                call_id = %state.call.id,
                                tool = %state.call.name,
                                bytes = arguments.len(),
                                "llm: tool-call delta after finished call dropped"
                            );
                        }
                        continue;
                    }
                    if let Some(arguments) = &call.function.arguments {
                        state.call.arguments.push_str(arguments);
                    }
                    state
                }
            };
            out.active = true;
            if is_parsable_json(&state.call.arguments) {
                state.finished = true;
                out.events.push(StreamEvent::ToolCall(state.call.clone()));
            }
        }
        Ok(out)
    }

    fn live_usage(&self, raw: &Value) -> Option<LiveUsage> {
        let output = self.call_usage.output?;
        let cache_n = tokens(raw.pointer("/timings/cache_n").and_then(Value::as_f64));
        let input = match (self.call_usage.prompt_n, cache_n) {
            (Some(prompt_n), Some(cache_n)) => Some(prompt_n.saturating_add(cache_n)),
            _ => self.call_usage.input,
        };
        Some(LiveUsage {
            input,
            output,
            cache_hit: self.call_usage.cache_hit,
            cache_write: self.call_usage.cache_write,
            tok_per_s: self.call_usage.tok_per_s,
        })
    }

    /// End of stream: unfinished tool calls (raw arguments, index order), then `Finish`.
    pub(super) fn finish(self) -> Vec<StreamEvent> {
        let mut events: Vec<StreamEvent> = self
            .tool_calls
            .into_values()
            .filter(|state| !state.finished)
            .map(|state| StreamEvent::ToolCall(state.call))
            .collect();
        events.push(StreamEvent::Finish(Finish {
            reason: self.finish_reason,
            usage: self.usage,
            call_usage: self.call_usage.counted(),
            response_id: self.response_id,
        }));
        events
    }
}

/// `doGenerate` body. Invalid JSON or schema is an `Invalid JSON response` API error.
pub(super) fn parse_generation(text: &str, url: &str, status: u16) -> Result<Generation, LlmError> {
    let invalid = || {
        let mut error = ApiCallError::new("Invalid JSON response", url, Some(status));
        error.response_body = Some(text.to_owned());
        LlmError::from(error)
    };
    let rejected = |stage: &str, error: serde_json::Error| {
        tracing::warn!(%url, status, stage, %error, bytes = text.len(), "llm: generate body rejected");
        invalid()
    };
    let raw: Value = serde_json::from_str(text).map_err(|e| rejected("json", e))?;
    let response = GenerateResponse::deserialize(&raw).map_err(|e| rejected("schema", e))?;
    let Some(choice) = response.choices.into_iter().next() else {
        return Err(LlmError::InvalidResponse(
            "response has no choices".to_owned(),
        ));
    };
    let message = choice.message;
    Ok(Generation {
        text: message.content.unwrap_or_default(), // silent-ok: Option content is null on tool-call turns; empty text is normal
        reasoning: message
            .reasoning_content
            .or(message.reasoning)
            .unwrap_or_default(), // silent-ok: Option reasoning absent on most providers; empty is normal
        tool_calls: message
            .tool_calls
            .into_iter()
            .flatten()
            .map(|call| ToolCall {
                id: call.id.unwrap_or_else(generate_id),
                name: call.function.name,
                arguments: call.function.arguments,
            })
            .collect(),
        finish_reason: choice
            .finish_reason
            .as_deref()
            .map_or(FinishReason::Unknown, FinishReason::from_wire),
        usage: response
            .usage
            .as_ref()
            .map(Usage::from_wire)
            .unwrap_or_default(), // silent-ok: Option usage absent on some providers; zero usage is the default
        call_usage: CallUsage::read(&raw).counted(),
        response_id: response.id,
    })
}

/// A JSON number as a token count: finite and non-negative, fraction dropped.
fn tokens(value: Option<f64>) -> Option<u64> {
    value
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map(|value| value as u64)
}

fn is_parsable_json(text: &str) -> bool {
    serde_json::from_str::<IgnoredAny>(text).is_ok()
}

/// AI SDK `generateId`: 16 chars of `[0-9A-Za-z]`.
fn generate_id() -> String {
    const ALPHABET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    static CALLS: AtomicU64 = AtomicU64::new(0);
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    let state = RandomState::new();
    (0..2u8)
        .flat_map(|half| {
            let mut bits = state.hash_one((call, half));
            (0..8).map(move |_| {
                let digit = ALPHABET[(bits % 62) as usize];
                bits /= 62;
                char::from(digit)
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn text_chunk(text: &str) -> String {
        json!({"id": "chatcmpl-1", "object": "chat.completion.chunk", "created": 1, "model": "test-model",
            "choices": [{"index": 0, "delta": {"content": text}, "finish_reason": null}]})
        .to_string()
    }

    fn delta_chunk(delta: Value) -> String {
        json!({"choices": [{"index": 0, "delta": delta, "finish_reason": null}]}).to_string()
    }

    /// Every event of `chunks` plus the flush; panics on a decode error.
    fn decode_all(chunks: &[String]) -> Vec<StreamEvent> {
        let now = Instant::now();
        let mut decoder = Decoder::new("http://x", now);
        let mut events = Vec::new();
        for chunk in chunks {
            events.extend(decoder.decode(chunk, now).expect("chunk decodes").events);
        }
        events.extend(decoder.finish());
        events
    }

    fn finish_of(events: &[StreamEvent]) -> &Finish {
        match events.last() {
            Some(StreamEvent::Finish(finish)) => finish,
            other => panic!("expected a finish, got {other:?}"),
        }
    }

    fn call(id: &str, name: &str, arguments: &str) -> StreamEvent {
        StreamEvent::ToolCall(ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments: arguments.to_owned(),
        })
    }

    #[test]
    fn healthy_stream_yields_text_finish_and_usage() {
        let finish = json!({"id": "chatcmpl-1", "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5}});
        let events = decode_all(&[
            text_chunk("Hello"),
            text_chunk(" world"),
            finish.to_string(),
            "[DONE]".into(),
        ]);
        assert_eq!(
            events[..2],
            [
                StreamEvent::Text("Hello".into()),
                StreamEvent::Text(" world".into())
            ]
        );
        assert_eq!(
            *finish_of(&events),
            Finish {
                reason: FinishReason::Stop,
                usage: Usage {
                    input_tokens: Some(3),
                    output_tokens: Some(2),
                    total_tokens: Some(5),
                    ..Usage::default()
                },
                call_usage: Some(CallUsage {
                    input: Some(3),
                    output: Some(2),
                    ..CallUsage::default()
                }),
                response_id: Some("chatcmpl-1".into()),
            }
        );
    }

    #[test]
    fn stream_cut_mid_answer_has_no_finish_reason_or_usage() {
        let events = decode_all(&[
            text_chunk("The reviewer flagged two "),
            text_chunk("unused React default imports ("),
        ]);
        let info = finish_of(&events).info();
        assert_eq!(info.finish_reason, FinishReason::Unknown);
        assert!(!info.has_usage);
        assert_eq!(finish_of(&events).call_usage, None);
    }

    #[test]
    fn error_chunk_with_empty_choices_ends_the_stream_as_api_error() {
        let chunk = json!({"id": "gen-1", "choices": [], "error": {"code": 502,
            "message": "Policy Violation: this user has been blocked for a previous policy violation.",
            "metadata": {"error_type": "provider_unavailable"}}});
        let mut decoder = Decoder::new("http://x", Instant::now());
        match decoder.decode(&chunk.to_string(), Instant::now()) {
            Err(LlmError::Api(error)) => {
                assert_eq!(
                    error.message,
                    "Policy Violation: this user has been blocked for a previous policy violation."
                );
                assert_eq!(error.status_code, Some(502));
                assert_eq!(error.url, "http://x");
            }
            other => panic!("expected an API error, got {other:?}"),
        }
    }

    #[test]
    fn split_tool_call_is_assembled_once_its_arguments_parse() {
        let first = json!({"tool_calls": [{"index": 0, "id": "call_1", "function": {"name": "read", "arguments": "{\"pa"}}]});
        let second =
            json!({"tool_calls": [{"index": 0, "function": {"arguments": "th\":\"a\"}"}}]});
        let late = json!({"tool_calls": [{"index": 0, "function": {"arguments": "ignored"}}]});
        let finish = json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]});
        let events = decode_all(&[
            delta_chunk(first),
            delta_chunk(second),
            delta_chunk(late),
            finish.to_string(),
        ]);
        assert_eq!(events[0], call("call_1", "read", r#"{"path":"a"}"#));
        assert_eq!(events.len(), 2);
        assert_eq!(finish_of(&events).reason, FinishReason::ToolCalls);
    }

    #[test]
    fn unfinished_tool_calls_flush_raw_in_index_order_with_minted_ids() {
        let calls = json!({"tool_calls": [
            {"index": 2, "id": "call_b", "function": {"name": "write", "arguments": "{\"x\":"}},
            {"index": 0, "function": {"name": "read"}},
        ]});
        let events = decode_all(&[delta_chunk(calls)]);
        let StreamEvent::ToolCall(minted) = &events[0] else {
            panic!("expected a tool call, got {:?}", events[0]);
        };
        assert_eq!(
            (minted.name.as_str(), minted.arguments.as_str()),
            ("read", "")
        );
        assert_eq!(minted.id.len(), 16);
        assert!(
            minted.id.bytes().all(|b| b.is_ascii_alphanumeric()),
            "{}",
            minted.id
        );
        assert_eq!(events[1], call("call_b", "write", r#"{"x":"#));
        assert_ne!(generate_id(), generate_id());
    }

    #[test]
    fn new_tool_call_without_a_name_is_fatal() {
        let mut decoder = Decoder::new("http://x", Instant::now());
        let chunk = delta_chunk(
            json!({"tool_calls": [{"index": 0, "id": "c", "function": {"arguments": "{}"}}]}),
        );
        match decoder.decode(&chunk, Instant::now()) {
            Err(LlmError::InvalidResponse(message)) => {
                assert_eq!(message, "Expected 'function.name' to be a string.");
            }
            other => panic!("expected an invalid response, got {other:?}"),
        }
    }

    #[test]
    fn reasoning_content_wins_even_when_empty() {
        let events = decode_all(&[
            delta_chunk(json!({"reasoning_content": "", "reasoning": "hidden"})),
            delta_chunk(json!({"reasoning": "fallback"})),
            delta_chunk(json!({"reasoning_content": "primary", "reasoning": "other"})),
        ]);
        assert_eq!(
            events[..2],
            [
                StreamEvent::Reasoning("fallback".into()),
                StreamEvent::Reasoning("primary".into())
            ]
        );
        assert_eq!(events.len(), 3);
    }

    #[test]
    fn finish_reasons_map_and_null_keeps_the_last_one() {
        for (wire, reason) in [
            ("stop", FinishReason::Stop),
            ("length", FinishReason::Length),
            ("content_filter", FinishReason::ContentFilter),
            ("function_call", FinishReason::ToolCalls),
            ("tool_calls", FinishReason::ToolCalls),
            ("eos", FinishReason::Unknown),
        ] {
            assert_eq!(FinishReason::from_wire(wire), reason);
        }
        let length = json!({"choices": [{"index": 0, "delta": null, "finish_reason": "length"}]});
        let events = decode_all(&[length.to_string(), text_chunk("x")]);
        assert_eq!(finish_of(&events).reason, FinishReason::Length);
    }

    #[test]
    fn usage_counts_overwrite_while_details_stick() {
        let first = json!({"choices": [], "usage": {"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5,
            "prompt_tokens_details": {"cached_tokens": 2}, "completion_tokens_details": {"reasoning_tokens": 1}}});
        let second = json!({"choices": [], "usage": {"prompt_tokens": 4}});
        let events = decode_all(&[first.to_string(), second.to_string()]);
        assert_eq!(
            finish_of(&events).usage,
            Usage {
                input_tokens: Some(4),
                output_tokens: None,
                total_tokens: None,
                reasoning_tokens: Some(1),
                cached_input_tokens: Some(2),
            }
        );
    }

    #[test]
    fn invalid_chunk_is_reported_and_the_stream_goes_on() {
        let mut decoder = Decoder::new("http://x", Instant::now());
        let bad = delta_chunk(json!({"role": "user", "content": "lost"}));
        let decoded = decoder
            .decode(&bad, Instant::now())
            .expect("validation error is not fatal");
        assert!(decoded.active);
        match decoded.events.as_slice() {
            [StreamEvent::ChunkError(message)] => {
                assert!(
                    message.starts_with("Type validation failed: Value: {"),
                    "{message}"
                );
            }
            other => panic!("expected one chunk error, got {other:?}"),
        }
        let next = decoder
            .decode(&text_chunk("kept"), Instant::now())
            .expect("decodes");
        assert_eq!(next.events, [StreamEvent::Text("kept".into())]);
        assert_eq!(finish_of(&decoder.finish()).reason, FinishReason::Error);
    }

    #[test]
    fn invalid_json_is_fatal_and_done_is_skipped() {
        let mut decoder = Decoder::new("http://x", Instant::now());
        let done = decoder.decode("[DONE]", Instant::now()).expect("done");
        assert!(done.events.is_empty() && !done.active);
        match decoder.decode("{not json", Instant::now()) {
            Err(LlmError::InvalidResponse(message)) => {
                assert!(
                    message.starts_with("JSON parsing failed: Text: {not json.\nError message: "),
                    "{message}"
                );
            }
            other => panic!("expected an invalid response, got {other:?}"),
        }
    }

    #[test]
    fn response_id_comes_from_the_first_chunk_only() {
        let anonymous = json!({"choices": []}).to_string();
        let events = decode_all(&[anonymous, text_chunk("x")]);
        assert_eq!(finish_of(&events).response_id, None);
    }

    #[test]
    fn idle_timer_counts_only_output_chunks() {
        let mut decoder = Decoder::new("http://x", Instant::now());
        let mut active = |chunk: String| {
            decoder
                .decode(&chunk, Instant::now())
                .expect("decodes")
                .active
        };
        assert!(!active(delta_chunk(json!({"role": "assistant"}))));
        assert!(!active(
            json!({"choices": [], "usage": {"prompt_tokens": 1}}).to_string()
        ));
        assert!(!active(
            json!({"choices": [{"index": 0, "finish_reason": "stop"}]}).to_string()
        ));
        assert!(active(delta_chunk(
            json!({"tool_calls": [{"index": 0, "id": "c", "function": {"name": "f"}}]})
        )));
        assert!(active(delta_chunk(
            json!({"tool_calls": [{"index": 0, "function": {}}]})
        )));
        assert!(active(delta_chunk(
            json!({"tool_calls": [{"index": 0, "function": {"arguments": "{}"}}]})
        )));
        assert!(!active(delta_chunk(
            json!({"tool_calls": [{"index": 0, "function": {"arguments": "x"}}]})
        )));
    }

    #[test]
    fn live_usage_ticks_every_five_seconds_once_output_is_counted() {
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let timings = |predicted_n: u64, cache_n: Option<u64>| {
            let mut timings =
                json!({"prompt_n": 10, "predicted_n": predicted_n, "predicted_per_second": 12.34});
            if let Some(cache_n) = cache_n {
                timings["cache_n"] = json!(cache_n);
            }
            json!({"choices": [], "timings": timings}).to_string()
        };
        let mut decoder = Decoder::new("http://x", start);
        let mut live = |chunk: String, now: Instant| {
            let events = decoder.decode(&chunk, now).expect("decodes").events;
            events.into_iter().find_map(|event| match event {
                StreamEvent::LiveUsage(live) => Some(live),
                _ => None,
            })
        };
        assert_eq!(live(timings(1, Some(90)), at(1)), None);
        let first = LiveUsage {
            input: Some(100),
            output: 2,
            cache_hit: None,
            cache_write: None,
            tok_per_s: Some(12.3),
        };
        assert_eq!(live(timings(2, Some(90)), at(5)), Some(first));
        assert_eq!(live(timings(3, Some(90)), at(9)), None);
        let without_cache = LiveUsage {
            input: Some(10),
            output: 4,
            ..first
        };
        assert_eq!(live(timings(4, None), at(10)), Some(without_cache));

        let mut empty = Decoder::new("http://x", start);
        let silent = json!({"choices": []}).to_string();
        assert!(
            empty
                .decode(&silent, at(6))
                .expect("decodes")
                .events
                .is_empty()
        );
        let counted = json!({"choices": [], "timings": {"predicted_n": 1}}).to_string();
        assert!(
            empty
                .decode(&counted, at(10))
                .expect("decodes")
                .events
                .is_empty(),
            "tick reset at 6 s"
        );
    }

    #[test]
    fn call_usage_prefers_openai_counts_and_rounds_rates() {
        let body = json!({
            "usage": {"prompt_tokens": 7, "completion_tokens": 3, "prompt_cache_hit_tokens": 5,
                "prompt_tokens_details": {"cached_tokens": 4, "cache_creation_tokens": 1}},
            "timings": {"prompt_n": 2, "predicted_n": 9, "predicted_per_second": 41.26, "prompt_per_second": 812.04},
        });
        assert_eq!(
            CallUsage::read(&body),
            CallUsage {
                input: Some(7),
                output: Some(3),
                prompt_n: Some(2),
                cache_hit: Some(5),
                cache_write: Some(1),
                tok_per_s: Some(41.3),
                prompt_tok_per_s: Some(812.0),
            }
        );
        let llama = json!({"usage": {"prompt_tokens_details": {"cached_tokens": 4}},
            "timings": {"prompt_n": 2, "predicted_n": 9}});
        let read = CallUsage::read(&llama);
        assert_eq!(
            (read.input, read.output, read.cache_hit),
            (Some(2), Some(9), Some(4))
        );
        assert_eq!(
            CallUsage::read(&json!({"usage": {"prompt_tokens": -1}})).counted(),
            None
        );
    }

    /// Owner 2026-11-21 (job cards showed no cache-write figure on an Anvil turn): the write
    /// counter has exactly one wire source, `prompt_tokens_details.cache_creation_tokens`, which
    /// only the bot's own Anthropic routes send (cc_api / claude_api / chatgpt). A hosted
    /// OpenAI-compatible provider reports the cache *read* counter and nothing else: DeepSeek's
    /// `prompt_cache_miss_tokens` are the fresh part of `prompt_tokens`, billed as ordinary input
    /// (docs/token-usage.md). So `cache_write` is absent here, before any bot code sees it.
    #[test]
    fn a_deepseek_usage_body_reports_no_cache_write() {
        let body = json!({"usage": {"prompt_tokens": 1012, "completion_tokens": 100,
            "total_tokens": 1112, "prompt_cache_hit_tokens": 900,
            "prompt_cache_miss_tokens": 112}});
        let read = CallUsage::read(&body);
        assert_eq!(
            (read.input, read.output, read.cache_hit, read.cache_write),
            (Some(1012), Some(100), Some(900), None)
        );
        // Every cache figure the same body carries when a route does send a write counter.
        let anthropic_route = json!({"usage": {"prompt_tokens": 1012, "completion_tokens": 100,
            "prompt_cache_hit_tokens": 900,
            "prompt_tokens_details": {"cached_tokens": 900, "cache_creation_tokens": 112}}});
        assert_eq!(CallUsage::read(&anthropic_route).cache_write, Some(112));
    }

    #[test]
    fn non_stream_body_parses_like_do_generate() {
        let body = json!({"id": "gen-9", "choices": [{"message": {"role": "assistant", "content": "done",
            "reasoning_content": "thought", "tool_calls": [
                {"id": "call_1", "type": "function", "function": {"name": "read", "arguments": "{}"}},
                {"type": "function", "function": {"name": "list", "arguments": ""}}]},
            "finish_reason": "tool_calls"}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14, "prompt_cache_hit_tokens": 6}});
        let generation = parse_generation(&body.to_string(), "http://x", 200).expect("parses");
        assert_eq!(
            (generation.text.as_str(), generation.reasoning.as_str()),
            ("done", "thought")
        );
        assert_eq!(
            generation.tool_calls[0],
            ToolCall {
                id: "call_1".into(),
                name: "read".into(),
                arguments: "{}".into()
            }
        );
        assert_eq!(generation.tool_calls[1].id.len(), 16);
        assert_eq!(generation.finish_reason, FinishReason::ToolCalls);
        assert_eq!(generation.usage.total_tokens, Some(14));
        assert_eq!(
            generation.call_usage.and_then(|usage| usage.cache_hit),
            Some(6)
        );
        assert_eq!(generation.response_id.as_deref(), Some("gen-9"));
    }

    #[test]
    fn non_stream_body_errors() {
        for text in [
            "not json",
            r#"{"id": "x"}"#,
            r#"{"choices": [{"message": {"role": "tool"}}]}"#,
        ] {
            match parse_generation(text, "http://x", 200) {
                Err(LlmError::Api(error)) => {
                    assert_eq!(error.message, "Invalid JSON response");
                    assert_eq!((error.status_code, error.is_retryable), (Some(200), false));
                    assert_eq!(error.response_body.as_deref(), Some(text));
                }
                other => panic!("{text}: expected an API error, got {other:?}"),
            }
        }
        assert!(matches!(
            parse_generation(r#"{"choices": []}"#, "http://x", 200),
            Err(LlmError::InvalidResponse(_))
        ));
    }
}
