// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Request side: chat messages, tools and the `/chat/completions` JSON body.
//! Follows the OpenAI-compatible chat wire format: message conversion, tool preparation and the
//! request body arguments.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// One chat message, in caller order. Serde form (`{"role":"user","content":...}`) is the harness
/// session file's history, not the wire body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", content = "content", rename_all = "lowercase")]
pub enum Message {
    System(String),
    User(String),
    /// One assistant step. `text` and `reasoning` are the concatenated parts; empty means none.
    Assistant {
        text: String,
        reasoning: String,
        tool_calls: Vec<ToolCall>,
    },
    Tool {
        tool_call_id: String,
        content: String,
    },
    /// A picture the model sees (a tool's media output, e.g. `view_image`), sent as a user
    /// message with one `image_url` data-URL part. `data` is base64.
    Image {
        media_type: String,
        data: String,
    },
}

/// A tool call. `arguments` is the raw JSON text, sent back verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// A function tool offered to the model; `parameters` is its JSON schema.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolDef {
    pub name: String,
    pub description: Option<String>,
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolChoice {
    Auto,
    None,
    Required,
    /// Force this tool by name.
    Tool(String),
}

/// What one model call sends: history plus the offered tools.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatRequest {
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDef>,
    pub tool_choice: Option<ToolChoice>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub(super) enum WireMessage {
    System {
        content: String,
    },
    User {
        content: Vec<ContentPart>,
    },
    Assistant {
        content: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reasoning_content: Option<String>,
        /// Never `Some(empty)`.
        #[serde(skip_serializing_if = "Option::is_none")]
        tool_calls: Option<Vec<WireToolCall>>,
    },
    Tool {
        tool_call_id: String,
        content: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum ContentPart {
    Text { text: String },
    ImageUrl { image_url: ImageUrl },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct ImageUrl {
    url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct WireToolCall {
    id: String,
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireFunction,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct WireFunction {
    name: String,
    arguments: String,
}

#[derive(Serialize)]
struct WireTool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireToolFunction<'a>,
}

#[derive(Serialize)]
struct WireToolFunction<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    parameters: Value,
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

/// Field order is the wire key order of `getArgs` + `doStream`.
#[derive(Serialize)]
struct Body<'a> {
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    messages: Vec<WireMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<WireTool<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_options: Option<StreamOptions>,
    #[serde(flatten)]
    extra: Option<&'a Map<String, Value>>,
}

/// Serialized request body. `stream` adds `stream: true` + `stream_options.include_usage`, then
/// the provider's `extra` keys (`extraBody`, stream bodies only).
pub(super) fn build_body(
    request: &ChatRequest,
    model: &str,
    max_tokens: Option<u32>,
    stream: bool,
    extra: Option<&Map<String, Value>>,
) -> Result<Vec<u8>, serde_json::Error> {
    let tools = (!request.tools.is_empty()).then(|| {
        request
            .tools
            .iter()
            .map(|tool| WireTool {
                kind: "function",
                function: WireToolFunction {
                    name: &tool.name,
                    description: tool.description.as_deref(),
                    parameters: inline_local_schema_refs(&tool.parameters),
                },
            })
            .collect()
    });
    // Empty tools drop tool_choice too (prepareTools).
    let tool_choice = match (&tools, &request.tool_choice) {
        (Some(_), Some(choice)) => Some(tool_choice_value(choice)),
        _ => None,
    };
    serde_json::to_vec(&Body {
        model,
        max_tokens,
        messages: convert_messages(&request.messages, model),
        tools,
        tool_choice,
        stream: stream.then_some(true),
        stream_options: stream.then_some(StreamOptions {
            include_usage: true,
        }),
        extra: if stream { extra } else { None },
    })
}

fn tool_choice_value(choice: &ToolChoice) -> Value {
    match choice {
        ToolChoice::Auto => json!("auto"),
        ToolChoice::None => json!("none"),
        ToolChoice::Required => json!("required"),
        ToolChoice::Tool(name) => json!({"type": "function", "function": {"name": name}}),
    }
}

/// Messages to wire shape: merges each run of assistant messages, carries `reasoning_content`
/// onto tool-call messages, then enforces call/result pairing.
pub(super) fn convert_messages(messages: &[Message], model: &str) -> Vec<WireMessage> {
    // Thinking models (DeepSeek V4) demand reasoning_content on every tool-call message; an empty
    // string satisfies DeepSeek when no reasoning survives in the history.
    let is_deepseek = model.to_lowercase().contains("deepseek");
    let mut last_reasoning: Option<String> = None;
    let mut wire: Vec<WireMessage> = Vec::with_capacity(messages.len());
    for message in messages {
        match message {
            Message::System(content) => wire.push(WireMessage::System {
                content: content.clone(),
            }),
            Message::User(text) => wire.push(WireMessage::User {
                content: vec![ContentPart::Text { text: text.clone() }],
            }),
            Message::Image { media_type, data } => wire.push(WireMessage::User {
                content: vec![ContentPart::ImageUrl {
                    image_url: ImageUrl {
                        url: format!("data:{media_type};base64,{data}"),
                    },
                }],
            }),
            Message::Tool {
                tool_call_id,
                content,
            } => wire.push(WireMessage::Tool {
                tool_call_id: tool_call_id.clone(),
                content: content.clone(),
            }),
            Message::Assistant {
                text,
                reasoning,
                tool_calls,
            } => {
                let calls: Vec<WireToolCall> = tool_calls.iter().map(wire_call).collect();
                if let Some(WireMessage::Assistant {
                    content,
                    reasoning_content,
                    tool_calls: previous_calls,
                }) = wire.last_mut()
                {
                    content.push_str(text);
                    if !reasoning.is_empty() {
                        let merged = match reasoning_content.take() {
                            Some(previous) => previous + reasoning,
                            None => reasoning.clone(),
                        };
                        last_reasoning = Some(merged.clone());
                        *reasoning_content = Some(merged);
                    }
                    if !calls.is_empty() {
                        previous_calls.get_or_insert_with(Vec::new).extend(calls);
                        if reasoning_content.is_none() && (last_reasoning.is_some() || is_deepseek)
                        {
                            *reasoning_content = Some(last_reasoning.clone().unwrap_or_default()); // silent-ok: Option::clone of a prior reasoning that may be absent; empty string is the deepseek wire default
                        }
                    }
                    continue;
                }
                let reasoning_content = if !reasoning.is_empty() {
                    Some(reasoning.clone())
                } else if !calls.is_empty() {
                    last_reasoning
                        .clone()
                        .or_else(|| is_deepseek.then(String::new))
                } else {
                    None
                };
                if !reasoning.is_empty() {
                    last_reasoning = Some(reasoning.clone());
                }
                wire.push(WireMessage::Assistant {
                    content: text.clone(),
                    reasoning_content,
                    tool_calls: (!calls.is_empty()).then_some(calls),
                });
            }
        }
    }
    drop_orphan_results(drop_split_calls(wire))
}

fn wire_call(call: &ToolCall) -> WireToolCall {
    WireToolCall {
        id: call.id.clone(),
        kind: "function",
        function: WireFunction {
            name: call.name.clone(),
            arguments: call.arguments.clone(),
        },
    }
}

fn tool_result_id(message: &WireMessage) -> Option<&str> {
    match message {
        WireMessage::Tool { tool_call_id, .. } => Some(tool_call_id),
        _ => None,
    }
}

/// DeepSeek 400s a call not followed by its result. Drops a call whose result sits only EARLIER
/// in the request (a pair split by a history rewrite); a call with no result anywhere stays.
fn drop_split_calls(messages: Vec<WireMessage>) -> Vec<WireMessage> {
    let earlier: HashSet<String> = messages
        .iter()
        .filter_map(tool_result_id)
        .map(str::to_owned)
        .collect();
    let answered: Vec<Option<HashSet<String>>> = messages
        .iter()
        .enumerate()
        .map(|(index, message)| match message {
            WireMessage::Assistant {
                tool_calls: Some(_),
                ..
            } => Some(
                messages[index + 1..]
                    .iter()
                    .map_while(tool_result_id)
                    .map(str::to_owned)
                    .collect(),
            ),
            _ => None,
        })
        .collect();
    let mut paired = Vec::with_capacity(messages.len());
    for (message, ids) in messages.into_iter().zip(answered) {
        match (message, ids) {
            (
                WireMessage::Assistant {
                    content,
                    reasoning_content,
                    tool_calls: Some(calls),
                },
                Some(ids),
            ) if !calls.iter().all(|call| ids.contains(&call.id)) => {
                let kept: Vec<WireToolCall> = calls
                    .into_iter()
                    .filter(|call| ids.contains(&call.id) || !earlier.contains(&call.id))
                    .collect();
                if kept.is_empty() && content.is_empty() && reasoning_content.is_none() {
                    continue;
                }
                paired.push(WireMessage::Assistant {
                    content,
                    reasoning_content,
                    tool_calls: (!kept.is_empty()).then_some(kept),
                });
            }
            (message, _) => paired.push(message),
        }
    }
    paired
}

/// DeepSeek 400s a tool result matching no call once an assistant-with-calls precedes it; the
/// same freestanding result before any such message is tolerated, so only the later one drops.
fn drop_orphan_results(messages: Vec<WireMessage>) -> Vec<WireMessage> {
    let call_ids: HashSet<String> = messages
        .iter()
        .filter_map(|message| match message {
            WireMessage::Assistant {
                tool_calls: Some(calls),
                ..
            } => Some(calls.iter().map(|call| call.id.clone())),
            _ => None,
        })
        .flatten()
        .collect();
    let mut saw_calls = false;
    messages
        .into_iter()
        .filter(|message| match message {
            WireMessage::Assistant {
                tool_calls: Some(_),
                ..
            } => {
                saw_calls = true;
                true
            }
            WireMessage::Tool { tool_call_id, .. } => !saw_calls || call_ids.contains(tool_call_id),
            _ => true,
        })
        .collect()
}

/// Inlines local `#/...` `$ref`s (cycles become `{}`) and strips `$defs` / `definitions`.
pub(super) fn inline_local_schema_refs(schema: &Value) -> Value {
    let root = match schema {
        Value::Object(map) => map.get("jsonSchema").unwrap_or(schema),
        _ => schema,
    };
    inline_refs(root, root, &HashSet::new())
}

fn inline_refs(root: &Value, value: &Value, ref_stack: &HashSet<String>) -> Value {
    let map = match value {
        Value::Array(items) => {
            return Value::Array(
                items
                    .iter()
                    .map(|item| inline_refs(root, item, ref_stack))
                    .collect(),
            );
        }
        Value::Object(map) => map,
        other => return other.clone(),
    };
    if let Some(Value::String(reference)) = map.get("$ref")
        && reference.starts_with("#/")
    {
        if ref_stack.contains(reference) {
            return Value::Object(Map::new());
        }
        let mut siblings = map.clone();
        siblings.remove("$ref");
        // RFC 6901 pointer: `~1` decodes to `/`, then `~0` to `~`.
        let target = reference
            .strip_prefix('#')
            .and_then(|path| root.pointer(path));
        return match target {
            Some(target) => {
                let mut next_stack = ref_stack.clone();
                next_stack.insert(reference.clone());
                match inline_refs(root, target, &next_stack) {
                    Value::Object(mut resolved) if !siblings.is_empty() => {
                        resolved.extend(siblings);
                        inline_refs(root, &Value::Object(resolved), ref_stack)
                    }
                    resolved => resolved,
                }
            }
            None if siblings.is_empty() => Value::Object(Map::new()),
            None => inline_refs(root, &Value::Object(siblings), ref_stack),
        };
    }
    Value::Object(
        map.iter()
            .filter(|(key, _)| *key != "$defs" && *key != "definitions")
            .map(|(key, child)| (key.clone(), inline_refs(root, child, ref_stack)))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str, name: &str, arguments: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
        }
    }

    fn assistant(text: &str, reasoning: &str, tool_calls: Vec<ToolCall>) -> Message {
        Message::Assistant {
            text: text.into(),
            reasoning: reasoning.into(),
            tool_calls,
        }
    }

    fn tool(id: &str, content: &str) -> Message {
        Message::Tool {
            tool_call_id: id.into(),
            content: content.into(),
        }
    }

    fn user(text: &str) -> Message {
        Message::User(text.into())
    }

    fn wire_for(model: &str, messages: &[Message]) -> Value {
        serde_json::to_value(convert_messages(messages, model)).expect("wire messages serialize")
    }

    fn wire(messages: &[Message]) -> Value {
        wire_for("test-model", messages)
    }

    fn wire_call(id: &str, name: &str, arguments: &str) -> Value {
        json!({"id": id, "type": "function", "function": {"name": name, "arguments": arguments}})
    }

    // Case: 'should keep messages with only a text part'.
    #[test]
    fn user_text_becomes_one_text_part() {
        assert_eq!(
            wire(&[user("Hello")]),
            json!([{"role": "user", "content": [{"type": "text", "text": "Hello"}]}])
        );
    }

    // Case: 'image file part' (a tool's media output becomes a user
    // message after the tool results): data URL image_url part, pairing untouched.
    #[test]
    fn image_message_becomes_a_user_image_url_part_after_the_tool_result() {
        let messages = [
            assistant(
                "",
                "",
                vec![call("c1", "view_image", r#"{"path":"a.png"}"#)],
            ),
            tool("c1", r#"{"ocrText":"hi"}"#),
            Message::Image {
                media_type: "image/png".into(),
                data: "QUJD".into(),
            },
        ];
        assert_eq!(
            wire(&messages),
            json!([
                {"role": "assistant", "content": "", "tool_calls": [wire_call("c1", "view_image", r#"{"path":"a.png"}"#)]},
                {"role": "tool", "tool_call_id": "c1", "content": r#"{"ocrText":"hi"}"#},
                {"role": "user", "content": [{"type": "image_url", "image_url": {"url": "data:image/png;base64,QUJD"}}]},
            ])
        );
    }

    #[test]
    fn system_message_is_plain_content() {
        assert_eq!(
            wire(&[Message::System("Be brief.".into())]),
            json!([{"role": "system", "content": "Be brief."}])
        );
    }

    // Case: 'should stringify arguments to tool calls' (arguments are already
    // JSON text here, so they go out verbatim).
    #[test]
    fn tool_call_arguments_and_json_result_go_out_verbatim() {
        let messages = [
            assistant("", "", vec![call("quux", "thwomp", r#"{"foo":"bar123"}"#)]),
            tool("quux", r#"{"oof":"321rab"}"#),
        ];
        assert_eq!(
            wire(&messages),
            json!([
                {"role": "assistant", "content": "", "tool_calls": [wire_call("quux", "thwomp", r#"{"foo":"bar123"}"#)]},
                {"role": "tool", "tool_call_id": "quux", "content": r#"{"oof":"321rab"}"#},
            ])
        );
    }

    // Case: 'should handle text output type in tool results'.
    #[test]
    fn text_tool_result_is_content() {
        let messages = [
            assistant(
                "",
                "",
                vec![call("call-1", "getWeather", r#"{"query":"weather"}"#)],
            ),
            tool("call-1", "It is sunny today"),
        ];
        assert_eq!(
            wire(&messages),
            json!([
                {"role": "assistant", "content": "", "tool_calls": [wire_call("call-1", "getWeather", r#"{"query":"weather"}"#)]},
                {"role": "tool", "tool_call_id": "call-1", "content": "It is sunny today"},
            ])
        );
    }

    // Case: 'assistant message with text plus multiple tool calls' (the caller
    // concatenates text parts; the metadata half is not covered).
    #[test]
    fn text_plus_multiple_tool_calls() {
        let messages = [assistant(
            "Checking that now...Almost there...",
            "",
            vec![
                call("call1", "searchTool", r#"{"query":"Weather"}"#),
                call("call2", "mapsTool", r#"{"location":"Paris"}"#),
            ],
        )];
        assert_eq!(
            wire(&messages),
            json!([{
                "role": "assistant",
                "content": "Checking that now...Almost there...",
                "tool_calls": [
                    wire_call("call1", "searchTool", r#"{"query":"Weather"}"#),
                    wire_call("call2", "mapsTool", r#"{"location":"Paris"}"#),
                ],
            }])
        );
    }

    // Case: 'should preserve assistant reasoning content with tool calls'.
    #[test]
    fn reasoning_content_rides_with_tool_calls() {
        let messages = [assistant(
            "Checking that now...",
            "Need the date first. Then call weather.",
            vec![call("call1", "get_weather", r#"{"location":"Hangzhou"}"#)],
        )];
        assert_eq!(
            wire(&messages),
            json!([{
                "role": "assistant",
                "content": "Checking that now...",
                "reasoning_content": "Need the date first. Then call weather.",
                "tool_calls": [wire_call("call1", "get_weather", r#"{"location":"Hangzhou"}"#)],
            }])
        );
    }

    // Case: 'merge separately-persisted reasoning + tool-call assistant messages'.
    #[test]
    fn separately_persisted_reasoning_merges_onto_tool_call_message() {
        let messages = [
            assistant("", "Need the date first.", vec![]),
            assistant(
                "",
                "",
                vec![call("call2", "get_weather", r#"{"location":"Bangkok"}"#)],
            ),
        ];
        assert_eq!(
            wire(&messages),
            json!([{
                "role": "assistant",
                "content": "",
                "reasoning_content": "Need the date first.",
                "tool_calls": [wire_call("call2", "get_weather", r#"{"location":"Bangkok"}"#)],
            }])
        );
    }

    fn last(value: &Value) -> &Value {
        value
            .as_array()
            .and_then(|items| items.last())
            .expect("non-empty wire list")
    }

    // Case: 'echo the last reasoning_content onto a tool-call message'.
    #[test]
    fn last_reasoning_is_echoed_onto_later_tool_call_message() {
        let messages = [
            user("hi"),
            assistant("", "Earlier reasoning.", vec![]),
            assistant("ok", "", vec![]),
            user("list files"),
            assistant(
                "",
                "",
                vec![call("call3", "list_directory", r#"{"path":"."}"#)],
            ),
        ];
        let result = wire(&messages);
        let message = last(&result);
        assert_eq!(message["role"], "assistant");
        assert_eq!(message["tool_calls"].as_array().map(Vec::len), Some(1));
        assert_eq!(message["reasoning_content"], "Earlier reasoning.");
    }

    // Case: 'empty reasoning_content on DeepSeek tool-call messages'.
    #[test]
    fn deepseek_tool_call_message_gets_empty_reasoning() {
        let messages = [
            user("list files"),
            assistant(
                "",
                "",
                vec![call("call3", "list_directory", r#"{"path":"."}"#)],
            ),
        ];
        let result = wire_for("deepseek-v4-flash", &messages);
        let message = last(&result);
        assert_eq!(message["tool_calls"].as_array().map(Vec::len), Some(1));
        assert_eq!(message["reasoning_content"], "");
    }

    // Case: 'reasoning_content undefined on non-DeepSeek tool-call messages'.
    #[test]
    fn other_models_omit_reasoning_on_tool_call_message() {
        let messages = [
            user("list files"),
            assistant(
                "",
                "",
                vec![call("call4", "list_directory", r#"{"path":"."}"#)],
            ),
        ];
        let result = wire_for("openai/gpt-5", &messages);
        let message = last(&result);
        assert_eq!(message["tool_calls"].as_array().map(Vec::len), Some(1));
        assert!(message.get("reasoning_content").is_none(), "{message}");
    }

    #[test]
    fn deepseek_merge_path_also_gets_empty_reasoning() {
        let messages = [
            assistant("Looking.", "", vec![]),
            assistant("", "", vec![call("c1", "read", "{}")]),
        ];
        assert_eq!(
            wire_for("DeepSeek-Chat", &messages),
            json!([{
                "role": "assistant",
                "content": "Looking.",
                "reasoning_content": "",
                "tool_calls": [wire_call("c1", "read", "{}")],
            }])
        );
    }

    // Case: 'single tool role message with multiple tool-result parts' (one
    // Message::Tool per result here; the metadata half is not covered).
    #[test]
    fn two_results_for_one_call_id_both_pass() {
        let messages = [
            tool("call123", r#"{"stepOne":"data chunk 1"}"#),
            tool("call123", r#"{"stepTwo":"data chunk 2"}"#),
        ];
        assert_eq!(
            wire(&messages),
            json!([
                {"role": "tool", "tool_call_id": "call123", "content": r#"{"stepOne":"data chunk 1"}"#},
                {"role": "tool", "tool_call_id": "call123", "content": r#"{"stepTwo":"data chunk 2"}"#},
            ])
        );
    }

    // Case: 'merges a run of assistant messages into one wire message'.
    #[test]
    fn assistant_run_merges_into_one_message() {
        let messages = [
            assistant("", "Read the file first.", vec![]),
            assistant("Working on it.", "", vec![]),
            assistant(
                "",
                "",
                vec![call("call_1", "read_files", r#"{"paths":["a.ts"]}"#)],
            ),
        ];
        assert_eq!(
            wire(&messages),
            json!([{
                "role": "assistant",
                "content": "Working on it.",
                "reasoning_content": "Read the file first.",
                "tool_calls": [wire_call("call_1", "read_files", r#"{"paths":["a.ts"]}"#)],
            }])
        );
    }

    // Case: 'concatenates text, reasoning, and tool_calls across the run'.
    #[test]
    fn assistant_run_concatenates_in_order() {
        let messages = [
            assistant("Step one.", "First, ", vec![]),
            assistant(" Step two.", "then done.", vec![call("call_1", "a", "{}")]),
            assistant("", "", vec![call("call_2", "b", "{}")]),
        ];
        assert_eq!(
            wire(&messages),
            json!([{
                "role": "assistant",
                "content": "Step one. Step two.",
                "reasoning_content": "First, then done.",
                "tool_calls": [wire_call("call_1", "a", "{}"), wire_call("call_2", "b", "{}")],
            }])
        );
    }

    // Case: 'does not merge assistant messages separated by another role'.
    #[test]
    fn assistant_messages_split_by_user_stay_separate() {
        let messages = [
            assistant("One.", "", vec![]),
            user("Go on."),
            assistant("Two.", "", vec![]),
        ];
        assert_eq!(
            wire(&messages),
            json!([
                {"role": "assistant", "content": "One."},
                {"role": "user", "content": [{"type": "text", "text": "Go on."}]},
                {"role": "assistant", "content": "Two."},
            ])
        );
    }

    // Case: 'keeps a valid call/result pair untouched'.
    #[test]
    fn valid_pair_is_untouched() {
        let messages = [
            assistant(
                "",
                "",
                vec![call("call-1", "getWeather", r#"{"query":"weather"}"#)],
            ),
            tool("call-1", "sunny"),
        ];
        assert_eq!(
            wire(&messages),
            json!([
                {"role": "assistant", "content": "", "tool_calls": [wire_call("call-1", "getWeather", r#"{"query":"weather"}"#)]},
                {"role": "tool", "tool_call_id": "call-1", "content": "sunny"},
            ])
        );
    }

    // Case: 'passes a freestanding tool message through untouched'.
    #[test]
    fn freestanding_tool_message_passes() {
        assert_eq!(
            wire(&[tool("LgX_TQng0Mg", "orphaned result")]),
            json!([{"role": "tool", "tool_call_id": "LgX_TQng0Mg", "content": "orphaned result"}])
        );
    }

    // Case: 'drops a call whose response sits before it or nowhere'.
    #[test]
    fn call_answered_only_earlier_is_dropped() {
        let messages = [
            tool("LgX_TQng0Mg", "orphaned result"),
            assistant(
                "",
                "",
                vec![
                    call("call-1", "read_files", r#"{"q":1}"#),
                    call("LgX_TQng0Mg", "run_command_placeholder", r#"{"q":2}"#),
                ],
            ),
            tool("call-1", "ok"),
        ];
        assert_eq!(
            wire(&messages),
            json!([
                {"role": "tool", "tool_call_id": "LgX_TQng0Mg", "content": "orphaned result"},
                {"role": "assistant", "content": "", "tool_calls": [wire_call("call-1", "read_files", r#"{"q":1}"#)]},
                {"role": "tool", "tool_call_id": "call-1", "content": "ok"},
            ])
        );
    }

    // Case: 'keeps a call with no result anywhere'.
    #[test]
    fn call_without_any_result_is_kept() {
        let messages = [
            assistant(
                "",
                "",
                vec![
                    call("call-1", "read_files", r#"{"q":1}"#),
                    call("call-2", "read_files", r#"{"q":2}"#),
                ],
            ),
            tool("call-1", "ok"),
        ];
        assert_eq!(
            wire(&messages),
            json!([
                {"role": "assistant", "content": "", "tool_calls": [
                    wire_call("call-1", "read_files", r#"{"q":1}"#),
                    wire_call("call-2", "read_files", r#"{"q":2}"#),
                ]},
                {"role": "tool", "tool_call_id": "call-1", "content": "ok"},
            ])
        );
    }

    // Case: 'keeps an assistant message whose calls have no result anywhere'.
    #[test]
    fn unanswered_assistant_before_user_is_kept() {
        let messages = [
            assistant(
                "",
                "",
                vec![call("call-orphan", "read_files", r#"{"q":3}"#)],
            ),
            user("continue"),
        ];
        assert_eq!(
            wire(&messages),
            json!([
                {"role": "assistant", "content": "", "tool_calls": [wire_call("call-orphan", "read_files", r#"{"q":3}"#)]},
                {"role": "user", "content": [{"type": "text", "text": "continue"}]},
            ])
        );
    }

    // Case: 'drops an orphan tool result that sits right after an assistant
    // with tool calls'.
    #[test]
    fn orphan_result_after_tool_call_message_is_dropped() {
        let messages = [
            assistant("", "", vec![call("call-2", "read_files", r#"{"q":2}"#)]),
            tool("call-1", "orphaned result"),
            tool("call-2", "ok"),
        ];
        assert_eq!(
            wire(&messages),
            json!([
                {"role": "assistant", "content": "", "tool_calls": [wire_call("call-2", "read_files", r#"{"q":2}"#)]},
                {"role": "tool", "tool_call_id": "call-2", "content": "ok"},
            ])
        );
    }

    #[test]
    fn message_left_with_only_split_off_calls_is_dropped() {
        let messages = [
            tool("x", "early result"),
            assistant("", "", vec![call("x", "read", "{}")]),
            user("next"),
        ];
        assert_eq!(
            wire(&messages),
            json!([
                {"role": "tool", "tool_call_id": "x", "content": "early result"},
                {"role": "user", "content": [{"type": "text", "text": "next"}]},
            ])
        );
    }

    #[test]
    fn message_with_text_keeps_text_when_every_call_is_split_off() {
        let messages = [
            tool("x", "early result"),
            assistant("Let me look.", "", vec![call("x", "read", "{}")]),
        ];
        assert_eq!(
            wire(&messages),
            json!([
                {"role": "tool", "tool_call_id": "x", "content": "early result"},
                {"role": "assistant", "content": "Let me look."},
            ])
        );
    }

    fn read_tool(description: Option<&str>) -> ToolDef {
        ToolDef {
            name: "read".into(),
            description: description.map(str::to_owned),
            parameters: json!({"type": "object"}),
        }
    }

    fn body_text(request: &ChatRequest, max_tokens: Option<u32>, stream: bool) -> String {
        let bytes = build_body(request, "m", max_tokens, stream, None).expect("body serializes");
        String::from_utf8(bytes).expect("body is UTF-8")
    }

    #[test]
    fn stream_body_has_wire_key_order_and_usage_option() {
        let request = ChatRequest {
            messages: vec![user("hi")],
            tools: vec![read_tool(Some("Read a file"))],
            tool_choice: Some(ToolChoice::Auto),
        };
        assert_eq!(
            body_text(&request, Some(131_072), true),
            concat!(
                r#"{"model":"m","max_tokens":131072,"#,
                r#""messages":[{"role":"user","content":[{"type":"text","text":"hi"}]}],"#,
                r#""tools":[{"type":"function","function":{"name":"read","description":"Read a file","parameters":{"type":"object"}}}],"#,
                r#""tool_choice":"auto","stream":true,"stream_options":{"include_usage":true}}"#,
            )
        );
    }

    #[test]
    fn extra_body_keys_follow_stream_options_in_stream_bodies_only() {
        let request = ChatRequest {
            messages: vec![user("hi")],
            ..ChatRequest::default()
        };
        let extra = json!({"timings_per_token": true});
        let extra = extra.as_object();
        let text = |stream| {
            let bytes = build_body(&request, "m", None, stream, extra).expect("body serializes");
            String::from_utf8(bytes).expect("body is UTF-8")
        };
        assert!(
            text(true)
                .ends_with(r#""stream_options":{"include_usage":true},"timings_per_token":true}"#),
            "{}",
            text(true)
        );
        assert!(
            !text(false).contains("timings_per_token"),
            "{}",
            text(false)
        );
    }

    #[test]
    fn non_stream_body_omits_stream_fields_and_empty_tools() {
        let request = ChatRequest {
            messages: vec![user("hi")],
            tools: vec![],
            tool_choice: Some(ToolChoice::Required),
        };
        assert_eq!(
            body_text(&request, None, false),
            r#"{"model":"m","messages":[{"role":"user","content":[{"type":"text","text":"hi"}]}]}"#
        );
    }

    #[test]
    fn tool_choice_wire_values() {
        let cases = [
            (ToolChoice::None, json!("none")),
            (ToolChoice::Required, json!("required")),
            (
                ToolChoice::Tool("read".into()),
                json!({"type": "function", "function": {"name": "read"}}),
            ),
        ];
        for (choice, expected) in cases {
            let request = ChatRequest {
                messages: vec![user("hi")],
                tools: vec![read_tool(None)],
                tool_choice: Some(choice),
            };
            let body: Value =
                serde_json::from_str(&body_text(&request, None, true)).expect("body parses back");
            assert_eq!(body["tool_choice"], expected);
            assert_eq!(
                body["tools"],
                json!([{"type": "function", "function": {"name": "read", "parameters": {"type": "object"}}}])
            );
        }
    }

    #[test]
    fn schema_refs_inline_and_defs_strip() {
        let schema = json!({
            "type": "object",
            "properties": {
                "a": {"$ref": "#/$defs/A"},
                "b": {"anyOf": [{"$ref": "#/definitions/B"}, {"type": "null"}]},
            },
            "$defs": {"A": {"type": "string"}},
            "definitions": {"B": {"type": "integer"}},
        });
        assert_eq!(
            inline_local_schema_refs(&schema),
            json!({
                "type": "object",
                "properties": {
                    "a": {"type": "string"},
                    "b": {"anyOf": [{"type": "integer"}, {"type": "null"}]},
                },
            })
        );
    }

    #[test]
    fn schema_ref_siblings_override_the_target() {
        let schema = json!({
            "properties": {"a": {"$ref": "#/$defs/A", "description": "mine"}},
            "$defs": {"A": {"type": "string", "description": "theirs"}},
        });
        assert_eq!(
            inline_local_schema_refs(&schema),
            json!({"properties": {"a": {"type": "string", "description": "mine"}}})
        );
    }

    #[test]
    fn schema_ref_cycle_becomes_empty_object() {
        let schema = json!({
            "$ref": "#/$defs/Node",
            "$defs": {"Node": {"type": "object", "properties": {"next": {"$ref": "#/$defs/Node"}}}},
        });
        assert_eq!(
            inline_local_schema_refs(&schema),
            json!({"type": "object", "properties": {"next": {}}})
        );
    }

    #[test]
    fn schema_ref_missing_target_keeps_siblings_or_empties() {
        let schema = json!({"properties": {
            "a": {"$ref": "#/$defs/Missing"},
            "b": {"$ref": "#/$defs/Missing", "description": "kept"},
        }});
        assert_eq!(
            inline_local_schema_refs(&schema),
            json!({"properties": {"a": {}, "b": {"description": "kept"}}})
        );
    }

    #[test]
    fn schema_ref_pointer_segments_decode_and_remote_refs_stay() {
        let schema = json!({
            "properties": {
                "a": {"$ref": "#/$defs/a~1b"},
                "b": {"$ref": "#/$defs/c~0d"},
                "c": {"$ref": "https://example.com/s.json"},
            },
            "$defs": {"a/b": {"type": "integer"}, "c~d": {"type": "boolean"}},
        });
        assert_eq!(
            inline_local_schema_refs(&schema),
            json!({"properties": {
                "a": {"type": "integer"},
                "b": {"type": "boolean"},
                "c": {"$ref": "https://example.com/s.json"},
            }})
        );
    }

    #[test]
    fn schema_json_schema_wrapper_unwraps() {
        let schema = json!({"jsonSchema": {"type": "object", "$defs": {}}});
        assert_eq!(inline_local_schema_refs(&schema), json!({"type": "object"}));
    }
}
