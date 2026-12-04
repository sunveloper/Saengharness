//! OpenAI chat-completion shapes the proxies emit (docs/api-proxy.md#openai). Key order is part
//! of the wire (`serde_json` `preserve_order`): id, object, created, model, choices[, usage].

use serde_json::{Value, json};

pub fn now_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

/// One streamed `chat.completion.chunk` with a single choice.
pub fn chunk(id: &str, model: &str, delta: Value, finish: Option<&str>) -> Value {
    json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": now_secs(),
        "model": model,
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": finish,
        }],
    })
}

/// The base `usage` object; callers add their `*_details`.
pub fn usage(prompt: u64, completion: u64) -> Value {
    json!({
        "prompt_tokens": prompt,
        "completion_tokens": completion,
        "total_tokens": prompt + completion,
    })
}

/// One whole `chat.completion` for a non-streaming caller.
pub fn completion(id: &str, model: &str, message: Value, finish: &str, usage: Value) -> Value {
    json!({
        "id": id,
        "object": "chat.completion",
        "created": now_secs(),
        "model": model,
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": finish,
        }],
        "usage": usage,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(value: &Value) -> Vec<&str> {
        value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect()
    }

    #[test]
    fn a_chunk_keeps_the_wire_key_order_and_a_null_finish() {
        let out = chunk("chatcmpl", "m", json!({"content": "hi"}), None);
        assert_eq!(keys(&out), ["id", "object", "created", "model", "choices"]);
        assert_eq!(out["object"], "chat.completion.chunk");
        assert_eq!(
            keys(&out["choices"][0]),
            ["index", "delta", "finish_reason"]
        );
        assert_eq!(out["choices"][0]["finish_reason"], Value::Null);
        assert_eq!(out["choices"][0]["delta"]["content"], "hi");
        let done = chunk("chatcmpl", "m", json!({}), Some("stop"));
        assert_eq!(done["choices"][0]["finish_reason"], "stop");
    }

    #[test]
    fn usage_sums_prompt_and_completion() {
        assert_eq!(
            usage(11, 3),
            json!({"prompt_tokens": 11, "completion_tokens": 3, "total_tokens": 14})
        );
        assert_eq!(
            keys(&usage(0, 0)),
            ["prompt_tokens", "completion_tokens", "total_tokens"]
        );
    }

    #[test]
    fn a_completion_carries_one_choice_and_the_usage_last() {
        let out = completion(
            "chatcmpl-x",
            "m",
            json!({"role": "assistant"}),
            "tool_calls",
            usage(1, 2),
        );
        assert_eq!(
            keys(&out),
            ["id", "object", "created", "model", "choices", "usage"]
        );
        assert_eq!(out["object"], "chat.completion");
        assert_eq!(out["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(out["usage"]["total_tokens"], 3);
    }
}
