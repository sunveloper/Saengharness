//! `SAENGHARNESS_OUTPUT` structured turn output (owner, t3-3): a per-thread schema
//! (`<session-dir>/output_schema.json`, `!output-schema`) makes every turn's final answer end
//! with one `SAENGHARNESS_OUTPUT {"data": {...}}` line. The bot validates `data` against the
//! schema, stores it as `<session-dir>/last_output.json`, shows a `📤` line on the job card and
//! queues marker feedback for the next turn when the line is missing or the types are wrong.
//! Doc: docs/output-schema.md.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// The marker line the final answer must end with.
pub const MARKER: &str = "SAENGHARNESS_OUTPUT";
/// The per-thread schema file, under [`crate::session::SessionStore::dir`].
pub const SCHEMA_FILE: &str = "output_schema.json";
/// The validated output of the last turn, under the same dir.
pub const LAST_FILE: &str = "last_output.json";
/// Keys a schema may name.
pub const MAX_KEYS: usize = 32;

/// The six JSON types a schema key names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ty {
    String,
    Number,
    Boolean,
    Array,
    Object,
    Any,
}

impl std::fmt::Display for Ty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Ty {
    /// The name the schema JSON and the expected-form string both use.
    pub fn as_str(self) -> &'static str {
        match self {
            Ty::String => "string",
            Ty::Number => "number",
            Ty::Boolean => "boolean",
            Ty::Array => "array",
            Ty::Object => "object",
            Ty::Any => "any",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "string" => Ty::String,
            "number" => Ty::Number,
            "boolean" => Ty::Boolean,
            "array" => Ty::Array,
            "object" => Ty::Object,
            "any" => Ty::Any,
            _ => return None,
        })
    }

    fn matches(self, value: &Value) -> bool {
        match self {
            Ty::String => value.is_string(),
            Ty::Number => value.is_number(),
            Ty::Boolean => value.is_boolean(),
            Ty::Array => value.is_array(),
            Ty::Object => value.is_object(),
            Ty::Any => true,
        }
    }
}

/// One schema key's type: a [`Ty`], plus `null` when written `<type>?` (owner 2026-11-23).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spec {
    pub ty: Ty,
    pub nullable: bool,
}

impl std::fmt::Display for Spec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.ty, if self.nullable { "?" } else { "" })
    }
}

impl Spec {
    /// `string` / `number?` ...; `any?` is refused (`any` already takes `null`).
    fn parse(s: &str) -> Option<Self> {
        let (name, nullable) = match s.strip_suffix('?') {
            Some(name) => (name, true),
            None => (s, false),
        };
        let ty = Ty::parse(name)?;
        (!(nullable && ty == Ty::Any)).then_some(Spec { ty, nullable })
    }

    fn matches(self, value: &Value) -> bool {
        (self.nullable && value.is_null()) || self.ty.matches(value)
    }
}

/// A validated schema: key → type, ordered by key so the prompt block is stable.
pub type Schema = BTreeMap<String, Spec>;

/// Parses the command's `<json>` argument: a flat object whose values are the six type
/// literals only, each optionally suffixed `?` (also takes `null`; not `any?`). `Err` names the problem.
pub fn parse_schema(text: &str) -> Result<Schema, String> {
    let value: Value =
        serde_json::from_str(text.trim()).map_err(|e| format!("not valid JSON ({e})"))?;
    let Value::Object(map) = value else {
        return Err("an object {\"key\": \"<type>\"}".to_owned());
    };
    if map.is_empty() {
        return Err("at least one key".to_owned());
    }
    if map.len() > MAX_KEYS {
        return Err(format!("at most {MAX_KEYS} keys, got {}", map.len()));
    }
    let mut schema = BTreeMap::new();
    for (key, value) in map {
        let Value::String(t) = &value else {
            return Err(format!("\"{key}\": the value is a type name string"));
        };
        let ty = Spec::parse(t).ok_or_else(|| {
            format!(
                "\"{key}\": unknown type \"{t}\" (string|number|boolean|array|object|any, `?` suffix = or null)"
            )
        })?;
        schema.insert(key, ty);
    }
    Ok(schema)
}

