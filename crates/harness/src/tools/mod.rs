// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Tool seam of the agent loop plus the shared argument helpers every tool uses.
//! Rules: docs/harness.md#tools.

pub mod agents;
pub mod background;
pub mod browser;
pub mod edit;
pub mod editor_lock;
pub mod file_tree;
pub mod files;
pub mod ignore;
pub mod image;
pub mod listing;
pub mod merge;
pub mod notebook;
pub mod paths;
pub mod request_tool;
pub mod role_guide;
pub mod search;
pub mod session_tools;
pub mod shell;
pub mod sub_agent_models;
pub mod surf;
pub mod terminal;
pub mod web;
pub mod web_search;
pub mod worktree;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use common::llm::ToolDef;
use futures_util::future::BoxFuture;
use serde_json::Value;

use crate::log::{Level, Logger};

/// What a tool may touch: the turn's working dir, session dir and the read allow-list.
#[derive(Debug, Clone)]
pub struct ToolCtx {
    pub cwd: PathBuf,
    pub session_dir: PathBuf,
    pub read_allow: Vec<PathBuf>,
    pub read_allow_all: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolError {
    /// Bad arguments (`Invalid parameters for <tool>:\n- path: msg`): an error event and a
    /// `<system>Error during tool call ...` note, no tool result; the loop takes another step.
    Invalid(String),
    /// The handler failed: tool result `Error: tool `<name>` crashed: <reason>` plus an error event.
    Crash(String),
}

pub trait Tool: Send + Sync {
    fn def(&self) -> ToolDef;
    /// Top-level keys taken beyond the schema's `properties` (lenient aliases the tool rewrites);
    /// see [`unrecognized_keys`].
    fn aliases(&self) -> &'static [&'static str] {
        &[]
    }
    /// The output may be a parts array (`[{type:json,value}, {type:media,data,mediaType}...]`):
    /// the loop sends the json part as the tool message and each picture after it
    /// ([`image::split_output`]). `read_files` and image-returning host tools.
    fn media(&self) -> bool {
        false
    }
    /// A hand-written valid input for a tool whose schema alone misleads; `None` = derive it from
    /// the schema ([`example_hint`]).
    fn example(&self) -> Option<Value> {
        None
    }
    /// `input` is always a JSON object.
    fn call<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>>;
}

/// Tools have no host: log lines go to stderr in the harness log format.
#[track_caller]
pub(crate) fn log(level: Level, msg: &str, fields: Value) {
    Logger::from_env().stderr(level, msg, Some(fields));
}

/// Builds the host's in-process tools (the bin's bot adapters: memory, subagent, ...).
pub type HostTools = Box<dyn Fn() -> Vec<Box<dyn Tool>> + Send + Sync>;

static HOST_TOOLS: OnceLock<HostTools> = OnceLock::new();

/// Installs the host tools [`all`] appends; `false` = already installed (kept as is).
pub fn set_host_tools(tools: HostTools) -> bool {
    HOST_TOOLS.set(tools).is_ok()
}

/// Every built-in tool for a session rooted at `cwd`, then the host tools. The `browser` tool
/// only exists for agent `browser` ([`crate::agent::BROWSER_AGENT`]).
pub fn all(cwd: &Path, home: Option<&Path>) -> Vec<Box<dyn Tool>> {
    // This run's own `--agent`, nested or not: a `browser` sub-agent is the one that needs
    // the tool (an empty id here once hid it from every browser sub-agent, 2026-11-01).
    all_for(cwd, home, &agents::parent_id())
}

/// Env: csv of the tool bundles the owner unlocked for this thread with `!tool on` (bot
/// `SessionStore::get_tools`). Only the main agent gets them; see [`UNLOCKABLE`].
pub const UNLOCKED_ENV: &str = "SAENGHARNESS_UNLOCKED_TOOLS";

/// The bundles `!tool on` offers (owner 2026-11-06): one name each, several tools behind it.
/// `browser` = `browser` (every action, base + extra) + `browser_setup`; `roblox` = the Roblox
/// Studio MCP tools (host tools, bin `harness_builtins`; owner 2026-11-07). `schedule_wakeup` is a
/// base host tool again (owner 2026-11-09: every wakeup waits for the owner's confirm card).
pub const UNLOCKABLE: &[&str] = &["browser", "roblox"];

