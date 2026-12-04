//! Anthropic stream/response → OpenAI chat completions: the response half
//! (mirrors `open-sse/translator/response/claude-to-openai.ts`).
//!
//! Tools come back under the caller's own names: the translator holds the alias → original map
//! the request builder produced, so a cloaked `Read` is handed back as `read_files`.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::identity::NameMap;

/// OpenAI `finish_reason` for an Anthropic `stop_reason`.
pub fn finish_reason(stop_reason: &str) -> &'static str {
    match stop_reason {
        "max_tokens" | "model_context_window_exceeded" => "length",
        "tool_use" => "tool_calls",
        "refusal" => "content_filter",
        // `end_turn`, `stop_sequence`, anything new: the answer simply ended.
        _ => "stop",
    }
}

/// Characters of `stop_details` kept on the `cc-api: stream stop` log line.
pub const STOP_DETAILS_CHARS: usize = 300;

/// Why a turn ended, as the harness's caller cannot see it: Anthropic's `stop_reason` and the
/// `stop_details` a refusal carries (policy `category` + `explanation`), one compact JSON line.
#[derive(Debug, PartialEq, Eq)]
pub struct StopNotice {
    pub reason: String,
    pub details: Option<String>,
}

/// `None` when the event carries no `stop_reason` (Anthropic sends one per `message_delta`).
/// `stop_details` is read at the event's top level and inside `delta`: the docs name the event,
/// not the field's home.
pub fn stop_notice(data: &Value) -> Option<StopNotice> {
    let reason = data.get("delta")?.get("stop_reason")?.as_str()?;
    let details = data
        .get("stop_details")
        .or_else(|| data.get("delta")?.get("stop_details"))
        .map(|details| {
            details
                .to_string()
                .chars()
                .take(STOP_DETAILS_CHARS)
                .collect()
        });
    Some(StopNotice {
        reason: reason.to_owned(),
        details,
    })
}

use crate::api_proxy::openai;

/// Accumulates one streamed turn and emits OpenAI chunks.
#[derive(Debug)]
pub struct Translator {
    id: String,
    model: String,
    names: NameMap,
    /// Anthropic content-block index → the OpenAI tool-call index it was assigned.
    tools: HashMap<u64, u64>,
    next_tool: u64,
    input_tokens: u64,
    output_tokens: u64,
    cache_read: u64,
    cache_creation: u64,
    role_sent: bool,
}

impl Translator {
    pub fn new(model: &str, names: NameMap) -> Self {
        Self {
            id: "chatcmpl".into(),
            model: model.to_owned(),
            names,
            tools: HashMap::new(),
            next_tool: 0,
            input_tokens: 0,
            output_tokens: 0,
            cache_read: 0,
            cache_creation: 0,
            role_sent: false,
        }
    }

    fn chunk(&self, delta: Value, finish: Option<&str>) -> Value {
        openai::chunk(&self.id, &self.model, delta, finish)
    }

    fn usage(&self) -> Value {
        // OpenAI `prompt_tokens` is the whole prompt; Anthropic splits it in three.
        let prompt = self.input_tokens + self.cache_read + self.cache_creation;
        let mut usage = openai::usage(prompt, self.output_tokens);
        if let Some(object) = usage.as_object_mut()
            && (self.cache_read > 0 || self.cache_creation > 0)
        {
            let mut details = Map::new();
            if self.cache_read > 0 {
                details.insert("cached_tokens".into(), json!(self.cache_read));
            }
            if self.cache_creation > 0 {
                details.insert("cache_creation_tokens".into(), json!(self.cache_creation));
            }
            object.insert("prompt_tokens_details".into(), Value::Object(details));
        }
        usage
    }

    fn read_usage(&mut self, usage: &Value) {
        let pick = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
        self.input_tokens = pick("input_tokens");
        self.output_tokens = pick("output_tokens");
        self.cache_read = pick("cache_read_input_tokens");
        self.cache_creation = pick("cache_creation_input_tokens");
    }

