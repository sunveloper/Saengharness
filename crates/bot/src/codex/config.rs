//! Tool trimming for `codex app-server` with the CLI's own config keys only (design G5): the
//! `config` object sent in `thread/start` / `thread/resume`, and the `-c key=value` argv.
//! Pure functions over plain values; the config keys that feed them are read by the caller.

use serde_json::{Map, Value, json};

/// Dotted keys always sent (openbot's normal agent thread): features the bot cannot serve off,
/// reasoning summaries on.
pub const DEFAULTS: [(&str, &str); 6] = [
    ("features.goals", "false"),
    ("features.request_permissions_tool", "false"),
    ("features.tool_suggest", "false"),
    ("features.recommended_plugins", "false"),
    // The bot cannot answer `item/tool/requestUserInput`.
    ("tools.experimental_request_user_input.enabled", "false"),
    ("model_reasoning_summary", "\"auto\""),
];

/// `web_search` when the setting is blank.
pub const DEFAULT_WEB_SEARCH: &str = "live";

/// Set `key` (dotted path) in `obj`, creating nested objects; a non-object on the path is
/// replaced.
pub fn set_dotted(obj: &mut Map<String, Value>, key: &str, value: Value) {
    match key.split_once('.') {
        None => {
            obj.insert(key.to_string(), value);
        }
        Some((head, rest)) => {
            let child = obj
                .entry(head.to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if !child.is_object() {
                *child = Value::Object(Map::new());
            }
            if let Value::Object(m) = child {
                set_dotted(m, rest, value);
            }
        }
    }
}

/// The thread `config` object: [`DEFAULTS`], `web_search` (`live` when blank, else the value
/// as given: `live` | `disabled`), and `features.<name> = false` per disabled feature (blank
/// names skipped). Dotted keys become nested objects.
pub fn thread_config(web_search: &str, disabled_features: &[String]) -> Value {
    let mut obj = Map::new();
    for (key, raw) in DEFAULTS {
        let value = serde_json::from_str(raw).unwrap_or_else(|_| json!(raw));
        set_dotted(&mut obj, key, value);
    }
    let web = match web_search.trim() {
        "" => DEFAULT_WEB_SEARCH,
        w => w,
    };
    obj.insert("web_search".into(), json!(web));
    for name in disabled_features.iter().map(|f| f.trim()) {
        if !name.is_empty() {
            set_dotted(&mut obj, &format!("features.{name}"), json!(false));
        }
    }
    Value::Object(obj)
}

/// argv after the exe: one `-c <override>` per non-blank override (verbatim; the CLI parses the
/// value as TOML), then `app-server`.
pub fn command_args(overrides: &[String]) -> Vec<String> {
    let mut args = Vec::new();
    for o in overrides.iter().map(|o| o.trim()) {
        if !o.is_empty() {
            args.push("-c".to_string());
            args.push(o.to_string());
        }
    }
    args.push("app-server".to_string());
    args
}