/// The known bundle names in `csv`, lowercased, deduped, in [`UNLOCKABLE`] order.
pub fn parse_unlocked(csv: &str) -> Vec<String> {
    let picked: Vec<String> = csv
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    UNLOCKABLE
        .iter()
        .filter(|u| picked.iter().any(|p| p == *u))
        .map(|u| u.to_string())
        .collect()
}

/// [`all`] for an explicit agent id (the testable seam); unlocked bundles from [`UNLOCKED_ENV`]
/// for the main agent only (a sub-agent keeps its own list).
pub fn all_for(cwd: &Path, home: Option<&Path>, agent_id: &str) -> Vec<Box<dyn Tool>> {
    let nested = agents::nested();
    let unlocked = if nested {
        Vec::new()
    } else {
        parse_unlocked(&std::env::var(UNLOCKED_ENV).unwrap_or_default()) // silent-ok: unset = nothing unlocked
    };
    let ask_keys = if nested {
        Vec::new()
    } else {
        crate::approval::parse_keys(
            &std::env::var(crate::approval::APPROVAL_TOOLS_ENV).unwrap_or_default(), // silent-ok: unset = no ask-tier key
        )
    };
    if !unlocked.is_empty() {
        log(
            Level::Info,
            "tools: unlocked bundles",
            serde_json::json!({"agent": agent_id, "bundles": unlocked}),
        );
    }
    all_with_requestable(cwd, home, agent_id, &unlocked, &ask_keys)
}

/// The built-in tools [`all_with`] adds for an unlocked bundle `name`: `browser` = `browser` +
/// `browser_setup`. `roblox` adds none here: its host tools exist only when the bot set the
/// Roblox env at turn start, so a mid-turn grant takes effect from the next turn.
/// ponytail: no mid-turn Roblox gateway start; add one if a same-turn grant is needed.
pub fn bundle_tools(name: &str) -> Vec<Box<dyn Tool>> {
    match name {
        "browser" => vec![
            Box::new(browser::BrowserTool::default()),
            Box::new(browser::BrowserSetupTool),
        ],
        _ => Vec::new(),
    }
}

