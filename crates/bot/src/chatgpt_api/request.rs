//! OpenAI chat-completions body (what the harness sends) → the Codex Responses body
//! (`POST https://chatgpt.com/backend-api/codex/responses` and `wss://.../codex/responses`).
//!
//! Upstream rules (probed live, and the reference client's `codex.ts` executor): `stream` must be
//! `true` on HTTP (a one-shot caller is answered from the collected stream; WS `response.create`
//! omits `stream`), `store` must be `false`, `instructions` must be non-empty and hold every
//! system message (a `system` item in `input` is refused), tools are `{type: function, name,
//! description, parameters}` flat, the effort goes in `reasoning.effort`, and `max_tokens` /
//! `temperature` / sampling keys are not accepted. When `reasoning` is enabled, `include` carries
//! `["reasoning.encrypted_content"]` and cached encrypted reasoning items are replayed right
//! before their `function_call` items.

use serde_json::{Map, Value, json};

/// `instructions` when the caller sent no system message (upstream refuses an empty one).
pub const DEFAULT_INSTRUCTIONS: &str = "You are a helpful assistant.";

/// What [`build`] hands the route.
#[derive(Debug)]
pub struct Prepared {
    /// Serialized HTTP POST body (carries `"stream": true`).
    pub body: Vec<u8>,
    /// Responses payload object without `"stream"` (reused by the WebSocket transport).
    pub payload: Map<String, Value>,
    pub model: String,
    /// The caller asked for SSE (`stream: true`); upstream always streams.
    pub stream: bool,
    /// The effort sent upstream, after [`super::clamp_effort`].
    pub effort: Option<String>,
    /// Whether the last non-system message has `role == "user"` (fallback turn boundary when the
    /// caller sent no `x-saengharness-turn` header).
    pub last_is_user: bool,
}

/// A message `content` (string, or an array of `{type: text|image_url}` parts) as plain text.
fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// A user `content` as Responses input parts (`input_text`, `input_image`).
fn user_parts(content: &Value) -> Vec<Value> {
    let Value::Array(parts) = content else {
        return vec![json!({"type": "input_text", "text": text_of(content)})];
    };
    parts
        .iter()
        .filter_map(|part| match part.get("type").and_then(Value::as_str) {
            Some("image_url") => {
                let url = part
                    .pointer("/image_url/url")
                    .or_else(|| part.get("image_url"))
                    .and_then(Value::as_str)?;
                Some(json!({"type": "input_image", "image_url": url}))
            }
            _ => part
                .get("text")
                .and_then(Value::as_str)
                .map(|text| json!({"type": "input_text", "text": text})),
        })
        .collect()
}

/// `messages` → (`instructions`, `input` items, `last_is_user`).
fn convert_messages(
    messages: &[Value],
    reasoning_for: &dyn Fn(&str) -> Option<Vec<Value>>,
) -> (String, Vec<Value>, bool) {
    let mut system: Vec<String> = Vec::new();
    let mut input: Vec<Value> = Vec::new();
    let mut last_is_user = false;
    for message in messages {
        let content = message.get("content").unwrap_or(&Value::Null);
        match message.get("role").and_then(Value::as_str) {
            Some("system" | "developer") => {
                let text = text_of(content);
                if !text.trim().is_empty() {
                    system.push(text);
                }
            }
            Some("user") => {
                last_is_user = true;
                input.push(json!({
                    "type": "message",
                    "role": "user",
                    "content": user_parts(content),
                }));
            }
            Some("assistant") => {
                last_is_user = false;
                let text = text_of(content);
                let calls: &[Value] = message
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .map_or(&[][..], Vec::as_slice);
                let mut first_reasoning_emitted = false;
                if !text.is_empty() {
                    if let Some(first_id) = calls
                        .first()
                        .and_then(|c| c.get("id"))
                        .and_then(Value::as_str)
                        && let Some(items) = reasoning_for(first_id)
                    {
                        input.extend(items);
                        first_reasoning_emitted = true;
                    }
                    input.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": [{"type": "output_text", "text": text}],
                    }));
                }
                for (idx, call) in calls.iter().enumerate() {
                    let call_id = call.get("id").and_then(Value::as_str).unwrap_or("");
                    if !(idx == 0 && first_reasoning_emitted)
                        && !call_id.is_empty()
                        && let Some(items) = reasoning_for(call_id)
                    {
                        input.extend(items);
                    }
                    input.push(json!({
                        "type": "function_call",
                        "call_id": call.get("id").cloned().unwrap_or(json!("")),
                        "name": call.pointer("/function/name").cloned().unwrap_or(json!("")),
                        "arguments": call
                            .pointer("/function/arguments")
                            .and_then(Value::as_str)
                            .unwrap_or("{}"),
                    }));
                }
            }
            Some("tool") => {
                last_is_user = false;
                input.push(json!({
                    "type": "function_call_output",
                    "call_id": message.get("tool_call_id").cloned().unwrap_or(json!("")),
                    "output": text_of(content),
                }));
            }
            // An unknown role carries nothing upstream can take.
            _ => {}
        }
    }
    let instructions = if system.is_empty() {
        DEFAULT_INSTRUCTIONS.to_owned()
    } else {
        system.join("\n\n")
    };
    (instructions, input, last_is_user)
}

