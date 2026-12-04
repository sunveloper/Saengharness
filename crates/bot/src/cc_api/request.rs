//! OpenAI chat-completions body → the Anthropic `/v1/messages` body a real Claude Code request
//! would send: `system[0]` billing line, `system[1]` sentinel, `metadata.user_id`, the CLI's field
//! order (`cliFingerprints.ts` `bodyFieldOrder`) and the CCH signature over the serialized bytes.
//!
//! Mirrors OmniRoute's `open-sse/translator/request/openai-to-claude.ts` (message / tool / image
//! conversion) plus the claude-cli prelude in `open-sse/executors/base.ts`.

use serde_json::{Map, Value, json};

use super::cch;
use super::identity::{self, NameMap, Session};

/// `max_tokens` when the caller sends none: Anthropic requires the field, and this stays under
/// every current Claude output cap.
pub const DEFAULT_MAX_TOKENS: u64 = 32_000;

/// Ceiling on a caller's `max_tokens`: the highest current Claude output cap. A larger value
/// (the harness fallback 131072 when a cc profile sets no `max_output_tokens`) draws a 400
/// `max_tokens: 131072 > 128000`.
pub const MAX_OUTPUT_CAP: u64 = 128_000;

/// The upstream body plus what the response translator needs to answer in the caller's terms.
#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    /// Serialized, CCH-signed body.
    pub body: String,
    pub model: String,
    pub stream: bool,
    /// Tools were offered: the CLI's heavy-agent shape, which gates part of `anthropic-beta`.
    pub full_agent: bool,
    /// Cloaked alias → the caller's original tool name.
    pub names: NameMap,
}