/// This process runs a read-only sub-agent (`--read-only`, owner 2026-11-16): [`all_with`]
/// leaves `write_file` and `str_replace` out. Set once by `cli` before the tools are built.
static READ_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_read_only(on: bool) {
    READ_ONLY.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn read_only() -> bool {
    READ_ONLY.load(std::sync::atomic::Ordering::Relaxed)
}

/// [`all_for`] with the unlocked bundles given ([`parse_unlocked`] names).
pub fn all_with(
    cwd: &Path,
    home: Option<&Path>,
    agent_id: &str,
    unlocked: &[String],
) -> Vec<Box<dyn Tool>> {
    all_with_requestable(cwd, home, agent_id, unlocked, &[])
}

/// [`all_with`] plus `request_tool` when `ask_keys` (env `SAENGHARNESS_APPROVAL_TOOLS`) lists a
/// `bundle:<name>` not yet unlocked. Top level only (a sub-agent asks its caller, D-A3); a role
/// row without `request_tool` drops it like any tool.
pub fn all_with_requestable(
    cwd: &Path,
    home: Option<&Path>,
    agent_id: &str,
    unlocked: &[String],
    ask_keys: &[String],
) -> Vec<Box<dyn Tool>> {
    let home_buf = home.map(Path::to_path_buf);
    let browser_agent = agent_id == crate::agent::BROWSER_AGENT;
    let role = crate::roles::Role::of(agent_id);
    // A role's skill tool also offers its embedded skills (ROADMAP D13), below every disk skill.
    let mut skill = session_tools::SkillTool::new(cwd, home);
    if let Some(role) = role {
        skill = skill.with_embedded(&crate::roles::spec(role).skill_names());
    }
    let mut tools: Vec<Box<dyn Tool>> = vec![Box::new(files::ReadFiles)];
    // A read-only sub-agent (investigator, reviewer) has no edit tools at all: nothing for the
    // worktree guard to refuse, nothing to leak into the parent's tree.
    if !read_only() {
        tools.push(Box::new(edit::WriteFile));
        tools.push(Box::new(edit::StrReplace));
    }
    tools.extend([
        Box::new(listing::Glob { home: home_buf }) as Box<dyn Tool>,
        Box::new(session_tools::WriteTodos),
        Box::new(skill),
    ]);
    // Agent `browser` gets no `ask_user` (owner 2026-11-15): a child's ask never reaches the
    // owner (the bot reads ask events from the top-level run only), so its question is always
    // its final answer.
    if !browser_agent {
        tools.push(Box::new(session_tools::AskUser));
    }
    tools.extend([
        Box::new(terminal::RunTerminalCommand) as Box<dyn Tool>,
        Box::new(background::TaskOutput),
        Box::new(search::CodeSearch),
        Box::new(web_search::WebSearch::default()),
        Box::new(web::ReadUrl::new()),
    ]);
    // A sub-agent gets no agent tools: one level of nesting only.
    if !agents::nested() {
        // D8: the orchestrator's `agent` has no `profile` (the mapping decides).
        if role == Some(crate::roles::Role::Orchestrator) {
            tools.push(Box::new(agents::OrchestratorAgentTool));
        } else {
            tools.push(Box::new(agents::AgentTool));
        }
        tools.push(Box::new(agents::SendMessage));
        // Sub-agent model selection: only when the ceiling leaves 2+ options (else bypass).
        if let Some(tool) = (role == Some(crate::roles::Role::Orchestrator))
            .then(|| sub_agent_models::tool_for(agent_id, sub_agent_models::Ceiling::from_env()))
            .flatten()
        {
            tools.push(Box::new(tool));
        }
    }
    // The Notebook is the orchestrator's alone (ROADMAP M5, docs/orchestrator.md#notebook).
    if role == Some(crate::roles::Role::Orchestrator) {
        tools.push(Box::new(notebook::NotebookTool));
        // O.M7d integration: merge an accepted child's branch, register an extra checkout.
        tools.push(Box::new(merge::MergeBranch));
        tools.push(Box::new(merge::MergeMain));
        tools.push(Box::new(merge::AddRepo));
    }
    // Every role asks who may do an action (docs/designs/role-guidebook.md D2).
    if let Some(caller) = role {
        tools.push(Box::new(role_guide::RoleGuide { caller }));
    }
    if browser_agent || unlocked.iter().any(|u| u == "browser") {
        tools.push(Box::new(browser::BrowserTool::default()));
        tools.push(Box::new(browser::BrowserSetupTool));
    }
    if let Some(host) = HOST_TOOLS.get() {
        tools.extend(host());
    }
    let mut have: Vec<String> = unlocked.to_vec();
    if browser_agent {
        have.push("browser".into());
    }
    let bundles = request_tool::requestable(ask_keys, &have);
    if !agents::nested() && !bundles.is_empty() {
        tools.push(Box::new(request_tool::RequestTool { bundles }));
    }
    // An orchestrator role (ROADMAP §Per-role tools) keeps only its row of
    // `roles::RoleSpec`: built-ins and host tools alike, whatever the gates above offered.
    // `base3` and `browser` are not roles and keep the list above unchanged.
    if let Some(role) = role {
        let spec = crate::roles::spec(role);
        let before = tools.len();
        tools.retain(|t| spec.offers(&t.def().name));
        log(
            Level::Info,
            "tools: role filter",
            serde_json::json!({"role": role.id(), "offered": tools.len(), "dropped": before - tools.len()}),
        );
    }
    tools
}

/// `Invalid parameters for <tool>:` + one `- <path>: <message>` line per issue (`(root)` for an
/// empty path) + `\n\n<hint>` when given.
pub fn invalid(tool: &str, issues: &[(String, String)], hint: Option<&str>) -> ToolError {
    let lines: Vec<String> = issues
        .iter()
        .map(|(path, message)| {
            let path = if path.is_empty() { "(root)" } else { path };
            format!("- {path}: {message}")
        })
        .collect();
    let hint = hint.map(|h| format!("\n\n{h}")).unwrap_or_default(); // silent-ok: no hint is the normal case; Option, no error type
    ToolError::Invalid(format!(
        "Invalid parameters for {tool}:\n{}{hint}",
        lines.join("\n")
    ))
}

/// Zod strict objects: a schema with `additionalProperties: false` rejects every top-level key
/// outside its `properties` and `aliases` (`Unrecognized key: "x"` + the accepted keys), so a
/// misspelled optional key is an error, not a silent default. `None` = every key is known.
pub fn unrecognized_keys(
    tool: &str,
    schema: &Value,
    aliases: &[&str],
    input: &Value,
) -> Option<ToolError> {
    if schema.get("additionalProperties") != Some(&Value::Bool(false)) {
        return None;
    }
    let known: Vec<&str> = schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|p| p.keys().map(String::as_str).collect())
        .unwrap_or_default(); // silent-ok: no properties = no key is known
    let unknown: Vec<String> = input
        .as_object()?
        .keys()
        .filter(|k| !known.contains(&k.as_str()) && !aliases.contains(&k.as_str()))
        .map(|k| format!("\"{k}\""))
        .collect();
    if unknown.is_empty() {
        return None;
    }
    let plural = if unknown.len() == 1 { "" } else { "s" };
    let hint = format!("Accepted keys: {}.", known.join(", "));
    Some(invalid(
        tool,
        &[(
            String::new(),
            format!("Unrecognized key{plural}: {}", unknown.join(", ")),
        )],
        Some(&hint),
    ))
}

