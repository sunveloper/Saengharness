//! Codex Responses SSE (`response.*` events, measured 2026-11-19) → OpenAI chat-completion chunks,
//! and a finished `response` object → one OpenAI completion (a one-shot caller).
//!
//! Events read: `response.created` (id, model), `response.output_text.delta`,
//! `response.reasoning_summary_text.delta` / `response.reasoning_text.delta` (reasoning; the raw
//! reasoning is encrypted and never streamed), `response.output_item.added` of a `function_call`
//! (a tool call opens), `response.function_call_arguments.delta`, `response.completed` /
//! `response.incomplete` (usage + finish), `response.failed` / `error` (an error chunk).
//! Everything else (`in_progress`, `content_part.*`, `metadata`, `*.done`) yields nothing: the
//! route turns that into a keepalive.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use crate::api_proxy::openai;

/// The OpenAI `usage` of a Responses `usage` object (`input_tokens` already holds the cached
/// part, as OpenAI's `prompt_tokens` does).
pub fn usage_of(usage: &Value) -> Value {
    let pick = |pointer: &str| usage.pointer(pointer).and_then(Value::as_u64).unwrap_or(0);
    let (input, output) = (pick("/input_tokens"), pick("/output_tokens"));
    let mut out = openai::usage(input, output);
    let cached = pick("/input_tokens_details/cached_tokens");
    let written = pick("/input_tokens_details/cache_write_tokens");
    if cached > 0 || written > 0 {
        let mut details = Map::new();
        if cached > 0 {
            details.insert("cached_tokens".into(), json!(cached));
        }
        if written > 0 {
            // The key the bot bills as a cache write (`CallUsage::read`): upstream spells it
            // `cache_write_tokens` and splits it by TTL, which the bot has no bucket for.
            details.insert("cache_creation_tokens".into(), json!(written));
            let ttl_30m = pick("/input_tokens_details/cache_write_tokens_details/ttl_30m_tokens");
            let ttl_12h = pick("/input_tokens_details/cache_write_tokens_details/ttl_12h_tokens");
            if ttl_30m > 0 {
                details.insert("cache_write_ttl_30m_tokens".into(), json!(ttl_30m));
            }
            if ttl_12h > 0 {
                details.insert("cache_write_ttl_12h_tokens".into(), json!(ttl_12h));
            }
            tracing::info!(
                op = "chatgpt_api.cache_write",
                written,
                ttl_30m,
                ttl_12h,
                "chatgpt-api: upstream wrote prompt cache"
            );
        }
        out["prompt_tokens_details"] = Value::Object(details);
    }
    let reasoning = pick("/output_tokens_details/reasoning_tokens");
    if reasoning > 0 {
        out["completion_tokens_details"] = json!({"reasoning_tokens": reasoning});
    }
    out
}

/// The OpenAI `finish_reason` of a finished `response`: `length` when it stopped on the output
/// cap, `tool_calls` when it called a tool, else `stop`.
fn finish_of(response: &Value, called: bool) -> &'static str {
    let reason = response
        .pointer("/incomplete_details/reason")
        .and_then(Value::as_str);
    match reason {
        Some("max_output_tokens") => "length",
        Some("content_filter") => "content_filter",
        _ if called => "tool_calls",
        _ => "stop",
    }
}

/// The upstream error text of a `response.failed` / `error` event.
fn error_text(data: &Value) -> String {
    data.pointer("/response/error/message")
        .or_else(|| data.pointer("/error/message"))
        .or_else(|| data.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("upstream error")
        .to_owned()
}

/// Extracts a replayable `reasoning` item (only when `encrypted_content` is non-empty).
pub fn clean_reasoning_item(item: &Value) -> Option<Value> {
    if item.get("type").and_then(Value::as_str) != Some("reasoning") {
        return None;
    }
    let encrypted = item
        .get("encrypted_content")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    let mut out = Map::new();
    out.insert("type".into(), json!("reasoning"));
    if let Some(id) = item
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        out.insert("id".into(), json!(id));
    }
    let summary = item
        .get("summary")
        .and_then(Value::as_array)
        .cloned()
        // silent-ok: Option, missing summary replays as empty array
        .unwrap_or_default();
    out.insert("summary".into(), Value::Array(summary));
    out.insert("encrypted_content".into(), json!(encrypted));
    Some(Value::Object(out))
}