fn text_block(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

/// `data:<media-type>;base64,<payload>` → an Anthropic base64 image block.
fn image_block(part: &Value) -> Option<Value> {
    let url = part.get("image_url")?.get("url")?.as_str()?;
    let rest = url.strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    let media_type = meta.strip_suffix(";base64")?;
    Some(json!({
        "type": "image",
        "source": {"type": "base64", "media_type": media_type, "data": payload},
    }))
}

/// Blocks of one OpenAI message's `content` (a string or a parts array).
fn content_blocks(content: &Value) -> Vec<Value> {
    match content {
        Value::String(text) if !text.is_empty() => vec![text_block(text)],
        Value::String(_) => Vec::new(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| match part.get("type").and_then(Value::as_str) {
                Some("text") => {
                    let text = part.get("text").and_then(Value::as_str)?;
                    (!text.is_empty()).then(|| text_block(text))
                }
                Some("image_url") => image_block(part),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Appends `blocks` to the last message when it has the same role, else starts a new one.
/// Consecutive `tool` messages must land in ONE user message: Anthropic wants every
/// `tool_result` of a turn in the single user message that follows the tool calls.
fn push_blocks(messages: &mut Vec<Map<String, Value>>, role: &str, blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    if let Some(last) = messages.last_mut()
        && last.get("role").and_then(Value::as_str) == Some(role)
        && let Some(Value::Array(content)) = last.get_mut("content")
    {
        content.extend(blocks);
        return;
    }
    let mut message = Map::new();
    message.insert("role".into(), Value::String(role.into()));
    message.insert("content".into(), Value::Array(blocks));
    messages.push(message);
}

fn tool_input(arguments: &Value) -> Value {
    match arguments {
        Value::String(text) => serde_json::from_str(text).unwrap_or_else(|_| json!({})),
        Value::Object(map) => Value::Object(map.clone()),
        _ => json!({}),
    }
}

fn tool_choice_value(choice: Option<&Value>) -> Option<Value> {
    let choice = choice?;
    let kind = match choice {
        Value::String(text) => text.as_str(),
        Value::Object(map) => map.get("type").and_then(Value::as_str)?,
        _ => return None,
    };
    Some(match kind {
        "auto" => json!({"type": "auto"}),
        "none" => json!({"type": "none"}),
        "required" | "any" => json!({"type": "any"}),
        "tool" => {
            let name = choice.get("name").and_then(Value::as_str)?;
            json!({"type": "tool", "name": name})
        }
        "function" => {
            let name = choice.get("function")?.get("name")?.as_str()?;
            json!({"type": "tool", "name": name})
        }
        _ => json!({"type": "auto"}),
    })
}

fn tools_value(tools: Option<&Value>) -> Option<Value> {
    let list = tools?.as_array()?;
    let converted: Vec<Value> = list
        .iter()
        .filter_map(|tool| {
            let function = tool.get("function").unwrap_or(tool);
            let name = function.get("name").and_then(Value::as_str)?;
            let mut out = Map::new();
            out.insert("name".into(), Value::String(name.into()));
            if let Some(description) = function.get("description").and_then(Value::as_str) {
                out.insert("description".into(), Value::String(description.into()));
            }
            let schema = function
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
            out.insert("input_schema".into(), schema);
            Some(Value::Object(out))
        })
        .collect();
    (!converted.is_empty()).then_some(Value::Array(converted))
}

/// Anthropic `output_config.effort` levels.
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// OpenAI `reasoning_effort` → Anthropic effort; missing = none (API default), unknown = dropped
/// with a warn.
fn effort_value(effort: Option<&Value>) -> Option<&'static str> {
    let effort = effort?;
    let known = effort
        .as_str()
        .and_then(|text| EFFORTS.iter().copied().find(|level| *level == text));
    if known.is_none() {
        tracing::warn!(
            effort = %effort,
            reason = "not one of low|medium|high|xhigh|max",
            "cc-api: reasoning_effort dropped"
        );
    }
    known
}

/// The upstream identity a request body is built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode<'a> {
    /// A Claude Code OAuth account: billing line, sentinel, `metadata.user_id`, cloaked tool
    /// names, CCH signature over the serialized bytes.
    ClaudeCode(&'a Session),
    /// A plain `x-api-key` account (the claude-api endpoint; OmniRoute's `anthropic` provider):
    /// none of the CLI identity rides the wire — the body is the Messages API as documented.
    ApiKey,
}

/// Builds the upstream body. `Err` carries a one-line reason for a 400.
pub fn build(openai: &Value, mode: Mode<'_>) -> Result<Prepared, String> {
    let object = openai
        .as_object()
        .ok_or_else(|| "body is not a JSON object".to_string())?;
    let model = object
        .get("model")
        .and_then(Value::as_str)
        .filter(|model| !model.trim().is_empty())
        .ok_or_else(|| "model is required".to_string())?
        .to_owned();
    let stream = object
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let source = object
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| "messages is required".to_string())?;

    let mut system: Vec<String> = Vec::new();
    let mut messages: Vec<Map<String, Value>> = Vec::new();
    for message in source {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("user");
        match role {
            "system" | "developer" => {
                let text = match message.get("content") {
                    Some(Value::String(text)) => text.clone(),
                    other => content_blocks(other.unwrap_or(&Value::Null))
                        .iter()
                        .filter_map(|block| block.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n"),
                };
                if !text.is_empty() {
                    system.push(text);
                }
            }
            "tool" => {
                let id = message
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let content = match message.get("content") {
                    Some(Value::String(text)) => text.clone(),
                    other => content_blocks(other.unwrap_or(&Value::Null))
                        .iter()
                        .filter_map(|block| block.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n"),
                };
                push_blocks(
                    &mut messages,
                    "user",
                    vec![json!({
                        "type": "tool_result",
                        "tool_use_id": id,
                        "content": content,
                    })],
                );
            }
            "assistant" => {
                let mut blocks = content_blocks(message.get("content").unwrap_or(&Value::Null));
                if let Some(Value::Array(calls)) = message.get("tool_calls") {
                    for call in calls {
                        let function = call.get("function").unwrap_or(&Value::Null);
                        let Some(name) = function.get("name").and_then(Value::as_str) else {
                            continue;
                        };
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": call.get("id").and_then(Value::as_str).unwrap_or("toolu_missing"),
                            "name": name,
                            "input": tool_input(function.get("arguments").unwrap_or(&Value::Null)),
                        }));
                    }
                }
                push_blocks(&mut messages, "assistant", blocks);
            }
            _ => push_blocks(
                &mut messages,
                "user",
                content_blocks(message.get("content").unwrap_or(&Value::Null)),
            ),
        }
    }
    if messages.is_empty() {
        return Err("messages carries no content".into());
    }

    let mut tools = tools_value(object.get("tools"));
    // The CLI prelude rides an OAuth turn only: a plain API-key request is the documented
    // Messages shape (OmniRoute: "Plain API-key requests do not use the Claude Code wire
    // protocol or OAuth").
    let mut prefix: Vec<Value> = Vec::new();
    if matches!(mode, Mode::ClaudeCode(_)) {
        prefix.push(text_block(&identity::billing_line()));
        prefix.push(text_block(identity::SENTINEL));
    }
    prefix.extend(system.iter().map(|text| text_block(text)));

    // Claude Code's cache breakpoints — 3 of the 4 Anthropic allows: the last tool, the last
    // system block, the last content block of the last message. Without them the API re-bills
    // the whole conversation as fresh input on every call of a turn (job 862b45e1: 7.3M input,
    // 727k cache read over 58 calls); with them the next call reads the prefix back at ~10%.
    let ephemeral = json!({"type": "ephemeral"});
    if let Some(Value::Array(tools)) = &mut tools
        && let Some(last) = tools.last_mut()
        && let Some(map) = last.as_object_mut()
    {
        map.insert("cache_control".into(), ephemeral.clone());
    }
    if let Some(last) = prefix.last_mut()
        && let Some(map) = last.as_object_mut()
    {
        map.insert("cache_control".into(), ephemeral.clone());
    }
    if let Some(last) = messages.last_mut()
        && let Some(Value::Array(blocks)) = last.get_mut("content")
        && let Some(last_block) = blocks.last_mut()
        && let Some(map) = last_block.as_object_mut()
    {
        map.insert("cache_control".into(), ephemeral);
    }

    let max_tokens = object
        .get("max_tokens")
        .or_else(|| object.get("max_completion_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_MAX_TOKENS)
        .min(MAX_OUTPUT_CAP);
    let temperature = object.get("temperature").cloned();
    let effort = effort_value(object.get("reasoning_effort"));

    // Field order is the CLI's; do not reorder without re-checking `cliFingerprints.ts`.
    let mut body = Map::new();
    body.insert("model".into(), Value::String(model.clone()));
    body.insert(
        "messages".into(),
        Value::Array(messages.into_iter().map(Value::Object).collect()),
    );
    body.insert("system".into(), Value::Array(prefix));
    if let Some(tools) = &tools {
        body.insert("tools".into(), tools.clone());
    }
    if let Some(choice) = tool_choice_value(object.get("tool_choice")) {
        body.insert("tool_choice".into(), choice);
    }
    if let Mode::ClaudeCode(session) = &mode {
        body.insert(
            "metadata".into(),
            json!({"user_id": session.user_id_json()}),
        );
    }
    body.insert("max_tokens".into(), json!(max_tokens));
    if let Some(temperature) = temperature.filter(|v| v.is_number()) {
        body.insert("temperature".into(), temperature);
    }
    if let Some(effort) = effort {
        body.insert("output_config".into(), json!({"effort": effort}));
    }
    body.insert("stream".into(), Value::Bool(stream));

    let names = match &mode {
        Mode::ClaudeCode(_) => identity::cloak(&mut body),
        Mode::ApiKey => NameMap::new(),
    };
    let serialized =
        serde_json::to_string(&Value::Object(body)).map_err(|err| format!("body: {err}"))?;
    Ok(Prepared {
        body: match mode {
            Mode::ClaudeCode(_) => cch::sign(&serialized),
            Mode::ApiKey => serialized,
        },
        model,
        stream,
        full_agent: tools.is_some(),
        names,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        Session {
            id: "11111111-2222-4333-8444-555555555555".into(),
            device_id: "a".repeat(64),
            account_uuid: "66666666-7777-4888-8999-aaaaaaaaaaaa".into(),
        }
    }

    fn body_of(value: Value) -> Prepared {
        build(&value, Mode::ClaudeCode(&session())).expect("builds")
    }

    fn api_key_body_of(value: Value) -> Prepared {
        build(&value, Mode::ApiKey).expect("builds")
    }

    #[test]
    fn an_api_key_body_is_the_documented_messages_shape() {
        let prepared = api_key_body_of(json!({
            "model": "claude-sonnet-5-5",
            "messages": [
                {"role": "system", "content": "rules"},
                {"role": "user", "content": "hi"}
            ]
        }));
        let body: Value = serde_json::from_str(&prepared.body).expect("valid json");
        // No CLI prelude: the caller's system texts are the whole `system` array.
        assert_eq!(body["system"].as_array().unwrap().len(), 1);
        assert_eq!(body["system"][0]["text"], "rules");
        assert!(
            body.get("metadata").is_none(),
            "no user_id without an account"
        );
        assert!(
            !prepared.body.contains("cch="),
            "a plain key request carries no signature"
        );
        assert!(prepared.names.is_empty(), "tool names stay uncloaked");
        assert_eq!(body["messages"][0]["content"][0]["text"], "hi");
    }

    #[test]
    fn an_api_key_body_keeps_the_shared_conversion() {
        let prepared = api_key_body_of(json!({
            "model": "claude-opus-5-5",
            "max_tokens": 131_072,
            "reasoning_effort": "max",
            "messages": [
                {"role": "user", "content": "read it"},
                {"role": "assistant", "content": null, "tool_calls": [
                    {"id": "call_1", "type": "function", "function": {"name": "read_files", "arguments": "{\"paths\":[\"a.rs\"]}"}}
                ]},
                {"role": "tool", "tool_call_id": "call_1", "content": "fn main() {}"}
            ],
            "tools": [
                {"type": "function", "function": {"name": "read_files", "parameters": {"type": "object"}}}
            ]
        }));
        let body: Value = serde_json::from_str(&prepared.body).expect("valid json");
        assert_eq!(
            body["max_tokens"], MAX_OUTPUT_CAP,
            "the output cap still clamps"
        );
        assert_eq!(body["output_config"]["effort"], "max");
        assert_eq!(
            body["tools"][0]["name"], "read_files",
            "no cloak on a plain key"
        );
        assert_eq!(
            body["tools"][0]["cache_control"],
            json!({"type": "ephemeral"}),
            "prompt caching still rides the last tool"
        );
        assert_eq!(body["messages"][2]["content"][0]["type"], "tool_result");
    }

    #[test]
    fn a_plain_turn_carries_the_prelude_and_the_cli_field_order() {
        let prepared = body_of(json!({
            "model": "claude-sonnet-5-5",
            "messages": [
                {"role": "system", "content": "rules"},
                {"role": "user", "content": "hi"}
            ]
        }));
        let body: Value = serde_json::from_str(&prepared.body).expect("valid json");
        let billing = body["system"][0]["text"].as_str().unwrap();
        let prefix = "x-anthropic-billing-header: cc_version=2.1.280.1e2; cc_entrypoint=cli; cch=";
        assert!(billing.starts_with(prefix), "{billing}");
        let token = billing
            .strip_prefix(prefix)
            .unwrap()
            .strip_suffix(';')
            .unwrap();
        assert_eq!(
            token.len(),
            5,
            "a signed 5-digit token, not the placeholder: {billing}"
        );
        assert!(token.chars().all(|c| c.is_ascii_hexdigit()), "{billing}");
        assert_eq!(body["system"][1]["text"], identity::SENTINEL);
        assert_eq!(body["system"][2]["text"], "rules");
        assert_eq!(body["messages"][0]["content"][0]["text"], "hi");
        assert_eq!(body["max_tokens"], DEFAULT_MAX_TOKENS);
        assert_eq!(body["stream"], false);
        assert_eq!(
            body["metadata"]["user_id"],
            r#"{"device_id":"aaaaaa…","account_uuid":"66666666-7777-4888-8999-aaaaaaaaaaaa","session_id":"11111111-2222-4333-8444-555555555555"}"#
                .replace("aaaaaa…", &"a".repeat(64))
        );

        // Order: model, messages, system, tools, tool_choice, metadata, max_tokens, …, stream.
        let text = &prepared.body;
        let at = |key: &str| text.find(&format!("\"{key}\":")).expect(key);
        assert!(at("model") < at("messages"));
        assert!(at("messages") < at("system"));
        assert!(at("system") < at("metadata"));
        assert!(at("metadata") < at("max_tokens"));
        assert!(at("max_tokens") < at("stream"));
        assert_eq!(text.matches("cch=00000").count(), 0, "body is signed");
    }

    #[test]
    fn max_tokens_above_the_claude_output_cap_is_clamped() {
        // 2026-10-27: the harness fallback 131072 (a cc profile with no `max_output_tokens`)
        // drew a 400 `max_tokens: 131072 > 128000`.
        for (sent, want) in [(131_072u64, MAX_OUTPUT_CAP), (64_000, 64_000)] {
            let prepared = body_of(json!({
                "model": "claude-opus-5-5",
                "max_tokens": sent,
                "messages": [{"role": "user", "content": "hi"}],
            }));
            let body: Value = serde_json::from_str(&prepared.body).unwrap();
            assert_eq!(body["max_tokens"], want, "sent {sent}");
        }
    }

    #[test]
    fn tool_calls_and_results_round_trip_like_a_cli_turn() {
        let prepared = body_of(json!({
            "model": "claude-sonnet-5-5",
            "max_tokens": 100,
            "messages": [
                {"role": "user", "content": "read it"},
                {"role": "assistant", "content": null, "tool_calls": [
                    {"id": "call_1", "type": "function", "function": {"name": "read_files", "arguments": "{\"paths\":[\"a.rs\"]}"}}
                ]},
                {"role": "tool", "tool_call_id": "call_1", "content": "fn main() {}"},
                {"role": "tool", "tool_call_id": "call_2", "content": "second"}
            ],
            "tools": [
                {"type": "function", "function": {"name": "read_files", "description": "read", "parameters": {"type": "object"}}},
                {"type": "function", "function": {"name": "write_todos", "parameters": {"type": "object"}}}
            ],
            "tool_choice": "required"
        }));
        let body: Value = serde_json::from_str(&prepared.body).expect("valid json");
        let tool_use = &body["messages"][1]["content"][0];
        assert_eq!(tool_use["type"], "tool_use");
        assert_eq!(tool_use["name"], "Read", "the harness tool name is cloaked");
        assert_eq!(
            tool_use["input"]["paths"][0], "a.rs",
            "arguments arrive as an object"
        );
        // Both tool results land in ONE user message (Anthropic's adjacency rule).
        assert_eq!(body["messages"].as_array().unwrap().len(), 3);
        let results = body["messages"][2]["content"].as_array().unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["type"], "tool_result");
        assert_eq!(results[1]["tool_use_id"], "call_2");
        assert_eq!(body["tools"][0]["name"], "Read");
        assert_eq!(body["tools"][1]["name"], "TodoWrite");
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
        assert_eq!(body["tool_choice"]["type"], "any");
        assert_eq!(
            prepared.names.get("Read").map(String::as_str),
            Some("read_files"),
            "the response translator restores the caller's name"
        );
        // The cache breakpoint rides the LAST tool object; the cloak keeps it.
        assert_eq!(
            body["tools"].as_array().unwrap().last().unwrap()["cache_control"],
            json!({"type": "ephemeral"})
        );
    }

    #[test]
    fn images_become_base64_source_blocks() {
        let prepared = body_of(json!({
            "model": "claude-sonnet-5-5",
            "messages": [{"role": "user", "content": [
                {"type": "text", "text": "look"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,QUJD"}}
            ]}]
        }));
        let body: Value = serde_json::from_str(&prepared.body).expect("valid json");
        let blocks = body["messages"][0]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[1]["type"], "image");
        assert_eq!(blocks[1]["source"]["media_type"], "image/png");
        assert_eq!(blocks[1]["source"]["data"], "QUJD");
    }

    fn effort_body(effort: Option<&str>) -> Prepared {
        let mut openai = json!({
            "model": "claude-opus-5-5",
            "temperature": 1,
            "messages": [{"role": "user", "content": "hi"}]
        });
        if let Some(effort) = effort {
            openai["reasoning_effort"] = json!(effort);
        }
        body_of(openai)
    }

    #[test]
    fn reasoning_effort_becomes_output_config_effort_after_temperature_before_stream() {
        let prepared = effort_body(Some("high"));
        let body: Value = serde_json::from_str(&prepared.body).expect("valid json");
        assert_eq!(body["output_config"]["effort"], "high");
        assert_eq!(body.get("reasoning_effort"), None, "not passed through raw");
        let text = &prepared.body;
        let at = |key: &str| text.find(&format!("\"{key}\":")).expect(key);
        assert!(at("temperature") < at("output_config"));
        assert!(at("output_config") < at("stream"));
    }

    #[test]
    fn missing_or_unknown_reasoning_effort_sends_no_output_config() {
        for effort in [None, Some("minimal"), Some("none"), Some("")] {
            let body: Value = serde_json::from_str(&effort_body(effort).body).expect("valid json");
            assert_eq!(body.get("output_config"), None, "{effort:?}");
        }
    }

    #[test]
    fn rejected_requests_name_the_reason() {
        assert_eq!(
            build(
                &json!({"messages": [{"role": "user", "content": "x"}]}),
                Mode::ClaudeCode(&session())
            ),
            Err("model is required".into())
        );
        assert_eq!(
            build(
                &json!({"model": "claude-sonnet-5-5", "messages": []}),
                Mode::ClaudeCode(&session())
            ),
            Err("messages carries no content".into())
        );
        assert_eq!(
            build(
                &json!({"model": "claude-sonnet-5-5"}),
                Mode::ClaudeCode(&session())
            ),
            Err("messages is required".into())
        );
    }

    #[test]
    fn cache_breakpoints_mark_the_last_tool_system_block_and_message_block() {
        let prepared = body_of(json!({
            "model": "claude-sonnet-5-5",
            "messages": [
                {"role": "system", "content": "rules"},
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "done"}
            ],
            "tools": [
                {"type": "function", "function": {"name": "read_files", "parameters": {"type": "object"}}},
                {"type": "function", "function": {"name": "write_todos", "parameters": {"type": "object"}}}
            ]
        }));
        let body: Value = serde_json::from_str(&prepared.body).expect("valid json");
        let ephemeral = json!({"type": "ephemeral"});
        // Tools are the front of the cache prefix; the CLI marks the LAST tool.
        assert_eq!(
            body["tools"].as_array().unwrap().last().unwrap()["cache_control"],
            ephemeral,
            "the last tool is marked"
        );
        // The last system block ends the system scope (billing line + sentinel stay unmarked).
        assert_eq!(body["system"][1].get("cache_control"), None);
        assert_eq!(body["system"][2]["cache_control"], ephemeral);
        // The last block of the last message: the breakpoint that slides forward each call,
        // so the next call reads this whole body back as a cache hit (job 862b45e1).
        // A system-role message becomes a system block, not a message.
        assert_eq!(body["messages"].as_array().unwrap().len(), 2);
        assert_eq!(body["messages"][0]["content"][0].get("cache_control"), None);
        assert_eq!(
            body["messages"][1]["content"][0]["cache_control"],
            ephemeral
        );
    }

    #[test]
    fn a_message_only_turn_still_carries_the_system_and_message_breakpoints() {
        let prepared = body_of(json!({
            "model": "claude-sonnet-5-5",
            "messages": [{"role": "user", "content": "hi"}]
        }));
        let body: Value = serde_json::from_str(&prepared.body).expect("valid json");
        // No tools in the body at all; the sentinel block ends the system scope.
        assert_eq!(body.get("tools"), None);
        assert_eq!(
            body["system"][1]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert_eq!(
            body["messages"][0]["content"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
    }
}