/// OpenAI `tools` → Responses function tools (nameless ones dropped: upstream refuses them).
fn convert_tools(tools: &[Value]) -> Vec<Value> {
    tools
        .iter()
        .filter_map(|tool| {
            let function = tool.get("function").unwrap_or(tool);
            let name = function.get("name").and_then(Value::as_str)?.trim();
            if name.is_empty() {
                return None;
            }
            let mut out = Map::new();
            out.insert("type".into(), json!("function"));
            out.insert("name".into(), json!(name));
            if let Some(description) = function.get("description") {
                out.insert("description".into(), description.clone());
            }
            out.insert(
                "parameters".into(),
                function
                    .get("parameters")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
            );
            out.insert("strict".into(), json!(false));
            Some(Value::Object(out))
        })
        .collect()
}

/// OpenAI `tool_choice` → Responses (`{type: function, name}` flat).
fn convert_tool_choice(choice: &Value) -> Value {
    match choice.pointer("/function/name") {
        Some(name) => json!({"type": "function", "name": name}),
        None => choice.clone(),
    }
}

/// Builds the upstream body without replayed reasoning items.
pub fn build(body: &[u8], cache_key: Option<&str>) -> Result<Prepared, String> {
    build_with_reasoning(body, cache_key, &|_| None)
}