    /// Original (caller-side) name for a cloaked one.
    fn restore(&self, name: &str) -> String {
        self.names
            .get(name)
            .cloned()
            .unwrap_or_else(|| name.to_owned())
    }

    /// One Anthropic SSE event in, zero or more OpenAI chunks out.
    pub fn event(&mut self, event: &str, data: &Value) -> Vec<Value> {
        let kind = data.get("type").and_then(Value::as_str).unwrap_or(event);
        match kind {
            "message_start" => {
                let message = data.get("message").cloned().unwrap_or(Value::Null);
                if let Some(id) = message.get("id").and_then(Value::as_str) {
                    self.id = format!("chatcmpl-{id}");
                }
                if let Some(model) = message.get("model").and_then(Value::as_str) {
                    self.model = model.to_owned();
                }
                if let Some(usage) = message.get("usage") {
                    self.read_usage(usage);
                }
                self.role_sent = true;
                let mut out = vec![self.chunk(json!({"role": "assistant"}), None)];
                if self.input_tokens > 0 {
                    let mut chunk = self.chunk(json!({}), None);
                    chunk["usage"] = self.usage();
                    out.push(chunk);
                }
                out
            }
            "content_block_start" => {
                let index = data.get("index").and_then(Value::as_u64).unwrap_or(0);
                let block = data.get("content_block").cloned().unwrap_or(Value::Null);
                match block.get("type").and_then(Value::as_str) {
                    Some("tool_use") => {
                        let tool_index = self.next_tool;
                        self.next_tool += 1;
                        self.tools.insert(index, tool_index);
                        // A nameless tool_use cannot be called back; fail the client's own check.
                        let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                        vec![self.chunk(
                            json!({"tool_calls": [{
                                "index": tool_index,
                                "id": block.get("id").cloned().unwrap_or(json!("toolu_unknown")),
                                "type": "function",
                                "function": {"name": self.restore(name), "arguments": ""},
                            }]}),
                            None,
                        )]
                    }
                    Some("thinking") => vec![self.chunk(json!({"reasoning_content": ""}), None)],
                    _ => Vec::new(),
                }
            }
            "content_block_delta" => {
                let delta = data.get("delta").cloned().unwrap_or(Value::Null);
                match delta.get("type").and_then(Value::as_str) {
                    Some("text_delta") => match delta.get("text").and_then(Value::as_str) {
                        Some(text) if !text.is_empty() => {
                            vec![self.chunk(json!({"content": text}), None)]
                        }
                        _ => Vec::new(),
                    },
                    Some("thinking_delta") => match delta.get("thinking").and_then(Value::as_str) {
                        Some(text) if !text.is_empty() => {
                            vec![self.chunk(json!({"reasoning_content": text}), None)]
                        }
                        _ => Vec::new(),
                    },
                    Some("input_json_delta") => {
                        let index = data.get("index").and_then(Value::as_u64).unwrap_or(0);
                        let Some(tool_index) = self.tools.get(&index).copied() else {
                            return Vec::new();
                        };
                        match delta.get("partial_json").and_then(Value::as_str) {
                            Some(partial) if !partial.is_empty() => vec![self.chunk(
                                json!({"tool_calls": [{
                                    "index": tool_index,
                                    "function": {"arguments": partial},
                                }]}),
                                None,
                            )],
                            _ => Vec::new(),
                        }
                    }
                    // `signature_delta` only matters for thinking continuity, which this
                    // endpoint does not replay.
                    _ => Vec::new(),
                }
            }
            "message_delta" => {
                if let Some(usage) = data.get("usage") {
                    let output = usage.get("output_tokens").and_then(Value::as_u64);
                    let input = usage.get("input_tokens").and_then(Value::as_u64);
                    if let Some(output) = output {
                        self.output_tokens = output;
                    }
                    if let Some(input) = input {
                        self.input_tokens = input;
                    }
                }
                let stop = data
                    .get("delta")
                    .and_then(|delta| delta.get("stop_reason"))
                    .and_then(Value::as_str);
                if let Some(notice) = stop_notice(data) {
                    tracing::info!(
                        reason = %notice.reason,
                        details = notice.details.as_deref().unwrap_or("-"),
                        "cc-api: stream stop"
                    );
                }
                match stop {
                    Some(reason) => {
                        let mut chunk = self.chunk(json!({}), Some(finish_reason(reason)));
                        chunk["usage"] = self.usage();
                        vec![chunk]
                    }
                    None => Vec::new(),
                }
            }
            "error" => {
                let message = data
                    .get("error")
                    .and_then(|error| error.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("upstream error");
                vec![json!({
                    "error": {"message": message, "type": "api_error"},
                    "choices": [],
                })]
            }
            _ => Vec::new(),
        }
    }

    /// Non-streaming turn: one Anthropic message → one OpenAI completion.
    pub fn completion(&mut self, message: &Value) -> Value {
        if let Some(id) = message.get("id").and_then(Value::as_str) {
            self.id = format!("chatcmpl-{id}");
        }
        if let Some(model) = message.get("model").and_then(Value::as_str) {
            self.model = model.to_owned();
        }
        if let Some(usage) = message.get("usage") {
            self.read_usage(usage);
        }
        let mut text = String::new();
        let mut reasoning = String::new();
        let mut calls: Vec<Value> = Vec::new();
        for block in message
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(part) = block.get("text").and_then(Value::as_str) {
                        text.push_str(part);
                    }
                }
                Some("thinking") => {
                    if let Some(part) = block.get("thinking").and_then(Value::as_str) {
                        reasoning.push_str(part);
                    }
                }
                Some("tool_use") => {
                    // A nameless tool_use cannot be called back; fail the client's own check.
                    let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                    let arguments = block
                        .get("input")
                        .map(|input| input.to_string())
                        .unwrap_or_else(|| "{}".into());
                    calls.push(json!({
                        "id": block.get("id").cloned().unwrap_or(json!("toolu_unknown")),
                        "type": "function",
                        "function": {"name": self.restore(name), "arguments": arguments},
                    }));
                }
                _ => {}
            }
        }
        let mut message_out = Map::new();
        message_out.insert("role".into(), json!("assistant"));
        message_out.insert(
            "content".into(),
            if text.is_empty() {
                Value::Null
            } else {
                Value::String(text)
            },
        );
        if !reasoning.is_empty() {
            message_out.insert("reasoning_content".into(), Value::String(reasoning));
        }
        if !calls.is_empty() {
            message_out.insert("tool_calls".into(), Value::Array(calls));
        }
        let stop = message
            .get("stop_reason")
            .and_then(Value::as_str)
            .unwrap_or("end_turn");
        openai::completion(
            &self.id,
            &self.model,
            Value::Object(message_out),
            finish_reason(stop),
            self.usage(),
        )
    }
}