/// A minimal valid input for `schema`: required properties only, recursively. `enum` takes its
/// first value, `anyOf`/`oneOf` their first branch.
pub fn example_from_schema(schema: &Value) -> Value {
    if let Some(first) = schema.pointer("/enum/0") {
        return first.clone();
    }
    if let Some(first) = ["anyOf", "oneOf"]
        .iter()
        .find_map(|k| schema.get(k).and_then(|b| b.get(0)))
    {
        return example_from_schema(first);
    }
    match schema.get("type").and_then(Value::as_str) {
        Some("integer" | "number") => Value::from(1),
        Some("boolean") => Value::Bool(true),
        Some("array") => Value::Array(
            schema
                .get("items")
                .map(|items| vec![example_from_schema(items)])
                .unwrap_or_default(), // silent-ok: no items schema = empty example array
        ),
        Some("object") => {
            let props = schema.get("properties").and_then(Value::as_object);
            let required = schema.get("required").and_then(Value::as_array);
            Value::Object(
                required
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|k| {
                        let sub = props.and_then(|p| p.get(k));
                        (k.to_owned(), sub.map_or(Value::Null, example_from_schema))
                    })
                    .collect(),
            )
        }
        _ => Value::String("...".into()),
    }
}

/// Longest `Example of a valid call:` line (chars).
const EXAMPLE_MAX_CHARS: usize = 600;

/// `Example of a valid call: <json>` for a format error: the tool's own `example()`, else one
/// built from its schema; a hand-written one over the cap falls back to the schema form.
pub fn example_hint(tool: &dyn Tool) -> String {
    let line = |v: &Value| format!("Example of a valid call: {v}");
    let derived = line(&example_from_schema(&tool.def().parameters));
    match tool.example().map(|v| line(&v)) {
        Some(own) if own.chars().count() <= EXAMPLE_MAX_CHARS => own,
        _ if derived.chars().count() <= EXAMPLE_MAX_CHARS => derived,
        _ => derived.chars().take(EXAMPLE_MAX_CHARS).collect(),
    }
}

/// Zod's default type issue: `Invalid input: expected string, received undefined`.
pub fn expected(kind: &str, got: Option<&Value>) -> String {
    let got = match got {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    };
    format!("Invalid input: expected {kind}, received {got}")
}

/// Array unchanged; a string holding a JSON array becomes that array; any other non-null value
/// is wrapped; null/absent pass through for validation to reject.
pub fn coerce_to_array(value: Option<Value>) -> Option<Value> {
    match value {
        Some(Value::String(s)) => match serde_json::from_str::<Value>(&s) {
            Ok(parsed @ Value::Array(_)) => Some(parsed),
            _ => Some(Value::Array(vec![Value::String(s)])),
        },
        Some(v @ (Value::Array(_) | Value::Null)) => Some(v),
        Some(v) => Some(Value::Array(vec![v])),
        None => None,
    }
}

/// A string holding a JSON object becomes that object; everything else unchanged.
pub fn coerce_to_object(value: Option<Value>) -> Option<Value> {
    match value {
        Some(Value::String(s)) => match serde_json::from_str::<Value>(&s) {
            Ok(parsed @ Value::Object(_)) => Some(parsed),
            _ => Some(Value::String(s)),
        },
        other => other,
    }
}