/// `<session-dir>/output_schema.json`.
pub fn schema_path(dir: &Path) -> PathBuf {
    dir.join(SCHEMA_FILE)
}

/// `<session-dir>/last_output.json`.
pub fn last_output_path(dir: &Path) -> PathBuf {
    dir.join(LAST_FILE)
}

/// Stores the schema (pretty, so the owner can read the file).
pub fn store_schema(dir: &Path, schema: &Schema) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(&schema_value(schema)).map_err(|e| e.to_string())?;
    std::fs::write(schema_path(dir), json).map_err(|e| e.to_string())
}

/// Removes the schema file; `false` when there was none.
pub fn clear_schema(dir: &Path) -> bool {
    std::fs::remove_file(schema_path(dir)).is_ok()
}

/// The thread's schema; `None` when unset or unreadable (WARN logged by the caller).
pub fn load_schema(dir: &Path) -> Option<Schema> {
    let text = std::fs::read_to_string(schema_path(dir)).ok()?;
    match parse_schema(&text) {
        Ok(schema) => Some(schema),
        Err(error) => {
            tracing::warn!(path = %schema_path(dir).display(), %error, "output-schema: stored schema unreadable");
            None
        }
    }
}

/// The schema as a compact JSON object (`{"count": "number"}`) for the command reply.
pub fn schema_value(schema: &Schema) -> serde_json::Value {
    schema
        .iter()
        .map(|(k, t)| (k.clone(), Value::String(t.to_string())))
        .collect()
}

