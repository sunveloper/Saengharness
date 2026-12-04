//! `POST /v1/web_search` on the cc-api socket: one Messages call with Anthropic's server tool
//! `web_search_20250305` (`allowed_callers: ["direct"]`, `max_uses` 1) on Haiku, then the
//! `web_search_tool_result` blocks flattened to `{title, url, snippet}` hits. The harness
//! `web_search` tool calls it first (docs/harness.md#web_search).

use serde_json::{Map, Value, json};

use super::cch;
use super::identity::{self, Session};

/// Harness `web_search` env names (`crates/harness` `tools::web_search::*_ENV`; the bot never
/// links the harness, `tests/web_search_env.rs` pins them equal).
pub const CC_URL_ENV: &str = "SAENGHARNESS_WEB_SEARCH_CC_URL";
pub const CC_KEY_ENV: &str = "SAENGHARNESS_WEB_SEARCH_CC_KEY";

/// Env for a harness turn's `web_search`: the cc-api
/// search URL + this thread's key when cc-api is on and serving (`bot_url` = the memory-API
/// socket). Empty = the harness searches with `surf` only (keyless).
pub fn harness_env(
    settings: &common::config::Settings,
    bot_url: Option<&str>,
    channel_id: u64,
) -> Vec<(String, String)> {
    let mut env = Vec::new();
    if let Some(url) =
        bot_url.filter(|_| settings.bool(common::config::keys::SAENGHARNESS_CLAUDE_CODE_API))
    {
        env.push((CC_URL_ENV.to_string(), format!("{url}/v1/web_search")));
        env.push((CC_KEY_ENV.to_string(), super::thread_key(channel_id)));
    }
    env
}

/// Cheapest model that carries the server tool; the search itself is billed per use.
pub const MODEL: &str = "claude-haiku-5-5";
pub const TOOL_TYPE: &str = "web_search_20250305";
const MAX_TOKENS: u64 = 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    pub query: String,
    pub allowed_domains: Vec<String>,
    pub blocked_domains: Vec<String>,
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default() // silent-ok: no domain list = no filter
}

/// The caller's body; `Err` = a one-line 400 reason.
pub fn parse_query(body: &Value) -> Result<Query, String> {
    let query = body
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|q| q.chars().count() >= 2)
        .ok_or("query (2+ chars) is required")?
        .to_string();
    Ok(Query {
        query,
        allowed_domains: strings(body.get("allowed_domains")),
        blocked_domains: strings(body.get("blocked_domains")),
    })
}

/// Signed upstream body in the CLI's field order. Anthropic refuses both domain lists at once,
/// so `allowed_domains` wins and `blocked_domains` is left to the caller's own filter.
pub fn build(q: &Query, session: &Session) -> String {
    let mut tool = Map::new();
    tool.insert("type".into(), json!(TOOL_TYPE));
    tool.insert("name".into(), json!("web_search"));
    tool.insert("max_uses".into(), json!(1));
    tool.insert("allowed_callers".into(), json!(["direct"]));
    if !q.allowed_domains.is_empty() {
        tool.insert("allowed_domains".into(), json!(q.allowed_domains));
    } else if !q.blocked_domains.is_empty() {
        tool.insert("blocked_domains".into(), json!(q.blocked_domains));
    }
    let prompt = format!(
        "Run exactly one web search for this query and then stop; do not answer it.\nQuery: {}",
        q.query
    );
    let mut body = Map::new();
    body.insert("model".into(), json!(MODEL));
    body.insert(
        "messages".into(),
        json!([{"role": "user", "content": [{"type": "text", "text": prompt}]}]),
    );
    body.insert(
        "system".into(),
        json!([
            {"type": "text", "text": identity::billing_line()},
            {"type": "text", "text": identity::SENTINEL}
        ]),
    );
    body.insert("tools".into(), json!([Value::Object(tool)]));
    body.insert("tool_choice".into(), json!({"type": "any"}));
    body.insert(
        "metadata".into(),
        json!({"user_id": session.user_id_json()}),
    );
    body.insert("max_tokens".into(), json!(MAX_TOKENS));
    body.insert("stream".into(), json!(false));
    cch::sign(&Value::Object(body).to_string())
}