/// The model-visible text of a JSON tool result.
pub fn json(value: Value) -> Result<String, ToolError> {
    Ok(value.to_string())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn coerce_to_array_matches_the_ts_preprocessor() {
        let c = |v: Value| coerce_to_array(Some(v)).unwrap();
        assert_eq!(c(json!(["a", "b"])), json!(["a", "b"]));
        assert_eq!(c(json!("src/a.ts")), json!(["src/a.ts"]));
        assert_eq!(c(json!({"path": "a"})), json!([{"path": "a"}]));
        assert_eq!(c(json!(42)), json!([42]));
        assert_eq!(c(json!("[\"a\",\"b\"]")), json!(["a", "b"]));
        assert_eq!(c(json!("not json [")), json!(["not json ["]));
        assert_eq!(c(json!("{\"a\":1}")), json!(["{\"a\":1}"]));
        assert_eq!(c(Value::Null), Value::Null);
        assert_eq!(coerce_to_array(None), None);
    }

    #[test]
    fn coerce_to_object_parses_only_object_strings() {
        let c = |v: Value| coerce_to_object(Some(v)).unwrap();
        assert_eq!(c(json!({"a": 1})), json!({"a": 1}));
        assert_eq!(c(json!("{\"a\":1}")), json!({"a": 1}));
        assert_eq!(c(json!("nope")), json!("nope"));
        assert_eq!(c(json!("[1]")), json!("[1]"));
        assert_eq!(c(json!(3)), json!(3));
    }

    #[test]
    fn unrecognized_keys_reject_extras_only_on_a_strict_schema() {
        let strict = serde_json::json!({
            "type": "object",
            "properties": {"path": {}, "limit": {}},
            "additionalProperties": false
        });
        let input = serde_json::json!({"path": "a", "old_string": "x", "limt": 1, "lim": 2});
        assert_eq!(
            unrecognized_keys("str_replace", &strict, &["old_string"], &input),
            Some(ToolError::Invalid(
                "Invalid parameters for str_replace:\n- (root): Unrecognized keys: \"limt\", \"lim\"\n\nAccepted keys: path, limit.".into()
            ))
        );
        let one = serde_json::json!({"path": "a", "limt": 1});
        assert!(matches!(
            unrecognized_keys("t", &strict, &[], &one),
            Some(ToolError::Invalid(m)) if m.contains("- (root): Unrecognized key: \"limt\"\n")
        ));
        assert_eq!(
            unrecognized_keys("t", &strict, &[], &serde_json::json!({"path": "a"})),
            None
        );
        let loose = serde_json::json!({"type": "object", "properties": {"path": {}}});
        assert_eq!(unrecognized_keys("t", &loose, &[], &one), None);
    }

    #[test]
    fn example_from_schema_keeps_required_keys_only() {
        let schema = json!({
            "type": "object",
            "properties": {
                "mode": {"type": "string", "enum": ["fast", "slow"]},
                "paths": {"type": "array", "items": {"type": "string"}},
                "n": {"type": "integer"},
                "opt": {"type": "string"},
                "nested": {"type": "object", "properties": {"on": {"type": "boolean"}, "x": {"type": "string"}}, "required": ["on"]},
                "either": {"anyOf": [{"type": "number"}, {"type": "string"}]}
            },
            "required": ["mode", "paths", "n", "nested", "either"]
        });
        assert_eq!(
            example_from_schema(&schema),
            json!({"mode": "fast", "paths": ["..."], "n": 1, "nested": {"on": true}, "either": 1})
        );
    }

    #[test]
    fn example_hint_is_capped() {
        struct Wide;
        impl Tool for Wide {
            fn def(&self) -> ToolDef {
                ToolDef {
                    name: "wide".into(),
                    description: None,
                    parameters: json!({"type": "object", "properties": {"a": {"enum": ["x"]}}, "required": ["a"]}),
                }
            }
            fn example(&self) -> Option<Value> {
                Some(json!({"a": "y".repeat(900)}))
            }
            fn call<'a>(
                &'a self,
                _: Value,
                _: &'a ToolCtx,
            ) -> BoxFuture<'a, Result<String, ToolError>> {
                Box::pin(async { Ok(String::new()) })
            }
        }
        // An over-long hand-written example falls back to the schema-derived one.
        assert_eq!(
            example_hint(&Wide),
            "Example of a valid call: {\"a\":\"x\"}"
        );
    }

    #[test]
    fn invalid_lists_issues_with_root_fallback_and_hint() {
        let issues = [
            ("paths".to_string(), expected("array", None)),
            (String::new(), "bad".to_string()),
        ];
        assert_eq!(
            invalid("read_files", &issues, Some("Hint.")),
            ToolError::Invalid(
                "Invalid parameters for read_files:\n- paths: Invalid input: expected array, received undefined\n- (root): bad\n\nHint.".into()
            )
        );
    }
}