/// The per-turn prompt block (English only); the answer must end with the marker line.
pub fn block(schema: &Schema) -> String {
    let keys = schema
        .iter()
        .map(|(k, t)| match t.nullable {
            true => format!("  - \"{k}\": {t} (or null)"),
            false => format!("  - \"{k}\": {t}"),
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "[Structured output — this turn must end with a machine-readable data line]\n\
End the final answer with exactly one line, nothing after it:\n\
{MARKER} {{\"data\": {{...}}}}\n\
The data object carries exactly these keys with these JSON types:\n\
{keys}"
    )
}

/// The exact form the marker feedback names for this schema (the `GATE_FORM` pattern:
/// plain quotes, the line as it must be written).
pub fn expected_form(schema: &Schema) -> String {
    let keys = schema
        .iter()
        .map(|(k, t)| format!("\"{k}\": {t}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("{MARKER} {{\"data\": {{{keys}}}}}")
}

/// The rest of `line` after a leading marker (any case), past markdown wrappers
/// (`` ` `` `*` `>` `-` and spaces); `None` when the line does not START with the marker, so
/// prose that names the marker mid-sentence is no data line (owner 2026-11-23).
fn after_marker(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(|c: char| c.is_whitespace() || "`*>-".contains(c));
    let head = rest.get(..MARKER.len())?;
    head.eq_ignore_ascii_case(MARKER)
        .then(|| &rest[MARKER.len()..])
}

/// The last line of `text` that starts with the marker; `(line index, trimmed line)`.
/// The block asks for the final line, so the last match wins.
pub fn marker_line(text: &str) -> Option<(usize, String)> {
    let lines: Vec<&str> = text.lines().collect();
    lines
        .iter()
        .enumerate()
        .rev()
        .find(|(_, line)| after_marker(line).is_some())
        .map(|(i, line)| (i, line.trim().to_owned()))
}

/// The JSON after the marker in `line`; `{"data": {...}}` at top level.
fn data_of(line: &str) -> Option<Map<String, Value>> {
    let json = memory::curated::json_object_after(after_marker(line)?)?;
    let data = json.get("data")?;
    data.as_object().cloned()
}

/// Validates `data` against `schema`: exactly the schema's keys, matching JSON types
/// (`any` takes anything). `Err` names the first problem.
pub fn validate(data: &Map<String, Value>, schema: &Schema) -> Result<(), String> {
    for key in schema.keys() {
        if !data.contains_key(key) {
            return Err(format!("missing key \"{key}\""));
        }
    }
    for (key, value) in data {
        let Some(ty) = schema.get(key) else {
            return Err(format!("unknown key \"{key}\" (exactly the schema's keys)"));
        };
        if !ty.matches(value) {
            return Err(format!("\"{key}\": expected {ty}, got {}", type_of(value)));
        }
    }
    Ok(())
}

fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// The turn's structured output: finds the marker line in `reply`, validates `data` against
/// `schema`; on success the json of `data`; `Err` carries the problem.
pub fn take(reply: &str, schema: &Schema) -> Result<String, String> {
    let Some((_, line)) = marker_line(reply) else {
        return Err(format!(
            "no {MARKER} line (the final answer must end with one)"
        ));
    };
    let Some(data) = data_of(&line) else {
        return Err(format!("not readable as {{\"data\": {{...}}}}: {line}"));
    };
    validate(&data, schema)?;
    Ok(Value::Object(data).to_string())
}

/// Strips every marker line (a line starting with the marker) from what Discord shows, so an
/// earlier stray marker line the last-line rule skipped is never shown either; prose that only
/// names the marker stays.
pub fn strip(reply: &str) -> String {
    reply
        .lines()
        .filter(|l| after_marker(l).is_none())
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

/// What the post-turn step did with one reply ([`post_turn`]).
#[derive(Debug, PartialEq, Eq)]
pub enum PostTurn {
    /// No schema set: the reply passes untouched.
    NoSchema,
    /// Validated and written to `last_output.json`: the shown reply (marker lines stripped)
    /// and the schema's key count for the card line.
    Stored { shown: String, keys: usize },
    /// Validated but `last_output.json` was not written: the reply stays as it was.
    WriteFailed { error: String },
    /// Missing or invalid: the feedback pair `(got, form)`, the problem, and whether an older
    /// `last_output.json` was removed.
    Rejected {
        problem: String,
        got: String,
        form: String,
        dropped: bool,
    },
}

/// The whole post-turn step for one non-error reply, all file work in one blocking call (the
/// caller runs it in `spawn_blocking`; jobs.rs logs the outcome with the job id).
pub fn post_turn(dir: &Path, reply: &str) -> PostTurn {
    let Some(schema) = load_schema(dir) else {
        return PostTurn::NoSchema;
    };
    match take(reply, &schema) {
        Ok(json) => match std::fs::write(last_output_path(dir), &json) {
            Ok(()) => PostTurn::Stored {
                shown: strip(reply),
                keys: schema.len(),
            },
            Err(error) => PostTurn::WriteFailed {
                error: error.to_string(),
            },
        },
        Err(problem) => {
            let got = match marker_line(reply) {
                Some((_, line)) => line,
                None => reply
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or_default() // silent-ok: empty reply has no line to quote; the empty got is the feedback
                    .trim()
                    .to_owned(),
            };
            PostTurn::Rejected {
                problem,
                got,
                form: expected_form(&schema),
                // The older turn's values must not read as this turn's (goal loop).
                dropped: drop_last_output(dir),
            }
        }
    }
}

/// The job card's extra line for a stored output (`📤 3 keys`; card text is emoji + numbers).
pub fn card_line(keys: usize) -> String {
    format!("📤 {keys} keys")
}

/// Removes `last_output.json` after a rejected turn, so an older turn's values never read as the
/// last turn's; `true` when a file was removed. A failed removal (other than not-found) WARNs.
pub fn drop_last_output(dir: &Path) -> bool {
    match std::fs::remove_file(last_output_path(dir)) {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            tracing::warn!(path = %last_output_path(dir).display(), %error, next = "the goal loop may read the older output", "output-schema: stale last_output not removed");
            false
        }
    }
}

/// The goal loop prompt's tail: the last turn's validated output verbatim, so the acceptance
/// evaluation can check it; `""` without a file or without a schema still set (a cleared
/// schema's leftover file is no evidence; docs/output-schema.md#goal-wiring).
pub fn goal_output_block(dir: &Path) -> String {
    if !schema_path(dir).is_file() {
        return String::new();
    }
    match std::fs::read_to_string(last_output_path(dir)) {
        Ok(json) if !json.trim().is_empty() => {
            format!(
                "\n\nValidated structured output of the last turn (last_output.json):\n{}",
                json.trim()
            )
        }
        Ok(_) => String::new(),
        Err(_) => String::new(), // silent-ok: no file yet (or unreadable) means no output to evaluate; nothing to chain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Schema {
        parse_schema(r#"{"name": "string", "count": "number", "ok": "boolean"}"#).unwrap()
    }

    #[test]
    fn parse_accepts_the_six_types_and_stores_pretty() {
        let s = schema();
        assert_eq!(
            s.get("ok"),
            Some(&Spec {
                ty: Ty::Boolean,
                nullable: false
            })
        );
        let dir = tempfile::tempdir().unwrap();
        assert!(load_schema(dir.path()).is_none());
        store_schema(dir.path(), &s).unwrap();
        assert_eq!(load_schema(dir.path()), Some(s));
        assert!(clear_schema(dir.path()));
        assert!(!clear_schema(dir.path()));
    }

    #[test]
    fn parse_refuses_bad_input() {
        for (text, why) in [
            ("[]", "object"),
            ("{}", "at least one"),
            (r#"{"a": "text"}"#, "unknown type"),
            (r#"{"a": 1}"#, "type name string"),
            ("not json", "not valid JSON"),
        ] {
            let err = parse_schema(text).unwrap_err();
            assert!(err.contains(why), "{text}: {err}");
        }
        assert!(parse_schema(r#"{"a": "string", "b": "any"}"#).is_ok());
    }

    #[test]
    fn validate_checks_keys_and_types() {
        let s = schema();
        let data = |json: &str| {
            serde_json::from_str::<Value>(json)
                .unwrap()
                .as_object()
                .unwrap()
                .clone()
        };
        assert!(validate(&data(r#"{"name":"x","count":2,"ok":true}"#), &s).is_ok());
        let miss = validate(&data(r#"{"name":"x","ok":true}"#), &s).unwrap_err();
        assert!(miss.contains("missing key \"count\""), "{miss}");
        let wrong = validate(&data(r#"{"name":"x","count":2,"ok":"yes"}"#), &s).unwrap_err();
        assert!(
            wrong.contains("\"ok\": expected boolean, got string"),
            "{wrong}"
        );
        let extra = validate(&data(r#"{"name":"x","count":2,"ok":true,"z":1}"#), &s).unwrap_err();
        assert!(extra.contains("unknown key \"z\""), "{extra}");
    }

    #[test]
    fn take_reads_the_last_marker_line_and_strip_removes_every_one() {
        let s = parse_schema(r#"{"count": "number"}"#).unwrap();
        let reply = "worked\nSAENGHARNESS_OUTPUT first bad {\"data\": {\"count\": \"x\"}}\nfinal\nSAENGHARNESS_OUTPUT {\"data\": {\"count\": 3}}";
        let json = take(reply, &s).unwrap();
        assert_eq!(json, r#"{"count":3}"#);
        assert_eq!(strip(reply), "worked\nfinal");
        let bad = take("nothing here", &s).unwrap_err();
        assert!(bad.contains("no SAENGHARNESS_OUTPUT"), "{bad}");
        let case = take("SAENGHARNESS_output {\"data\": {\"count\": 1}}", &s).unwrap();
        assert_eq!(case, r#"{"count":1}"#);
    }

    /// Only a line that starts with the marker is the data line: prose that names the marker
    /// mid-sentence is neither read nor stripped (owner 2026-11-23, t3-3 audit).
    #[test]
    fn prose_naming_the_marker_is_not_a_marker_line() {
        let s = parse_schema(r#"{"count": "number"}"#).unwrap();
        let reply = "I will end with the SAENGHARNESS_OUTPUT line as asked.
SAENGHARNESS_OUTPUT {\"data\": {\"count\": 2}}
the SAENGHARNESS_OUTPUT rule is met";
        assert_eq!(take(reply, &s).unwrap(), r#"{"count":2}"#);
        assert_eq!(
            strip(reply),
            "I will end with the SAENGHARNESS_OUTPUT line as asked.
the SAENGHARNESS_OUTPUT rule is met"
        );
        let prose = take("see the SAENGHARNESS_OUTPUT docs", &s).unwrap_err();
        assert!(prose.contains("no SAENGHARNESS_OUTPUT"), "{prose}");
        // Markdown wrappers in front of the marker still count.
        assert_eq!(
            take("`SAENGHARNESS_OUTPUT {\"data\": {\"count\": 1}}`", &s).unwrap(),
            r#"{"count":1}"#
        );
    }

    /// `<type>?` accepts `null` too; the bare type does not (owner 2026-11-23, t3-3 audit).
    #[test]
    fn a_nullable_type_takes_null() {
        let s = parse_schema(r#"{"pr": "number?", "ok": "boolean"}"#).unwrap();
        assert_eq!(
            take(
                r#"SAENGHARNESS_OUTPUT {"data": {"pr": null, "ok": true}}"#,
                &s
            )
            .unwrap(),
            r#"{"pr":null,"ok":true}"#
        );
        assert!(take(r#"SAENGHARNESS_OUTPUT {"data": {"pr": 7, "ok": true}}"#, &s).is_ok());
        let bad = take(r#"SAENGHARNESS_OUTPUT {"data": {"pr": 1, "ok": null}}"#, &s).unwrap_err();
        assert!(bad.contains("\"ok\": expected boolean, got null"), "{bad}");
        assert_eq!(
            schema_value(&s).to_string(),
            r#"{"ok":"boolean","pr":"number?"}"#
        );
        assert_eq!(
            expected_form(&s),
            r#"SAENGHARNESS_OUTPUT {"data": {"ok": boolean, "pr": number?}}"#
        );
        assert!(
            block(&s).contains("- \"pr\": number? (or null)"),
            "{}",
            block(&s)
        );
        assert!(
            parse_schema(r#"{"a": "any?"}"#)
                .unwrap_err()
                .contains("unknown type")
        );
    }

    /// No schema = no goal block, even with a `last_output.json` left from before the clear.
    #[test]
    fn the_goal_block_needs_the_schema_still_set() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(last_output_path(dir.path()), r#"{"count":3}"#).unwrap();
        assert_eq!(goal_output_block(dir.path()), "");
        store_schema(dir.path(), &parse_schema(r#"{"count": "number"}"#).unwrap()).unwrap();
        assert!(goal_output_block(dir.path()).ends_with(r#"{"count":3}"#));
        assert!(drop_last_output(dir.path()));
        assert!(!drop_last_output(dir.path()), "nothing left to drop");
        assert_eq!(goal_output_block(dir.path()), "");
        // A directory in the file's place cannot be removed as a file: WARN, false.
        std::fs::create_dir(last_output_path(dir.path())).unwrap();
        assert!(!drop_last_output(dir.path()));
    }

    #[test]
    fn the_block_and_form_name_the_schema() {
        let s = schema();
        let b = block(&s);
        assert!(b.starts_with("[Structured output"), "{b}");
        assert!(b.ends_with("- \"ok\": boolean"), "{b}");
        let form = expected_form(&s);
        assert_eq!(
            form,
            r#"SAENGHARNESS_OUTPUT {"data": {"count": number, "name": string, "ok": boolean}}"#
        );
        assert_eq!(card_line(3), "📤 3 keys");
    }
}