/// Hits from a Messages response, or the upstream search error code.
pub fn results(response: &Value) -> Result<Vec<Value>, String> {
    let mut hits = Vec::new();
    let blocks = response
        .get("content")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default(); // silent-ok: a response without content has no hits
    for block in &blocks {
        if block.get("type").and_then(Value::as_str) != Some("web_search_tool_result") {
            continue;
        }
        match block.get("content") {
            Some(Value::Array(items)) => {
                for item in items {
                    let Some(url) = item.get("url").and_then(Value::as_str) else {
                        continue;
                    };
                    let title = item.get("title").and_then(Value::as_str).unwrap_or(url);
                    // The page excerpt only travels encrypted; the age is the one plain hint.
                    let snippet = item
                        .get("page_age")
                        .and_then(Value::as_str)
                        .map(|age| format!("page age: {age}"))
                        .unwrap_or_default(); // silent-ok: a hit without page_age keeps an empty snippet
                    hits.push(json!({"title": title, "url": url, "snippet": snippet}));
                }
            }
            Some(Value::Object(error)) => {
                let code = error
                    .get("error_code")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                return Err(format!("web search error: {code}"));
            }
            _ => {}
        }
    }
    Ok(hits)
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

    #[test]
    fn the_body_offers_one_direct_server_search_with_the_allowed_domains() {
        let q = parse_query(
            &json!({"query": " tokio watch ", "allowed_domains": ["docs.rs"],
                                    "blocked_domains": ["x.com"]}),
        )
        .unwrap();
        let body: Value = serde_json::from_str(&build(&q, &session())).unwrap();
        let keys: Vec<&String> = body.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "model",
                "messages",
                "system",
                "tools",
                "tool_choice",
                "metadata",
                "max_tokens",
                "stream"
            ]
        );
        assert_eq!(body["model"], MODEL);
        assert_eq!(
            body["tools"],
            json!([{"type": TOOL_TYPE, "name": "web_search", "max_uses": 1,
                    "allowed_callers": ["direct"], "allowed_domains": ["docs.rs"]}])
        );
        assert_eq!(body["system"][1]["text"], identity::SENTINEL);
        assert!(
            body["messages"][0]["content"][0]["text"]
                .as_str()
                .unwrap()
                .ends_with("Query: tokio watch")
        );
        let blocked_only =
            parse_query(&json!({"query": "ab", "blocked_domains": ["x.com"]})).unwrap();
        let body: Value = serde_json::from_str(&build(&blocked_only, &session())).unwrap();
        assert_eq!(body["tools"][0]["blocked_domains"], json!(["x.com"]));
        assert!(parse_query(&json!({"query": "a"})).is_err());
    }

    #[test]
    fn results_flatten_search_blocks_and_surface_errors() {
        let ok = json!({"content": [
            {"type": "server_tool_use", "id": "s1", "name": "web_search", "input": {"query": "q"}},
            {"type": "web_search_tool_result", "tool_use_id": "s1", "content": [
                {"type": "web_search_result", "url": "https://docs.rs/a", "title": "A", "encrypted_content": "zz", "page_age": "2 days ago"},
                {"type": "web_search_result", "url": "https://b.dev/", "encrypted_content": "zz"}
            ]},
            {"type": "text", "text": "done"}
        ]});
        assert_eq!(
            results(&ok).unwrap(),
            vec![
                json!({"title": "A", "url": "https://docs.rs/a", "snippet": "page age: 2 days ago"}),
                json!({"title": "https://b.dev/", "url": "https://b.dev/", "snippet": ""}),
            ]
        );
        let err = json!({"content": [{"type": "web_search_tool_result", "tool_use_id": "s1",
            "content": {"type": "web_search_tool_result_error", "error_code": "max_uses_exceeded"}}]});
        assert_eq!(
            results(&err).unwrap_err(),
            "web search error: max_uses_exceeded"
        );
        assert_eq!(
            results(&json!({"content": []})).unwrap(),
            Vec::<Value>::new()
        );
    }
}