fn canonical_function_call(item: &Value) -> Option<(String, Value)> {
    if item.get("type").and_then(Value::as_str) != Some("function_call") {
        return None;
    }
    let call_id = item
        .get("call_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?
        .to_owned();
    let val = json!({
        "type": "function_call",
        "call_id": call_id,
        "name": item.get("name").cloned().unwrap_or(json!("")),
        "arguments": item.get("arguments").and_then(Value::as_str).unwrap_or("{}"),
    });
    Some((call_id, val))
}

fn message_output_text(item: &Value) -> String {
    item.get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect()
}

/// Accumulates one streamed turn and emits OpenAI chunks.
#[derive(Debug)]
pub struct Translator {
    id: String,
    /// Raw upstream `response.id` (without `chatcmpl-`), used by WebSocket `previous_response_id`.
    response_id: Option<String>,
    model: String,
    /// Upstream `item_id` → the OpenAI tool-call index it was assigned.
    tools: HashMap<String, u64>,
    next_tool: u64,
    /// Encrypted reasoning items seen since the last `function_call`.
    pending_reasoning: Vec<Value>,
    /// Pairs `(call_id, reasoning_items)` ready to cache for replay.
    captured_reasoning: Vec<(String, Vec<Value>)>,
    /// Canonical text and function calls accumulated from `output_item.done` / `response.output`.
    done_text: String,
    done_calls: Vec<(String, Value)>,
    /// Copy of captured reasoning keyed by `call_id` for `canonical_output_items`.
    reasoning_by_call: HashMap<String, Vec<Value>>,
}

impl Translator {
    pub fn new(model: &str) -> Self {
        Self {
            id: "chatcmpl".into(),
            response_id: None,
            model: model.to_owned(),
            tools: HashMap::new(),
            next_tool: 0,
            pending_reasoning: Vec::new(),
            captured_reasoning: Vec::new(),
            done_text: String::new(),
            done_calls: Vec::new(),
            reasoning_by_call: HashMap::new(),
        }
    }

    pub fn response_id(&self) -> Option<&str> {
        self.response_id.as_deref()
    }

    /// Drains newly paired `(call_id, reasoning_items)` entries for persistence in the proxy cache.
    pub fn take_captured_reasoning(&mut self) -> Vec<(String, Vec<Value>)> {
        std::mem::take(&mut self.captured_reasoning)
    }

    /// Reconstructs the assistant output items in the exact shape [`super::request::build_with_reasoning`]
    /// will replay on the next step (used by WebSocket incremental prefix matching).
    pub fn canonical_output_items(&self) -> Vec<Value> {
        let mut out = Vec::new();
        let mut first_emitted = false;
        if !self.done_text.is_empty() {
            if let Some((first_id, _)) = self.done_calls.first()
                && let Some(items) = self.reasoning_by_call.get(first_id)
            {
                out.extend(items.iter().cloned());
                first_emitted = true;
            }
            out.push(json!({
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": self.done_text}],
            }));
        }
        for (idx, (call_id, call_val)) in self.done_calls.iter().enumerate() {
            if !(idx == 0 && first_emitted)
                && let Some(items) = self.reasoning_by_call.get(call_id)
            {
                out.extend(items.iter().cloned());
            }
            out.push(call_val.clone());
        }
        out
    }

    fn record_output_item(&mut self, item: &Value) {
        if let Some(reasoning) = clean_reasoning_item(item) {
            self.pending_reasoning.push(reasoning);
            return;
        }
        if let Some((call_id, call_val)) = canonical_function_call(item) {
            if !self.pending_reasoning.is_empty() {
                let items = std::mem::take(&mut self.pending_reasoning);
                self.reasoning_by_call
                    .entry(call_id.clone())
                    .or_insert_with(|| items.clone());
                self.captured_reasoning.push((call_id.clone(), items));
            }
            if !self.done_calls.iter().any(|(id, _)| id == &call_id) {
                self.done_calls.push((call_id, call_val));
            }
            return;
        }
        if item.get("type").and_then(Value::as_str) == Some("message") {
            let text = message_output_text(item);
            if !text.is_empty() {
                self.done_text.push_str(&text);
            }
        }
    }

    fn harvest_response_output(&mut self, response: &Value) {
        self.adopt(response);
        let Some(items) = response.get("output").and_then(Value::as_array) else {
            return;
        };
        let had_text = !self.done_text.is_empty();
        let mut pending: Vec<Value> = Vec::new();
        for item in items {
            if let Some(reasoning) = clean_reasoning_item(item) {
                pending.push(reasoning);
            } else if let Some((call_id, call_val)) = canonical_function_call(item) {
                if !pending.is_empty() && !self.reasoning_by_call.contains_key(&call_id) {
                    let taken = std::mem::take(&mut pending);
                    self.reasoning_by_call
                        .insert(call_id.clone(), taken.clone());
                    self.captured_reasoning.push((call_id.clone(), taken));
                } else {
                    pending.clear();
                }
                if !self.done_calls.iter().any(|(id, _)| id == &call_id) {
                    self.done_calls.push((call_id, call_val));
                }
            } else if !had_text && item.get("type").and_then(Value::as_str) == Some("message") {
                self.done_text.push_str(&message_output_text(item));
            }
        }
    }

    fn chunk(&self, delta: Value, finish: Option<&str>) -> Value {
        openai::chunk(&self.id, &self.model, delta, finish)
    }

    fn adopt(&mut self, response: &Value) {
        if let Some(id) = response
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        {
            self.response_id = Some(id.to_owned());
            self.id = format!("chatcmpl-{id}");
        }
        if let Some(model) = response.get("model").and_then(Value::as_str) {
            self.model = model.to_owned();
        }
    }

    /// One upstream event in, zero or more OpenAI chunks out.
    pub fn event(&mut self, event: &str, data: &Value) -> Vec<Value> {
        let kind = data.get("type").and_then(Value::as_str).unwrap_or(event);
        let text = |key: &str| {
            data.get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
        };
        match kind {
            "response.created" => {
                self.adopt(data.get("response").unwrap_or(&Value::Null));
                vec![self.chunk(json!({"role": "assistant", "content": ""}), None)]
            }
            "response.output_text.delta" => text("delta")
                .map(|delta| vec![self.chunk(json!({"content": delta}), None)])
                // silent-ok: a delta event without text has nothing to forward
                .unwrap_or_default(),
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                text("delta")
                    .map(|delta| vec![self.chunk(json!({"reasoning_content": delta}), None)])
                    // silent-ok: a delta event without text has nothing to forward
                    .unwrap_or_default()
            }
            "response.output_item.added" => {
                let item = data.get("item").unwrap_or(&Value::Null);
                if item.get("type").and_then(Value::as_str) != Some("function_call") {
                    return Vec::new();
                }
                let index = self.next_tool;
                self.next_tool += 1;
                // silent-ok: Option, not an error: an item without an id keys as ""
                let item_id = item.get("id").and_then(Value::as_str).unwrap_or_default();
                self.tools.insert(item_id.to_owned(), index);
                let mut call = json!({
                    "index": index,
                    "id": item.get("call_id").cloned().unwrap_or(json!("call_unknown")),
                    "type": "function",
                    "function": {"name": item.get("name").cloned().unwrap_or(json!("")), "arguments": ""},
                });
                // A call that arrives whole (no argument deltas) carries its arguments here.
                if let Some(arguments) = item
                    .get("arguments")
                    .and_then(Value::as_str)
                    .filter(|a| !a.is_empty())
                {
                    call["function"]["arguments"] = json!(arguments);
                }
                vec![self.chunk(json!({"tool_calls": [call]}), None)]
            }
            "response.function_call_arguments.delta" => {
                let item_id = data.get("item_id").and_then(Value::as_str).unwrap_or("");
                match (self.tools.get(item_id).copied(), text("delta")) {
                    (Some(index), Some(delta)) => vec![self.chunk(
                        json!({"tool_calls": [{"index": index, "function": {"arguments": delta}}]}),
                        None,
                    )],
                    _ => Vec::new(),
                }
            }
            "response.output_item.done" => {
                if let Some(item) = data.get("item") {
                    self.record_output_item(item);
                }
                Vec::new()
            }
            "response.completed" | "response.incomplete" => {
                let response = data.get("response").unwrap_or(&Value::Null);
                self.harvest_response_output(response);
                let finish = finish_of(response, self.next_tool > 0);
                let mut chunk = self.chunk(json!({}), Some(finish));
                chunk["usage"] = usage_of(response.get("usage").unwrap_or(&Value::Null));
                vec![chunk]
            }
            "response.failed" | "error" => vec![json!({
                "error": {"message": error_text(data), "type": "api_error"},
                "choices": [],
            })],
            _ => Vec::new(),
        }
    }

    /// A finished `response` object → one OpenAI completion.
    pub fn completion(&mut self, response: &Value) -> Value {
        self.harvest_response_output(response);
        let (mut text, mut reasoning, mut calls) = (String::new(), String::new(), Vec::new());
        for item in response
            .get("output")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let parts = |key: &str| {
                item.get(key)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|part| part.get("text").and_then(Value::as_str))
                    .collect::<String>()
            };
            match item.get("type").and_then(Value::as_str) {
                Some("message") => text.push_str(&parts("content")),
                Some("reasoning") => reasoning.push_str(&parts("summary")),
                Some("function_call") => calls.push(json!({
                    "id": item.get("call_id").cloned().unwrap_or(json!("call_unknown")),
                    "type": "function",
                    "function": {
                        "name": item.get("name").cloned().unwrap_or(json!("")),
                        "arguments": item.get("arguments").cloned().unwrap_or(json!("{}")),
                    },
                })),
                _ => {}
            }
        }
        let mut message = Map::new();
        message.insert("role".into(), json!("assistant"));
        message.insert(
            "content".into(),
            if text.is_empty() {
                Value::Null
            } else {
                json!(text)
            },
        );
        if !reasoning.is_empty() {
            message.insert("reasoning_content".into(), json!(reasoning));
        }
        let finish = finish_of(response, !calls.is_empty());
        if !calls.is_empty() {
            message.insert("tool_calls".into(), Value::Array(calls));
        }
        openai::completion(
            &self.id,
            &self.model,
            Value::Object(message),
            finish,
            usage_of(response.get("usage").unwrap_or(&Value::Null)),
        )
    }
}