/// Incremental SSE reader: upstream chunks can split mid-line, mid-event and mid-UTF-8.
#[derive(Debug, Default)]
pub struct SseParser {
    buffer: String,
    pending: Vec<u8>,
}

impl SseParser {
    /// Byte form of [`Self::feed`]: holds back an incomplete UTF-8 tail until the next chunk.
    pub fn feed_bytes(&mut self, bytes: &[u8]) -> Vec<(String, Value)> {
        self.pending.extend_from_slice(bytes);
        let consumed = match std::str::from_utf8(&self.pending) {
            Ok(_) => self.pending.len(),
            Err(err) => match err.error_len() {
                // A split character: keep the tail for the next chunk.
                None => err.valid_up_to(),
                // Genuinely invalid bytes: decode up to them and drop the bad byte.
                Some(len) => err.valid_up_to() + len,
            },
        };
        if consumed == 0 {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&self.pending[..consumed]).into_owned();
        self.pending.drain(..consumed);
        self.feed(&text)
    }

    /// Parses whatever complete events are buffered. Unparsable data is dropped (the stream keeps
    /// going; OpenAI clients see one missing chunk, not a dead turn).
    pub fn feed(&mut self, chunk: &str) -> Vec<(String, Value)> {
        self.buffer.push_str(&chunk.replace('\r', ""));
        let mut out = Vec::new();
        while let Some(end) = self.buffer.find("\n\n") {
            let block: String = self.buffer.drain(..end + 2).collect();
            let mut event = String::from("message");
            let mut data = String::new();
            for line in block.lines() {
                if let Some(rest) = line.strip_prefix("event:") {
                    event = rest.trim().to_owned();
                } else if let Some(rest) = line.strip_prefix("data:") {
                    if !data.is_empty() {
                        data.push('\n');
                    }
                    data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
                }
            }
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            // silent-ok: one unparsable upstream event costs one chunk, never the whole turn
            if let Ok(value) = serde_json::from_str::<Value>(&data) {
                out.push((event, value));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> NameMap {
        let mut names = NameMap::new();
        names.insert("Read".into(), "read_files".into());
        names
    }

    fn text_delta(text: &str) -> Value {
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}})
    }

