//! agy `--output-format stream-json` parsing and transcript reading.
//! Usage = sum of DONE `step_update.usage` (the `result.usage` is cumulative per conversation,
//! so it is not the turn's usage).
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Reply when agy sent nothing at all.
pub fn no_reply() -> &'static str {
    crate::t!(th: "(Gemini ไม่ส่งข้อความอะไรกลับมา)", en: "(Gemini sent no reply)")
}
/// Prefix of every error reply; `should_forget_conversation` keys on it.
pub const ERROR_PREFIX: &str = "⚠️ Gemini error:";

/// Token usage of one turn (the job's usage record).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub thinking_tokens: u64,
    pub cache_read_tokens: u64,
    pub total_tokens: u64,
}

impl Usage {
    fn add(&mut self, v: &Value) {
        let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        self.input_tokens += n("input_tokens");
        self.output_tokens += n("output_tokens");
        self.thinking_tokens += n("thinking_tokens");
        self.cache_read_tokens += n("cache_read_tokens");
        self.total_tokens += n("total_tokens");
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamResult {
    pub text: String,
    /// None when no DONE step carried usage.
    pub usage: Option<Usage>,
    pub conversation_id: Option<String>,
}

/// JSON objects of an NDJSON text; blank, torn and non-object lines are skipped.
pub(crate) fn objects(text: &str) -> impl Iterator<Item = serde_json::Map<String, Value>> + '_ {
    text.lines()
        .filter_map(|line| match serde_json::from_str(line.trim()) {
            Ok(Value::Object(m)) => Some(m),
            _ => None,
        })
}

fn non_empty_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Reply text, this turn's usage and the conversation id of one agy run.
/// With a `result` event: its trimmed `response`, else `⚠️ Gemini error: {error}`, else
/// `NO_REPLY`. Without one (run cut): the streamed `agent_response` deltas, else
/// `⚠️ Gemini error:\n{stderr}`, else the raw stdout, else `NO_REPLY`.
pub fn parse_stream_result(stdout: &str, stderr: &str) -> StreamResult {
    let mut parts = String::new();
    let mut result: Option<serde_json::Map<String, Value>> = None;
    let mut conv: Option<String> = None;
    let mut usage: Option<Usage> = None;
    for event in objects(stdout) {
        match event.get("event").and_then(Value::as_str) {
            Some("init") => conv = non_empty_str(event.get("conversation_id")).or(conv),
            Some("step_update") => {
                let Some(step) = event.get("step_update").and_then(Value::as_object) else {
                    continue;
                };
                if step.get("step_type").and_then(Value::as_str) == Some("agent_response")
                    && let Some(delta) = step.get("text_delta").and_then(Value::as_str)
                {
                    parts.push_str(delta);
                }
                if step.get("state").and_then(Value::as_str) == Some("DONE")
                    && let Some(u) = step.get("usage").filter(|u| u.is_object())
                {
                    usage.get_or_insert_default().add(u);
                }
            }
            Some("result") => {
                result = event.get("result").and_then(Value::as_object).cloned();
                if let Some(r) = &result {
                    conv = non_empty_str(r.get("conversation_id")).or(conv);
                }
            }
            _ => {}
        }
    }
    let text = match result {
        Some(r) => {
            let field = |k: &str| {
                r.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string()
            };
            let (response, error) = (field("response"), field("error"));
            // A run that errored mid-way but still answered keeps the answer.
            if !response.is_empty() {
                response
            } else if !error.is_empty() {
                format!("{ERROR_PREFIX} {error}")
            } else {
                no_reply().to_string()
            }
        }
        None => {
            let partial = parts.trim();
            if !partial.is_empty() {
                partial.to_string()
            } else if !stderr.trim().is_empty() {
                format!("{ERROR_PREFIX}\n{}", stderr.trim())
            } else if !stdout.trim().is_empty() {
                stdout.trim().to_string()
            } else {
                no_reply().to_string()
            }
        }
    };
    StreamResult {
        text,
        usage,
        conversation_id: conv,
    }
}

/// Reply text only (the recovery path).
pub fn parse_result(stdout: &str, stderr: &str) -> String {
    parse_stream_result(stdout, stderr).text
}

/// `<brain>/<id>/.system_generated/logs/transcript_full.jsonl`; never `transcript.jsonl`,
/// which truncates entries over ~4 KiB.
pub fn transcript_path(brain_dir: &Path, conversation_id: &str) -> PathBuf {
    brain_dir
        .join(conversation_id)
        .join(".system_generated")
        .join("logs")
        .join("transcript_full.jsonl")
}

/// Transcript entries; a torn line (agy mid-write) or a missing file reads as nothing.
pub fn read_transcript(path: &Path) -> Vec<Value> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    objects(&String::from_utf8_lossy(&bytes))
        .map(Value::Object)
        .collect()
}
