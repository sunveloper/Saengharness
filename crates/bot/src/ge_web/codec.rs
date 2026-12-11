//! Prompt codec (design D3): GE has no client tool declarations, so tools ride in the pasted text.
//! Pure logic: no browser, no HTTP, no logging. Every string emitted here is a prompt to a
//! backend LLM, so it is English only (AGENTS.md "Language of bot text").

use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// OpenAI chat-completions request; unknown fields are ignored.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub tools: Vec<Tool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Message {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub content: Option<Content>,
    #[serde(default)]
    pub tool_calls: Vec<MessageToolCall>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

/// `content`: a string or an array of `{type:"text", text}` parts.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Content {
    Text(String),
    Parts(Vec<Part>),
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Part {
    #[serde(default)]
    pub text: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MessageToolCall {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub function: MessageFunction,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct MessageFunction {
    #[serde(default)]
    pub name: String,
    /// JSON text, as OpenAI sends it.
    #[serde(default)]
    pub arguments: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Tool {
    #[serde(default)]
    pub function: ToolFunction,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ToolFunction {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub parameters: Option<Value>,
}

impl Message {
    /// Text of `content` (parts joined by a newline); empty when absent.
    pub fn text(&self) -> String {
        match &self.content {
            None => String::new(),
            Some(Content::Text(t)) => t.clone(),
            Some(Content::Parts(p)) => p
                .iter()
                .filter_map(|x| x.text.as_deref())
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }
}

/// What to paste into the GE chat for one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Send {
    /// Open a new GE chat first (the text is then the full first-turn prompt).
    pub new_chat: bool,
    pub text: String,
    /// Store this as the chat's sent-message count (`req.messages.len()`).
    pub new_sent_count: usize,
}

/// One tool call parsed from the model's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// `arguments` re-serialized as a JSON string (OpenAI shape).
    pub arguments_json: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parsed {
    /// Text outside tool_call blocks, trimmed; `None` when empty.
    pub content: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    /// Serde / shape message of the first bad block; the caller may send [`retry_prompt`] once.
    pub error: Option<String>,
    /// Serde message of a `tool_call` block repaired by taking its first JSON object (text after
    /// it dropped); the call is in `tool_calls`, `error` stays unset. The caller logs the raw answer.
    pub repaired: Option<String>,
}

const RULE: &str = "To call a tool, answer ONLY with one or more fenced blocks whose info string is `tool_call` \
and whose body is JSON of the form {\"name\": \"<tool name>\", \"arguments\": {<arguments object>}}. \
Write no other text in that answer. To answer without a tool, reply normally with no tool_call block.";

/// Short English reminder appended to every send (the web chat drifts from the first-turn rules).
pub const REMINDER: &str = "Reminder: call tools only with fenced `tool_call` blocks as the rule above says, \
with no other text after the JSON. End your final answer with the marker lines your instructions require. \
Reply in the language of the user's latest message.";

fn system_text(req: &Request) -> String {
    req.messages
        .iter()
        .filter(|m| m.role == "system" || m.role == "developer")
        .map(Message::text)
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn tool_spec(req: &Request) -> String {
    req.tools
        .iter()
        .map(|t| {
            let f = &t.function;
            let desc = f
                .description
                .as_deref()
                .and_then(|d| d.lines().find(|l| !l.trim().is_empty()))
                .unwrap_or("")
                .trim();
            let params = f
                .parameters
                .as_ref()
                .map(Value::to_string)
                .unwrap_or_else(|| "{}".into());
            format!("- {}: {}\n  parameters: {}", f.name, desc, params)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn cut(text: &str, max_chars: usize) -> String {
    let n = text.chars().count();
    if n <= max_chars {
        return text.to_string();
    }
    let head: String = text.chars().take(max_chars).collect();
    format!("{head}[... cut {} chars]", n - max_chars)
}

fn tool_result(m: &Message, max_chars: usize) -> String {
    format!(
        "<tool_result name=\"{}\" id=\"{}\">{}</tool_result>",
        m.name.as_deref().unwrap_or(""),
        m.tool_call_id.as_deref().unwrap_or(""),
        cut(&m.text(), max_chars)
    )
}

/// One non-system message as pasted text. `tag_roles` prefixes user/assistant turns (full history).
fn flatten(m: &Message, max_chars: usize, tag_roles: bool) -> String {
    match m.role.as_str() {
        "tool" => tool_result(m, max_chars),
        "assistant" => {
            let mut parts = vec![];
            let t = m.text();
            if !t.trim().is_empty() {
                parts.push(t);
            }
            for c in &m.tool_calls {
                let args: Value = serde_json::from_str(&c.function.arguments)
                    .unwrap_or_else(|_| Value::String(c.function.arguments.clone()));
                let body = serde_json::json!({"name": c.function.name, "arguments": args});
                parts.push(format!("```tool_call\n{body}\n```"));
            }
            let body = parts.join("\n");
            if tag_roles {
                format!("[assistant]\n{body}")
            } else {
                body
            }
        }
        _ if tag_roles => format!("[user]\n{}", m.text()),
        _ => m.text(),
    }
}

/// Full first-turn prompt: system text, tool spec, the calling rule, then the conversation so far.
pub fn render_first(req: &Request, max_result_chars: usize) -> String {
    let mut out: Vec<String> = vec![];
    let sys = system_text(req);
    if !sys.trim().is_empty() {
        out.push(sys);
    }
    if !req.tools.is_empty() {
        out.push(format!("Available tools:\n{}", tool_spec(req)));
        out.push(RULE.to_string());
    }
    let convo: Vec<&Message> = req
        .messages
        .iter()
        .filter(|m| m.role != "system" && m.role != "developer")
        .collect();
    let tag = convo.len() > 1;
    out.extend(convo.iter().map(|m| flatten(m, max_result_chars, tag)));
    out.push(REMINDER.to_string());
    out.join("\n\n")
}

/// Stable key of a conversation: SHA-256 hex of the system text and the first user message.
pub fn session_key(req: &Request) -> String {
    let first_user = req
        .messages
        .iter()
        .find(|m| m.role == "user")
        .map(Message::text)
        // silent-ok: no user message means an empty string in the key
        .unwrap_or_default();
    let mut h = Sha256::new();
    h.update(system_text(req).as_bytes());
    h.update([0u8]);
    h.update(first_user.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Decide what to paste. `sent_count` = messages already in the GE chat (0 = none). The next request
/// must hold our own answer (an assistant message) at index `sent_count`, then something new;
/// anything else (shrunk, edited, nothing new) opens a new chat with the full prompt.
pub fn plan_send(req: &Request, sent_count: usize, max_result_chars: usize) -> Send {
    let len = req.messages.len();
    let mut new_text: Vec<String> =
        if sent_count > 0 && sent_count < len && req.messages[sent_count].role == "assistant" {
            req.messages[sent_count..]
                .iter()
                .filter(|m| m.role != "assistant" && m.role != "system" && m.role != "developer")
                .map(|m| flatten(m, max_result_chars, false))
                .collect()
        } else {
            vec![]
        };
    if new_text.is_empty() {
        return Send {
            new_chat: true,
            text: render_first(req, max_result_chars),
            new_sent_count: len,
        };
    }
    new_text.push(REMINDER.to_string());
    Send {
        new_chat: false,
        text: new_text.join("\n\n"),
        new_sent_count: len,
    }
}

/// Split the model's answer into text and tool calls. A ```tool_call block (or a ```json block
/// holding exactly `name` + `arguments`) is a call; other fenced blocks stay in the content.
pub fn parse_answer(text: &str) -> Parsed {
    let mut out = Parsed::default();
    let mut content: Vec<&str> = vec![];
    // (info string, raw lines incl. fences) of the open block
    let mut open: Option<(String, Vec<&str>)> = None;
    for line in text.lines() {
        let t = line.trim();
        match open.as_mut() {
            None => {
                if let Some(info) = t.strip_prefix("```") {
                    open = Some((info.trim().to_ascii_lowercase(), vec![line]));
                } else {
                    content.push(line);
                }
            }
            Some((info, raw)) => {
                raw.push(line);
                if t == "```" {
                    let (info, raw) = (std::mem::take(info), std::mem::take(raw));
                    open = None;
                    finish_block(&info, &raw, &mut out, &mut content);
                }
            }
        }
    }
    if let Some((info, raw)) = open {
        // Unclosed block (truncated answer): judge it like a closed one.
        finish_block(&info, &raw, &mut out, &mut content);
    }
    let c = content.join("\n");
    let c = c.trim();
    out.content = (!c.is_empty()).then(|| c.to_string());
    out
}

fn finish_block<'a>(info: &str, raw: &[&'a str], out: &mut Parsed, content: &mut Vec<&'a str>) {
    let is_call = info == "tool_call";
    if !is_call && info != "json" {
        content.extend_from_slice(raw);
        return;
    }
    let closed = raw.len() > 1 && raw.last().is_some_and(|l| l.trim() == "```");
    let body = raw[1..raw.len() - usize::from(closed)].join("\n");
    let value = match serde_json::from_str::<Value>(&body) {
        Err(e) if is_call => match first_call_object(&body) {
            Some(v) => {
                out.repaired.get_or_insert_with(|| e.to_string());
                Ok(v)
            }
            None => Err(e),
        },
        r => r,
    };
    match value {
        Ok(Value::Object(o)) => {
            let shaped = o.len() == 2 && o.contains_key("name") && o.contains_key("arguments");
            if !is_call && !shaped {
                content.extend_from_slice(raw);
                return;
            }
            let Some(name) = o
                .get("name")
                .and_then(Value::as_str)
                .filter(|n| !n.is_empty())
            else {
                out.error
                    .get_or_insert_with(|| "tool_call JSON has no string field `name`".into());
                return;
            };
            let args = match o.get("arguments") {
                None | Some(Value::Null) => "{}".to_string(),
                Some(Value::String(s)) => s.clone(),
                Some(v) => v.to_string(),
            };
            out.tool_calls.push(ToolCall {
                id: format!("call_{}", out.tool_calls.len()),
                name: name.to_string(),
                arguments_json: args,
            });
        }
        Ok(_) if !is_call => content.extend_from_slice(raw),
        Ok(_) => {
            out.error
                .get_or_insert_with(|| "tool_call JSON is not an object".into());
        }
        Err(e) if is_call => {
            out.error.get_or_insert_with(|| e.to_string());
        }
        // silent-ok: a non-tool_call json fence is ordinary content, not an error
        Err(_) => content.extend_from_slice(raw),
    }
}

/// First JSON value of `body` when it is an object with a non-empty string `name` (D4 repair of
/// "trailing characters": the model wrote text or a second object after the call).
fn first_call_object(body: &str) -> Option<Value> {
    let first = serde_json::Deserializer::from_str(body)
        .into_iter::<Value>()
        .next()?;
    // silent-ok: a bad first value means no repair; the caller keeps the original serde error
    let v = first.ok()?;
    v.get("name")
        .and_then(Value::as_str)
        .is_some_and(|n| !n.is_empty())
        .then_some(v)
}

/// English retry message for a malformed `tool_call` block (sent once).
pub fn retry_prompt(error: &str) -> String {
    format!(
        "Your last answer contained a tool_call block that could not be parsed: {error}. \
Answer again. {RULE}"
    )
}