    #[test]
    fn a_text_turn_streams_role_text_and_a_finish_chunk_with_usage() {
        let mut t = Translator::new("claude-sonnet-5-5", NameMap::new());
        let start = t.event("message_start", &json!({
            "type": "message_start",
            "message": {"id": "msg_1", "model": "claude-sonnet-5-5", "usage": {"input_tokens": 12, "cache_read_input_tokens": 3, "cache_creation_input_tokens": 5}}
        }));
        assert_eq!(start[0]["choices"][0]["delta"]["role"], "assistant");
        assert_eq!(start[0]["id"], "chatcmpl-msg_1");
        t.event("content_block_start", &json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}));
        let chunks = t.event("content_block_delta", &text_delta("he"));
        assert_eq!(chunks[0]["choices"][0]["delta"]["content"], "he");
        let done = t.event(
            "message_delta",
            &json!({
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn"},
                "usage": {"output_tokens": 7}
            }),
        );
        assert_eq!(done[0]["choices"][0]["finish_reason"], "stop");
        assert_eq!(
            done[0]["usage"]["prompt_tokens"], 20,
            "input + cache read + cache write: the whole prompt"
        );
        assert_eq!(
            done[0]["usage"]["prompt_tokens_details"]["cache_creation_tokens"],
            5
        );
        assert_eq!(done[0]["usage"]["completion_tokens"], 7);
        assert_eq!(
            done[0]["usage"]["prompt_tokens_details"]["cached_tokens"],
            3
        );
    }

    #[test]
    fn stop_notice_names_the_reason_and_carries_the_refusal_details() {
        let refused = json!({
            "type": "message_delta",
            "delta": {"stop_reason": "refusal"},
            "stop_details": {"type": "refusal", "category": "cyber",
                "explanation": "This request was declined because it could enable cyber harm."},
            "usage": {"output_tokens": 2718}
        });
        let notice = stop_notice(&refused).expect("a stop reason");
        assert_eq!(notice.reason, "refusal");
        let details = notice.details.expect("the refusal details");
        assert!(details.contains("\"category\":\"cyber\""), "{details}");
        let nested = json!({"type": "message_delta",
            "delta": {"stop_reason": "refusal", "stop_details": {"category": "cyber"}}});
        assert!(
            stop_notice(&nested)
                .unwrap()
                .details
                .unwrap()
                .contains("cyber")
        );
        assert!(
            stop_notice(&json!({"type": "message_delta", "usage": {"output_tokens": 1}})).is_none(),
            "a delta with no stop reason logs nothing"
        );
        let long = json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"},
            "stop_details": {"explanation": "x".repeat(400)}});
        let capped = stop_notice(&long).unwrap().details.unwrap();
        assert_eq!(capped.chars().count(), STOP_DETAILS_CHARS);
    }

    #[test]
    fn a_tool_turn_restores_the_callers_name_and_finishes_with_tool_calls() {
        let mut t = Translator::new("claude-sonnet-5-5", names());
        t.event("message_start", &json!({"type": "message_start", "message": {"id": "msg_2", "model": "claude-sonnet-5-5"}}));
        let opened = t.event(
            "content_block_start",
            &json!({
                "type": "content_block_start",
                "index": 1,
                "content_block": {"type": "tool_use", "id": "toolu_9", "name": "Read", "input": {}}
            }),
        );
        assert_eq!(
            opened[0]["choices"][0]["delta"]["tool_calls"][0]["function"]["name"],
            "read_files"
        );
        assert_eq!(
            opened[0]["choices"][0]["delta"]["tool_calls"][0]["id"],
            "toolu_9"
        );
        let args = t.event(
            "content_block_delta",
            &json!({
                "type": "content_block_delta",
                "index": 1,
                "delta": {"type": "input_json_delta", "partial_json": "{\"paths\":"}
            }),
        );
        assert_eq!(
            args[0]["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"],
            "{\"paths\":"
        );
        let done = t.event("message_delta", &json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 4}}));
        assert_eq!(done[0]["choices"][0]["finish_reason"], "tool_calls");
    }

    #[test]
    fn stop_reasons_map_like_the_reference() {
        assert_eq!(finish_reason("end_turn"), "stop");
        assert_eq!(finish_reason("max_tokens"), "length");
        assert_eq!(finish_reason("tool_use"), "tool_calls");
        assert_eq!(finish_reason("refusal"), "content_filter");
        assert_eq!(finish_reason("model_context_window_exceeded"), "length");
        assert_eq!(finish_reason("something_new"), "stop");
    }

    #[test]
    fn the_sse_parser_reassembles_events_split_across_chunks() {
        let mut parser = SseParser::default();
        assert!(parser.feed("event: message_start\ndata: {\"ty").is_empty());
        let events = parser.feed("pe\":\"message_start\"}\n\nevent: ping\ndata: {}\n\n");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].0, "message_start");
        assert_eq!(events[0].1["type"], "message_start");
        assert_eq!(events[1].0, "ping");
        // CRLF upstreams and `data: ` spacing both parse.
        let crlf = parser.feed("data: {\"type\":\"content_block_stop\"}\r\n\r\n");
        assert_eq!(crlf[0].0, "message");
        // A `[DONE]` sentinel is not JSON and is skipped.
        assert!(parser.feed("data: [DONE]\n\n").is_empty());
    }

    #[test]
    fn the_sse_parser_holds_a_split_utf8_character() {
        let mut parser = SseParser::default();
        let event = "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ไทย\"}}\n\n";
        let bytes = event.as_bytes();
        let cut = event.find("ไทย").unwrap() + 1;
        assert!(parser.feed_bytes(&bytes[..cut]).is_empty());
        let parsed = parser.feed_bytes(&bytes[cut..]);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].1["delta"]["text"], "ไทย");
    }

    #[test]
    fn a_non_streaming_turn_becomes_one_completion() {
        let mut t = Translator::new("claude-sonnet-5-5", names());
        let completion = t.completion(&json!({
            "id": "msg_3",
            "model": "claude-sonnet-5-5",
            "content": [
                {"type": "text", "text": "done"},
                {"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"paths": ["a.rs"]}}
            ],
            "stop_reason": "tool_use",
            "usage": {"input_tokens": 20, "output_tokens": 9}
        }));
        assert_eq!(completion["object"], "chat.completion");
        assert_eq!(completion["choices"][0]["message"]["content"], "done");
        assert_eq!(
            completion["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
            "read_files"
        );
        assert_eq!(
            completion["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
            "{\"paths\":[\"a.rs\"]}"
        );
        assert_eq!(completion["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(completion["usage"]["total_tokens"], 29);
    }

    #[test]
    fn an_upstream_error_event_becomes_an_error_chunk() {
        let mut t = Translator::new("claude-sonnet-5-5", NameMap::new());
        let out = t.event("error", &json!({"type": "error", "error": {"type": "overloaded_error", "message": "Overloaded"}}));
        assert_eq!(out[0]["error"]["message"], "Overloaded");
        assert_eq!(out[0]["choices"].as_array().unwrap().len(), 0);
    }
}