/// Builds the upstream body. `cache_key` = the session UUID (`prompt_cache_key`: one agent
/// session shares the upstream prompt cache); `reasoning_for` supplies cached encrypted reasoning
/// items to replay before their `function_call`. `Err` = the 400 text.
pub fn build_with_reasoning(
    body: &[u8],
    cache_key: Option<&str>,
    reasoning_for: &dyn Fn(&str) -> Option<Vec<Value>>,
) -> Result<Prepared, String> {
    let openai: Value = serde_json::from_slice(body).map_err(|err| format!("body: {err}"))?;
    let model = openai["model"]
        .as_str()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .ok_or_else(|| "body: model is required".to_string())?
        .to_owned();
    let messages = openai["messages"]
        .as_array()
        .ok_or_else(|| "body: messages must be an array".to_string())?;
    let (instructions, input, last_is_user) = convert_messages(messages, reasoning_for);
    let mut out = Map::new();
    out.insert("model".into(), json!(model));
    out.insert("instructions".into(), json!(instructions));
    out.insert("input".into(), Value::Array(input));
    let tools = convert_tools(openai["tools"].as_array().map_or(&[][..], Vec::as_slice));
    if !tools.is_empty() {
        out.insert("tools".into(), Value::Array(tools));
        if let Some(choice) = openai.get("tool_choice").filter(|c| !c.is_null()) {
            out.insert("tool_choice".into(), convert_tool_choice(choice));
        }
        if let Some(parallel) = openai.get("parallel_tool_calls").and_then(Value::as_bool) {
            out.insert("parallel_tool_calls".into(), json!(parallel));
        }
    }
    let effort = openai["reasoning_effort"]
        .as_str()
        .map(str::trim)
        .filter(|effort| !effort.is_empty())
        .map(|effort| match super::clamp_effort(&model, effort) {
            Some(clamped) => {
                tracing::info!(op = "chatgpt_api.effort", model = %model, from = effort, to = clamped, "chatgpt-api: effort clamped");
                clamped.to_owned()
            }
            None => effort.to_owned(),
        });
    if let Some(effort) = &effort {
        out.insert(
            "reasoning".into(),
            json!({"effort": effort, "summary": "auto"}),
        );
        out.insert("include".into(), json!(["reasoning.encrypted_content"]));
    }
    out.insert("store".into(), json!(false));
    if let Some(key) = cache_key {
        out.insert("prompt_cache_key".into(), json!(key));
    }
    let payload = out.clone();
    out.insert("stream".into(), json!(true));
    let stream = openai["stream"].as_bool().unwrap_or(false);
    let body = serde_json::to_vec(&Value::Object(out)).map_err(|err| format!("body: {err}"))?;
    Ok(Prepared {
        body,
        payload,
        model,
        stream,
        effort,
        last_is_user,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn built(openai: Value, key: Option<&str>) -> (Value, Prepared) {
        let prepared = build(openai.to_string().as_bytes(), key).unwrap();
        (serde_json::from_slice(&prepared.body).unwrap(), prepared)
    }

    #[test]
    fn a_tool_turn_becomes_the_responses_shape_upstream_takes() {
        let (body, prepared) = built(
            json!({
                "model": "gpt-6.2-sol",
                "max_tokens": 131072,
                "temperature": 0.2,
                "stream": true,
                "stream_options": {"include_usage": true},
                "reasoning_effort": "high",
                "messages": [
                    {"role": "system", "content": "Rule A."},
                    {"role": "system", "content": [{"type": "text", "text": "Rule B."}]},
                    {"role": "user", "content": [
                        {"type": "text", "text": "Look"},
                        {"type": "image_url", "image_url": {"url": "data:image/png;base64,QUJD"}}
                    ]},
                    {"role": "assistant", "content": "", "reasoning_content": "secret", "tool_calls": [
                        {"id": "call_1", "type": "function", "function": {"name": "read", "arguments": "{\"p\":1}"}}
                    ]},
                    {"role": "tool", "tool_call_id": "call_1", "content": "file text"},
                    {"role": "assistant", "content": "Done."},
                    {"role": "user", "content": "Ping"}
                ],
                "tools": [
                    {"type": "function", "function": {"name": "read", "description": "Read", "parameters": {"type": "object"}}},
                    {"type": "function", "function": {"name": " "}}
                ],
                "tool_choice": {"type": "function", "function": {"name": "read"}},
                "parallel_tool_calls": true
            }),
            Some("saengharness-thread-7"),
        );
        assert!(prepared.stream);
        assert_eq!(prepared.model, "gpt-6.2-sol");
        assert_eq!(prepared.effort.as_deref(), Some("high"));
        assert_eq!(
            body,
            json!({
                "model": "gpt-6.2-sol",
                "instructions": "Rule A.\n\nRule B.",
                "input": [
                    {"type": "message", "role": "user", "content": [
                        {"type": "input_text", "text": "Look"},
                        {"type": "input_image", "image_url": "data:image/png;base64,QUJD"}
                    ]},
                    {"type": "function_call", "call_id": "call_1", "name": "read", "arguments": "{\"p\":1}"},
                    {"type": "function_call_output", "call_id": "call_1", "output": "file text"},
                    {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Done."}]},
                    {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Ping"}]}
                ],
                "tools": [{"type": "function", "name": "read", "description": "Read", "parameters": {"type": "object"}, "strict": false}],
                "tool_choice": {"type": "function", "name": "read"},
                "parallel_tool_calls": true,
                "reasoning": {"effort": "high", "summary": "auto"},
                "include": ["reasoning.encrypted_content"],
                "store": false,
                "prompt_cache_key": "saengharness-thread-7",
                "stream": true
            })
        );
        assert!(prepared.last_is_user);
        assert!(prepared.payload.get("stream").is_none());
    }

    #[test]
    fn reasoning_replay_injects_cached_items_before_tool_calls() {
        let req = json!({
            "model": "gpt-6.2-sol",
            "reasoning_effort": "high",
            "messages": [
                {"role": "user", "content": "Go"},
                {"role": "assistant", "content": "Checking", "tool_calls": [
                    {"id": "call_1", "type": "function", "function": {"name": "a", "arguments": "{}"}},
                    {"id": "call_2", "type": "function", "function": {"name": "b", "arguments": "{}"}}
                ]},
                {"role": "tool", "tool_call_id": "call_1", "content": "r1"},
                {"role": "tool", "tool_call_id": "call_2", "content": "r2"}
            ]
        });
        let cached = |id: &str| match id {
            "call_1" => Some(vec![
                json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "E1"}),
            ]),
            "call_2" => Some(vec![
                json!({"type": "reasoning", "id": "rs_2", "summary": [], "encrypted_content": "E2"}),
            ]),
            _ => None,
        };
        let prepared =
            build_with_reasoning(req.to_string().as_bytes(), Some("u-1"), &cached).unwrap();
        assert!(!prepared.last_is_user);
        let body: Value = serde_json::from_slice(&prepared.body).unwrap();
        let input = body["input"].as_array().unwrap();
        assert_eq!(input[1]["type"], "reasoning");
        assert_eq!(input[1]["id"], "rs_1");
        assert_eq!(input[2]["type"], "message");
        assert_eq!(input[3]["call_id"], "call_1");
        assert_eq!(input[4]["type"], "reasoning");
        assert_eq!(input[4]["id"], "rs_2");
        assert_eq!(input[5]["call_id"], "call_2");
    }

    #[test]
    fn a_bare_one_shot_gets_default_instructions_and_a_luna_ultra_becomes_max() {
        let (body, prepared) = built(
            json!({"model": "gpt-6-luna", "reasoning_effort": "ultra", "tool_choice": "auto",
                   "messages": [{"role": "user", "content": "Ping"}, {"role": "narrator", "content": "x"}]}),
            None,
        );
        assert!(!prepared.stream, "the caller wanted one completion");
        assert_eq!(body["stream"], true, "upstream always streams");
        assert_eq!(body["instructions"], DEFAULT_INSTRUCTIONS);
        assert_eq!(body["reasoning"]["effort"], "max");
        assert_eq!(prepared.effort.as_deref(), Some("max"));
        assert_eq!(
            body["input"].as_array().unwrap().len(),
            1,
            "unknown role dropped"
        );
        assert!(body.get("tools").is_none() && body.get("tool_choice").is_none());
        assert!(body.get("prompt_cache_key").is_none());
        let (sol, _) = built(
            json!({"model": "gpt-6.2-sol", "reasoning_effort": "ultra", "messages": []}),
            None,
        );
        assert_eq!(sol["reasoning"]["effort"], "ultra");
        let (none, prepared) = built(json!({"model": "gpt-6-sol", "messages": []}), None);
        assert!(none.get("reasoning").is_none());
        assert_eq!(prepared.effort, None);
    }

    #[test]
    fn a_bad_body_is_refused_with_the_reason() {
        assert!(build(b"{", None).unwrap_err().starts_with("body:"));
        assert_eq!(
            build(br#"{"messages": []}"#, None).unwrap_err(),
            "body: model is required"
        );
        assert_eq!(
            build(br#"{"model": "gpt-6-sol"}"#, None).unwrap_err(),
            "body: messages must be an array"
        );
        assert_eq!(text_of(&json!(3)), "");
    }
}