/// The end of a one-shot turn: the `response` of `response.completed` / `response.incomplete`
/// (`Ok`), or the error text of `response.failed` / `error` (`Err`); `None` = not an end event.
pub fn finished(event: &str, data: &Value) -> Option<Result<Value, String>> {
    match data.get("type").and_then(Value::as_str).unwrap_or(event) {
        "response.completed" | "response.incomplete" => {
            Some(Ok(data.get("response").cloned().unwrap_or(Value::Null)))
        }
        "response.failed" | "error" => Some(Err(error_text(data))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delta(chunk: &Value) -> &Value {
        &chunk["choices"][0]["delta"]
    }

    fn completed(output: Value, extra: Value) -> Value {
        let mut response = json!({
            "id": "resp_1", "model": "gpt-6.2-sol", "status": "completed", "output": output,
            "usage": {"input_tokens": 142, "input_tokens_details": {"cached_tokens": 100},
                      "output_tokens": 6, "output_tokens_details": {"reasoning_tokens": 4}}
        });
        if let (Some(response), Some(extra)) = (response.as_object_mut(), extra.as_object()) {
            response.extend(extra.clone());
        }
        response
    }

    #[test]
    fn a_text_turn_streams_role_text_reasoning_and_a_finish_with_usage() {
        let mut t = Translator::new("gpt-6-sol");
        let created = t.event(
            "response.created",
            &json!({"type": "response.created", "response": {"id": "resp_1", "model": "gpt-6.2-sol"}}),
        );
        assert_eq!(delta(&created[0])["role"], "assistant");
        assert_eq!(created[0]["id"], "chatcmpl-resp_1");
        assert_eq!(created[0]["model"], "gpt-6.2-sol");
        let think = t.event(
            "",
            &json!({"type": "response.reasoning_summary_text.delta", "delta": "hm"}),
        );
        assert_eq!(delta(&think[0])["reasoning_content"], "hm");
        let text = t.event(
            "",
            &json!({"type": "response.output_text.delta", "delta": "Pong"}),
        );
        assert_eq!(delta(&text[0])["content"], "Pong");
        assert!(
            t.event(
                "",
                &json!({"type": "response.output_text.delta", "delta": ""})
            )
            .is_empty()
        );
        assert!(
            t.event("", &json!({"type": "response.metadata"}))
                .is_empty()
        );
        let done = t.event(
            "",
            &json!({"type": "response.completed", "response": completed(json!([]), json!({}))}),
        );
        assert_eq!(done[0]["choices"][0]["finish_reason"], "stop");
        assert_eq!(
            done[0]["usage"],
            json!({"prompt_tokens": 142, "completion_tokens": 6, "total_tokens": 148,
                   "prompt_tokens_details": {"cached_tokens": 100},
                   "completion_tokens_details": {"reasoning_tokens": 4}})
        );
    }

    #[test]
    fn a_tool_call_streams_its_id_name_and_arguments_and_finishes_with_tool_calls() {
        let mut t = Translator::new("gpt-5.6-luna");
        let open = t.event(
            "",
            &json!({"type": "response.output_item.added", "item": {"type": "function_call",
                "id": "fc_1", "call_id": "call_9", "name": "echo", "arguments": ""}}),
        );
        assert_eq!(
            delta(&open[0])["tool_calls"][0],
            json!({"index": 0, "id": "call_9", "type": "function", "function": {"name": "echo", "arguments": ""}})
        );
        let args = t.event(
            "",
            &json!({"type": "response.function_call_arguments.delta", "item_id": "fc_1", "delta": "{\"x\""}),
        );
        assert_eq!(
            delta(&args[0])["tool_calls"][0],
            json!({"index": 0, "function": {"arguments": "{\"x\""}})
        );
        assert!(
            t.event("", &json!({"type": "response.function_call_arguments.delta", "item_id": "fc_?", "delta": "x"}))
                .is_empty(),
            "an unknown item"
        );
        let whole = t.event(
            "",
            &json!({"type": "response.output_item.added", "item": {"type": "function_call",
                "id": "fc_2", "call_id": "call_10", "name": "ls", "arguments": "{}"}}),
        );
        assert_eq!(delta(&whole[0])["tool_calls"][0]["index"], 1);
        assert_eq!(
            delta(&whole[0])["tool_calls"][0]["function"]["arguments"],
            "{}"
        );
        assert!(
            t.event(
                "",
                &json!({"type": "response.output_item.added", "item": {"type": "reasoning"}})
            )
            .is_empty()
        );
        let done = t.event("", &json!({"type": "response.completed", "response": {}}));
        assert_eq!(done[0]["choices"][0]["finish_reason"], "tool_calls");
    }

    #[test]
    fn a_cut_or_failed_turn_finishes_with_length_or_an_error_chunk() {
        let mut t = Translator::new("m");
        let cut = t.event(
            "",
            &json!({"type": "response.incomplete", "response": {"incomplete_details": {"reason": "max_output_tokens"}}}),
        );
        assert_eq!(cut[0]["choices"][0]["finish_reason"], "length");
        let failed = t.event(
            "",
            &json!({"type": "response.failed", "response": {"error": {"message": "quota"}}}),
        );
        assert_eq!(failed[0]["error"]["message"], "quota");
        let error = t.event("error", &json!({"message": "boom"}));
        assert_eq!(error[0]["error"]["message"], "boom");
        assert_eq!(
            finished("", &json!({"type": "error"})),
            Some(Err("upstream error".to_string()))
        );
        assert_eq!(finished("", &json!({"type": "response.in_progress"})), None);
        assert_eq!(
            finish_of(
                &json!({"incomplete_details": {"reason": "content_filter"}}),
                false
            ),
            "content_filter"
        );
    }

    #[test]
    fn a_finished_response_becomes_one_completion() {
        let response = completed(
            json!([
                {"type": "reasoning", "summary": [{"type": "summary_text", "text": "thought"}], "encrypted_content": "x"},
                {"type": "message", "content": [{"type": "output_text", "text": "Pong"}]},
                {"type": "function_call", "call_id": "call_1", "name": "echo", "arguments": "{\"x\":1}"}
            ]),
            json!({}),
        );
        let event = json!({"type": "response.completed", "response": response});
        let Some(Ok(done)) = finished("", &event) else {
            panic!("an end event");
        };
        let out = Translator::new("asked").completion(&done);
        assert_eq!(out["id"], "chatcmpl-resp_1");
        assert_eq!(out["model"], "gpt-6.2-sol");
        let choice = &out["choices"][0];
        assert_eq!(choice["finish_reason"], "tool_calls");
        assert_eq!(choice["message"]["content"], "Pong");
        assert_eq!(choice["message"]["reasoning_content"], "thought");
        assert_eq!(
            choice["message"]["tool_calls"][0],
            json!({"id": "call_1", "type": "function", "function": {"name": "echo", "arguments": "{\"x\":1}"}})
        );
        assert_eq!(out["usage"]["total_tokens"], 148);
        let empty = Translator::new("m").completion(&json!({}));
        assert_eq!(empty["choices"][0]["message"]["content"], Value::Null);
        assert_eq!(empty["choices"][0]["finish_reason"], "stop");
        assert_eq!(empty["usage"]["prompt_tokens"], 0);
    }

    #[test]
    fn usage_forwards_the_cache_write_and_its_ttl_split() {
        let usage = usage_of(&json!({
            "input_tokens": 200, "output_tokens": 9,
            "input_tokens_details": {
                "cached_tokens": 128, "cache_write_tokens": 64,
                "cache_write_tokens_details": {"ttl_30m_tokens": 40, "ttl_12h_tokens": 24}
            },
            "output_tokens_details": {"reasoning_tokens": 3}
        }));
        assert_eq!(usage["prompt_tokens"], 200);
        assert_eq!(usage["completion_tokens"], 9);
        assert_eq!(usage["prompt_tokens_details"]["cached_tokens"], 128);
        assert_eq!(usage["prompt_tokens_details"]["cache_creation_tokens"], 64);
        assert_eq!(
            usage["prompt_tokens_details"]["cache_write_ttl_30m_tokens"],
            40
        );
        assert_eq!(
            usage["prompt_tokens_details"]["cache_write_ttl_12h_tokens"],
            24
        );
        assert_eq!(usage["completion_tokens_details"]["reasoning_tokens"], 3);
    }

    #[test]
    fn usage_without_cache_numbers_carries_no_details_and_no_write_key() {
        let plain = usage_of(&json!({"input_tokens": 12, "output_tokens": 1}));
        assert!(plain.get("prompt_tokens_details").is_none());
        let zero = usage_of(&json!({
            "input_tokens": 12, "output_tokens": 1,
            "input_tokens_details": {"cached_tokens": 0, "cache_write_tokens": 0}
        }));
        assert!(zero.get("prompt_tokens_details").is_none());
        let read_only = usage_of(&json!({
            "input_tokens": 12, "output_tokens": 1,
            "input_tokens_details": {"cached_tokens": 8, "cache_write_tokens": 0}
        }));
        assert_eq!(read_only["prompt_tokens_details"]["cached_tokens"], 8);
        assert!(
            read_only["prompt_tokens_details"]
                .get("cache_creation_tokens")
                .is_none()
        );
    }

    #[test]
    fn translator_captures_encrypted_reasoning_paired_with_function_calls() {
        let mut t = Translator::new("gpt-6.2-sol");
        t.event(
            "",
            &json!({"type": "response.created", "response": {"id": "resp_42", "model": "gpt-6.2-sol"}}),
        );
        t.event(
            "",
            &json!({"type": "response.output_item.done", "item": {
                "type": "reasoning", "id": "rs_1", "summary": [{"type": "summary_text", "text": "s"}],
                "content": null, "encrypted_content": "ENC1"
            }}),
        );
        t.event(
            "",
            &json!({"type": "response.output_item.done", "item": {
                "type": "function_call", "call_id": "call_1", "name": "read", "arguments": "{\"a\":1}"
            }}),
        );
        assert_eq!(t.response_id(), Some("resp_42"));
        let captured = t.take_captured_reasoning();
        assert_eq!(captured.len(), 1);
        assert_eq!(captured[0].0, "call_1");
        assert_eq!(
            captured[0].1,
            vec![json!({
                "type": "reasoning", "id": "rs_1",
                "summary": [{"type": "summary_text", "text": "s"}],
                "encrypted_content": "ENC1"
            })]
        );
        assert_eq!(
            t.canonical_output_items(),
            vec![
                json!({"type": "reasoning", "id": "rs_1", "summary": [{"type": "summary_text", "text": "s"}], "encrypted_content": "ENC1"}),
                json!({"type": "function_call", "call_id": "call_1", "name": "read", "arguments": "{\"a\":1}"}),
            ]
        );
    }
}
