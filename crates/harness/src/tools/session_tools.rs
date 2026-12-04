// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Session tools: `write_todos` (+ the to-do loop guard), `skill`, `ask_user`. Rules: docs/harness.md#tools.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use common::llm::{Message, ToolCall, ToolDef};
use futures_util::future::BoxFuture;
use serde::Serialize;
use serde_json::{Map, Value, json};

use super::{Tool, ToolCtx, ToolError, coerce_to_array, expected, invalid, log};
use crate::events::{AskOption, Event, Question, Validation};
use crate::log::Level;
use crate::skills::{self, Skill};

pub const WRITE_TODOS: &str = "write_todos";
pub const SKILL: &str = "skill";
pub const ASK_USER: &str = "ask_user";

pub const TODO_LOOP_RECOVERY_MESSAGE: &str = "You have repeatedly called write_todos with the same unchanged list and no other tool use in between. The list is already recorded. Stop repeating it. Use an available tool to make progress on the task, or explain the blocker to the user and end your turn. Respect the current mode and tool permissions.";
pub const TODO_LOOP_STOP_MESSAGE: &str = "The model got stuck repeating the same to-do list without making progress. This turn was stopped to avoid wasting more of your session. Try a different model or reasoning level, then continue.";
pub const WRITE_TODOS_UNCHANGED_MESSAGE: &str = "To-do list unchanged: it is already recorded, so this call did nothing. Do not call write_todos again until a task changes status. Continue with the next incomplete task using an available tool, or tell the user what is blocking you and end your turn.";
pub const FILE_EDIT_TOOLS_UNAVAILABLE_NOTE: &str = "File-editing tools (write_file, str_replace, apply_patch, edit_files) are not available to you right now, so do not call write_todos in their place. If the next task needs a file edit, tell the user and end your turn.";
const FILE_EDIT_TOOLS: &[&str] = &["write_file", "str_replace", "apply_patch", "edit_files"];
/// Recovery prompt at this many identical trailing calls; the turn stops at `TODO_LOOP_STOP_AT`.
pub const TODO_LOOP_RECOVER_AT: usize = 3;
pub const TODO_LOOP_STOP_AT: usize = 6;
/// A sub-agent run is warned instead of stopped at `TODO_LOOP_STOP_AT`; its turn ends here.
pub const TODO_LOOP_CHILD_STOP_AT: usize = 12;

const WRITE_TODOS_DESCRIPTION: &str = r#"Track your work as an ordered step-by-step plan. Call it once you have gathered context, then again after each step to mark it completed; every call rewrites ALL todos with their current status. The user sees the list as your progress.

<write_todos_params_example>
{"todos": [{"task": "Add parser in foo.ts", "completed": true}, {"task": "Write its tests", "completed": false}]}
</write_todos_params_example>"#;

const SKILL_DESCRIPTION: &str = r#"Load a skill by name to get its full instructions (reusable behaviors and domain knowledge). Skills at session start:
{{AVAILABLE_SKILLS}}

Any skill installed later (e.g. via `npx skills add`) loads by name too; it is read fresh from disk. Example: {"name": "git-release"}
Search: {"query": "react performance"}. When the user says use/find a skill, search or load before anything else."#;

/// Most `name: description` lines a `skill` `query` returns.
const SKILL_QUERY_LIMIT: usize = 8;
/// Most names a `skill` miss suggests.
const SKILL_CLOSEST_LIMIT: usize = 3;

const ASK_USER_DESCRIPTION: &str = r#"Ask the user multiple-choice questions and pause until they answer. Set multiSelect: true for checkboxes. The user can also type a custom answer or skip. Do NOT add "Other"/"Custom"/"None of the above" options: the UI provides a custom-answer field. To get a plan approved, ask one question holding the plan with approve/revise options.

<ask_user_params_example>
{"questions": [{"question": "Which auth method?", "header": "Auth", "options": [{"label": "JWT", "description": "Stateless tokens"}, {"label": "Session cookies"}]}]}
</ask_user_params_example>"#;

const ASK_USER_REPLY: &str = "The question was sent to the user through the host. End your turn now and wait — the user will answer in the next message.";
pub const PENDING_ASK_FILE: &str = "pending_ask.json";

type Issues = Vec<(String, String)>;

// ---- shared field readers (zod default messages) ----

fn req_string(obj: &Map<String, Value>, key: &str, path: &str, issues: &mut Issues) -> String {
    match obj.get(key) {
        Some(Value::String(s)) => s.clone(),
        other => {
            issues.push((format!("{path}{key}"), expected("string", other)));
            String::new()
        }
    }
}

fn opt_string(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    issues: &mut Issues,
) -> Option<String> {
    match obj.get(key) {
        None => None,
        Some(Value::String(s)) => Some(s.clone()),
        other => {
            issues.push((format!("{path}{key}"), expected("string", other)));
            None
        }
    }
}

fn opt_number(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    issues: &mut Issues,
) -> Option<serde_json::Number> {
    match obj.get(key) {
        None => None,
        Some(Value::Number(n)) => Some(n.clone()),
        other => {
            issues.push((format!("{path}{key}"), expected("number", other)));
            None
        }
    }
}

/// JS string length (UTF-16 units), what zod's `min`/`max` count.
fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Tool-call arguments as run.rs parses them: JSON strings unwrapped up to 3 times.
fn parse_arguments(arguments: &str) -> Option<Value> {
    let mut value = Value::String(arguments.to_owned());
    for _ in 0..3 {
        let Value::String(text) = &value else { break };
        value = serde_json::from_str(text).ok()?; // silent-ok: non-JSON arguments mean None; the caller reports invalid arguments to the model
    }
    value.is_object().then_some(value)
}

// ---- write_todos ----

fn parse_todos(input: &Value) -> Result<Vec<(String, bool)>, Issues> {
    let todos = coerce_to_array(input.get("todos").cloned());
    let Some(Value::Array(items)) = &todos else {
        return Err(vec![("todos".into(), expected("array", todos.as_ref()))]);
    };
    let mut issues = Issues::new();
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let Value::Object(obj) = item else {
            issues.push((format!("todos.{i}"), expected("object", Some(item))));
            continue;
        };
        let path = format!("todos.{i}.");
        let task = req_string(obj, "task", &path, &mut issues);
        // A boolean `status` reads as `completed` (owner 2026-10-30, job 07c2aaa9).
        let completed = match obj
            .get("completed")
            .or_else(|| obj.get("status").filter(|s| s.is_boolean()))
        {
            Some(Value::Bool(b)) => *b,
            other => {
                issues.push((format!("{path}completed"), expected("boolean", other)));
                false
            }
        };
        out.push((task, completed));
    }
    if issues.is_empty() {
        Ok(out)
    } else {
        Err(issues)
    }
}

/// `todoListKey`: the list as `[[task, completed], ...]`; None when the input does not validate.
pub fn todo_list_key(input: &Value) -> Option<String> {
    parse_todos(input)
        .ok()
        .map(|todos| serde_json::to_string(&todos).unwrap_or_default()) // silent-ok: Vec of (String, bool) always serializes
}

fn call_key(call: &ToolCall) -> Option<String> {
    parse_arguments(&call.arguments).and_then(|v| todo_list_key(&v))
}

fn with_note(base: &str, tool_names: &[String]) -> String {
    if tool_names
        .iter()
        .any(|n| FILE_EDIT_TOOLS.contains(&n.as_str()))
    {
        base.to_owned()
    } else {
        format!("{base} {FILE_EDIT_TOOLS_UNAVAILABLE_NOTE}")
    }
}

pub fn todo_loop_recovery_message(tool_names: &[String]) -> String {
    with_note(TODO_LOOP_RECOVERY_MESSAGE, tool_names)
}

/// Child-run warning from `TODO_LOOP_STOP_AT` on: the recovery note plus the repeats left.
/// Starts with the recovery message, so `trailing_identical_todo_calls` skips it.
pub fn todo_loop_child_warning(tool_names: &[String], left: usize) -> String {
    format!(
        "{} Repeat {left} more time(s) and this turn ends.",
        todo_loop_recovery_message(tool_names)
    )
}

pub fn write_todos_unchanged_message(tool_names: &[String]) -> String {
    with_note(WRITE_TODOS_UNCHANGED_MESSAGE, tool_names)
}

/// `latestRecordedTodoListKey`: the key of the newest write_todos call that has a result,
/// across turns; orphan calls are skipped.
pub fn latest_recorded_todo_list_key(history: &[Message]) -> Option<String> {
    let mut results: HashSet<&str> = HashSet::new();
    for message in history.iter().rev() {
        match message {
            Message::Tool { tool_call_id, .. } => {
                results.insert(tool_call_id);
            }
            Message::Assistant { tool_calls, .. } => {
                if let Some(call) = tool_calls
                    .iter()
                    .rev()
                    .find(|c| c.name == WRITE_TODOS && results.contains(c.id.as_str()))
                {
                    return call_key(call);
                }
            }
            _ => {}
        }
    }
    None
}

/// `trailingIdenticalTodoCalls`: identical answered write_todos calls at the end of history with
/// nothing else in between (reasoning, prose and the recovery prompt are skipped).
pub fn trailing_identical_todo_calls(history: &[Message]) -> usize {
    let recovery = format!("<system>{TODO_LOOP_RECOVERY_MESSAGE}");
    let names: HashMap<&str, &str> = history
        .iter()
        .filter_map(|m| match m {
            Message::Assistant { tool_calls, .. } => Some(tool_calls),
            _ => None,
        })
        .flatten()
        .map(|c| (c.id.as_str(), c.name.as_str()))
        .collect();
    let mut results: HashSet<&str> = HashSet::new();
    let mut count = 0;
    let mut previous: Option<String> = None;
    for message in history.iter().rev() {
        match message {
            Message::User(text) if text.starts_with(&recovery) => {}
            Message::User(_) => return count,
            Message::System(_) | Message::Image { .. } => {}
            Message::Tool { tool_call_id, .. } => {
                if names.get(tool_call_id.as_str()) != Some(&WRITE_TODOS) {
                    return count;
                }
                results.insert(tool_call_id);
            }
            Message::Assistant { tool_calls, .. } => {
                for call in tool_calls.iter().rev() {
                    if call.name != WRITE_TODOS || !results.remove(call.id.as_str()) {
                        return count;
                    }
                    let Some(key) = call_key(call) else {
                        return count;
                    };
                    if previous.as_ref().is_some_and(|p| *p != key) {
                        return count;
                    }
                    previous = Some(key);
                    count += 1;
                }
            }
        }
    }
    count
}

/// The `{"message": unchanged}` output when `input` repeats the latest recorded list. `history`
/// holds earlier steps only: a repeat within one response is left to the streak guard.
pub fn write_todos_unchanged(
    history: &[Message],
    input: &Value,
    tool_names: &[String],
) -> Option<String> {
    let key = todo_list_key(input)?;
    (latest_recorded_todo_list_key(history) == Some(key))
        .then(|| json!({ "message": write_todos_unchanged_message(tool_names) }).to_string())
}

pub struct WriteTodos;

impl Tool for WriteTodos {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: WRITE_TODOS.into(),
            description: Some(WRITE_TODOS_DESCRIPTION.into()),
            parameters: json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "description": "All applicable tasks, in the order you will do them. Never mark one completed before it is.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "task": {"type": "string"},
                                "completed": {"type": "boolean"}
                            },
                            "required": ["task", "completed"]
                        }
                    }
                },
                "required": ["todos"]
            }),
        }
    }

    /// The unchanged-list reply needs history, so run.rs swaps it in (`write_todos_unchanged`).
    fn call<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            parse_todos(&input).map_err(|issues| invalid(WRITE_TODOS, &issues, None))?;
            Ok(r#"{"message":"Todos written"}"#.to_owned())
        })
    }
}

// ---- skill ----

struct Cached {
    skill: Skill,
    content: String,
    license: Option<String>,
}

#[derive(Serialize)]
struct SkillOutput<'a> {
    name: &'a str,
    description: &'a str,
    content: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    license: Option<&'a str>,
}

fn license_of(content: &str) -> Option<String> {
    skills::frontmatter(content)?
        .into_iter()
        .find(|(k, v)| k == "license" && !v.is_empty())
        .map(|(_, v)| v)
}

/// `${CLAUDE_SKILL_DIR}` / `$CLAUDE_SKILL_DIR` (Claude Code skill syntax) = the skill's own dir,
/// forward slashes; `](references/` links made absolute too (the session cwd is not the skill
/// dir). Same rules as the bot's `skills::resolve_skill_dir`.
fn resolve_skill_dir(skill: &Skill, content: String) -> String {
    if !content.contains("CLAUDE_SKILL_DIR") && !content.contains("](references/") {
        return content;
    }
    let dir = skill.path.parent().unwrap_or(Path::new(""));
    let dir = dir.to_string_lossy().replace('\\', "/");
    content
        .replace("${CLAUDE_SKILL_DIR}", &dir)
        .replace("$CLAUDE_SKILL_DIR", &dir)
        .replace("](references/", &format!("]({dir}/references/"))
}

fn read_cached(skill: Skill) -> Option<Cached> {
    let content = std::fs::read_to_string(&skill.path)
        .map_err(|e| {
            log(
                Level::Warn,
                "skill: file unreadable",
                json!({"path": skill.path.display().to_string(), "error": e.to_string(), "reason": "skill skipped"}),
            );
        })
        .ok()?; // silent-ok: error logged by map_err above
    Some(Cached {
        license: license_of(&content),
        content: resolve_skill_dir(&skill, content),
        skill,
    })
}

/// Skills known at session start (listed in the description, the fallback when the disk copy
/// is gone) plus a fresh disk lookup per call.
pub struct SkillTool {
    /// [`skills::roots`], lowest precedence first.
    roots: Vec<PathBuf>,
    cache: Vec<Cached>,
}

impl SkillTool {
    /// Roots from `cwd`, `home` and env [`skills::EXTRA_DIRS_ENV`].
    pub fn new(cwd: &Path, home: Option<&Path>) -> Self {
        Self::with_extra(cwd, home, &skills::extra_dirs())
    }

    /// [`SkillTool::new`] with explicit extra dirs (the bot's `<data>/skills*`).
    pub fn with_extra(cwd: &Path, home: Option<&Path>, extra: &[PathBuf]) -> Self {
        let roots = skills::roots(cwd, home, extra);
        SkillTool {
            cache: skills::load_from(&roots)
                .into_iter()
                .filter_map(read_cached)
                .collect(),
            roots,
        }
    }

    /// Adds the embedded skills `names` (`skills::embedded`, a role's row) below every disk
    /// skill: a disk skill of the same name keeps its place; an unknown name logs WARN.
    pub fn with_embedded(mut self, names: &[&str]) -> Self {
        for name in names {
            if self.cache.iter().any(|c| c.skill.name == *name) {
                continue; // silent-ok: a disk skill of this name overrides the embedded copy
            }
            let Some((skill, content)) = skills::embedded_skill(name) else {
                log(
                    Level::Warn,
                    "skill: role skill not embedded",
                    json!({"skill": name, "reason": "skill skipped"}),
                );
                continue;
            };
            self.cache.push(Cached {
                license: license_of(&content),
                content,
                skill,
            });
        }
        self.cache.sort_by(|a, b| a.skill.name.cmp(&b.skill.name));
        self
    }

    /// First valid `<dir>/<name>/SKILL.md` in precedence order: project `.agents`, project
    /// `.claude`, home `.agents`, home `.claude`, then the extra dirs (last one first).
    fn read_from_disk(&self, name: &str) -> Option<Cached> {
        if !skills::valid_name(name) {
            return None;
        }
        self.roots
            .iter()
            .rev()
            .filter_map(|dir| skills::read_skill(&dir.join(name)))
            .find(|s| s.name == name)
            .and_then(read_cached)
    }

    fn load(&self, name: &str) -> String {
        let cached = self.cache.iter().find(|c| c.skill.name == name);
        let fresh = self.read_from_disk(name);
        let found = fresh.as_ref().or(cached);
        if let Some(c) = found.filter(|c| !c.skill.manual_only) {
            return serde_json::to_string(&SkillOutput {
                name: &c.skill.name,
                description: &c.skill.description,
                content: &c.content,
                license: c.license.as_deref(),
            })
            .unwrap_or_default(); // silent-ok: Serialize of a plain struct cannot fail
        }
        let reason = if found.is_some() {
            format!("Skill '{name}' can only be invoked by the user.")
        } else {
            format!("Skill '{name}' not found.")
        };
        let closest: Vec<String> = self
            .ranked(name)
            .into_iter()
            .take(SKILL_CLOSEST_LIMIT)
            .map(|(n, _)| n)
            .collect();
        let search = r#"(call skill {"query": "..."} to search)."#;
        let suggestion = if self.listed().next().is_none() {
            " No skills are currently available. You can load skills created during this session by name.".to_owned()
        } else if closest.is_empty() {
            format!(" No close match {search}")
        } else {
            format!(" Closest: {} {search}", closest.join(", "))
        };
        log(
            Level::Info,
            "skill: miss",
            json!({"op": "skill_miss", "skill": name, "closest": closest}),
        );
        serde_json::to_string(&SkillOutput {
            name,
            description: "",
            content: &format!("Error: {reason}{suggestion}"),
            license: None,
        })
        .unwrap_or_default() // silent-ok: Serialize of a plain struct cannot fail
    }

    /// Model-invocable session-start skills.
    fn listed(&self) -> impl Iterator<Item = &Skill> {
        self.cache
            .iter()
            .map(|c| &c.skill)
            .filter(|s| !s.manual_only)
    }

    /// [`skills::rank`] of `query` over [`SkillTool::listed`].
    fn ranked(&self, query: &str) -> Vec<(String, u32)> {
        let pairs: Vec<(String, String)> = self
            .listed()
            .map(|s| (s.name.clone(), s.description.clone()))
            .collect();
        skills::rank(query, &pairs)
    }

    /// Up to [`SKILL_QUERY_LIMIT`] `name: description` lines, best first.
    fn search(&self, query: &str) -> String {
        let lines: Vec<String> = self
            .ranked(query)
            .into_iter()
            .take(SKILL_QUERY_LIMIT)
            .filter_map(|(name, _)| {
                let skill = self.listed().find(|s| s.name == name)?;
                Some(format!("{name}: {}", skill.description))
            })
            .collect();
        log(
            Level::Info,
            "skill: query",
            json!({"op": "skill_query", "matched": lines.len()}),
        );
        if lines.is_empty() {
            return format!(
                "No skill matches '{query}'. Load one by name from the list in the tool description."
            );
        }
        lines.join("\n")
    }
}

impl Tool for SkillTool {
    fn def(&self) -> ToolDef {
        let listed: Vec<Skill> = self.cache.iter().map(|c| c.skill.clone()).collect();
        ToolDef {
            name: SKILL.into(),
            description: Some(
                SKILL_DESCRIPTION.replace("{{AVAILABLE_SKILLS}}", &skills::available_xml(&listed)),
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "minLength": 1, "description": "The name of the skill to load"},
                    "query": {"type": "string", "minLength": 1, "description": "Words to search skill names and descriptions; returns the best matches. Use when no listed name fits exactly."}
                }
            }),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            // `name` wins when both are given; neither = one error naming both.
            let key = match (input.get("name"), input.get("query")) {
                (None, None) => {
                    let issues = [
                        ("name".into(), expected("string", None)),
                        ("query".into(), expected("string", None)),
                    ];
                    let hint = "Pass name to load a skill or query to search them.";
                    return Err(invalid(SKILL, &issues, Some(hint)));
                }
                (None, Some(_)) => "query",
                (Some(_), _) => "name",
            };
            let value = match input.get(key) {
                Some(Value::String(s)) if js_len(s) >= 1 => s.clone(),
                Some(Value::String(_)) => {
                    let issue = "Too small: expected string to have >=1 characters".to_owned();
                    return Err(invalid(SKILL, &[(key.into(), issue)], None));
                }
                other => {
                    let issue = expected("string", other);
                    return Err(invalid(SKILL, &[(key.into(), issue)], None));
                }
            };
            Ok(if key == "name" {
                self.load(&value)
            } else {
                self.search(&value)
            })
        })
    }
}

// ---- ask_user ----

fn parse_question(item: &Value, i: usize, issues: &mut Issues) -> Option<Question> {
    let Value::Object(obj) = item else {
        issues.push((format!("questions.{i}"), expected("object", Some(item))));
        return None;
    };
    let before = issues.len();
    let path = format!("questions.{i}.");
    let question = req_string(obj, "question", &path, issues);
    let header = opt_string(obj, "header", &path, issues);
    if header.as_deref().is_some_and(|h| js_len(h) > 18) {
        issues.push((
            format!("{path}header"),
            "Too big: expected string to have <=18 characters".into(),
        ));
    }
    let raw = coerce_to_array(obj.get("options").cloned());
    let mut options = Vec::new();
    match &raw {
        Some(Value::Array(items)) => {
            let start = issues.len();
            for (j, option) in items.iter().enumerate() {
                let Value::Object(o) = option else {
                    issues.push((
                        format!("{path}options.{j}"),
                        expected("object", Some(option)),
                    ));
                    continue;
                };
                let option_path = format!("{path}options.{j}.");
                options.push(AskOption {
                    label: req_string(o, "label", &option_path, issues),
                    description: opt_string(o, "description", &option_path, issues),
                });
            }
            if issues.len() == start && items.len() < 2 {
                issues.push((
                    format!("{path}options"),
                    "Each question must have at least 2 options".into(),
                ));
            }
        }
        other => issues.push((format!("{path}options"), expected("array", other.as_ref()))),
    }
    let multi_select = match obj.get("multiSelect") {
        None => false,
        Some(Value::Bool(b)) => *b,
        other => {
            issues.push((format!("{path}multiSelect"), expected("boolean", other)));
            false
        }
    };
    let validation = match obj.get("validation") {
        None => None,
        Some(Value::Object(v)) => {
            let vp = format!("{path}validation.");
            Some(Validation {
                max_length: opt_number(v, "maxLength", &vp, issues),
                min_length: opt_number(v, "minLength", &vp, issues),
                pattern: opt_string(v, "pattern", &vp, issues),
                pattern_error: opt_string(v, "patternError", &vp, issues),
            })
        }
        other => {
            issues.push((format!("{path}validation"), expected("object", other)));
            None
        }
    };
    (issues.len() == before).then_some(Question {
        question,
        header,
        options,
        multi_select,
        validation,
    })
}

fn parse_questions(input: &Value) -> Result<Vec<Question>, Issues> {
    let raw = coerce_to_array(input.get("questions").cloned());
    let Some(Value::Array(items)) = &raw else {
        return Err(vec![("questions".into(), expected("array", raw.as_ref()))]);
    };
    let mut issues = Issues::new();
    let questions: Vec<Question> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| parse_question(item, i, &mut issues))
        .collect();
    if items.is_empty() {
        issues.push((
            "questions".into(),
            "Must provide at least one question".into(),
        ));
    }
    if issues.is_empty() {
        Ok(questions)
    } else {
        Err(issues)
    }
}

/// `crypto.randomUUID()`: random v4 UUID.
fn uuid_v4() -> String {
    let mut b = [0u8; 16];
    if getrandom::fill(&mut b).is_err() {
        // ponytail: no OS randomness; clock nanos keep ids distinct per call, not unguessable.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default(); // silent-ok: clock before the epoch gives zero bytes; ids are not secrets (ponytail note above)
        b = nanos.to_le_bytes();
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PendingAsk<'a> {
    id: &'a str,
    questions: &'a [Question],
    asked_at: String,
}

/// Headless ask_user: writes `<session_dir>/pending_ask.json` (write errors swallowed, file never
/// deleted) and tells the model to end its turn; run.rs emits the event (`ask_user_event`).
pub struct AskUser;

impl Tool for AskUser {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: ASK_USER.into(),
            description: Some(ASK_USER_DESCRIPTION.into()),
            parameters: json!({
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "question": {"type": "string"},
                                "header": {"type": "string", "maxLength": 18, "description": "Short chip label, max 12 chars"},
                                "options": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "label": {"type": "string"},
                                            "description": {"type": "string"}
                                        },
                                        "required": ["label"]
                                    }
                                },
                                "multiSelect": {"type": "boolean", "default": false},
                                "validation": {
                                    "type": "object",
                                    "description": "Rules for the custom answer",
                                    "properties": {
                                        "maxLength": {"type": "number"},
                                        "minLength": {"type": "number"},
                                        "pattern": {"type": "string", "description": "Regex"},
                                        "patternError": {"type": "string"}
                                    }
                                }
                            },
                            "required": ["question", "options"]
                        }
                    }
                },
                "required": ["questions"]
            }),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            let questions =
                parse_questions(&input).map_err(|issues| invalid(ASK_USER, &issues, None))?;
            let id = uuid_v4();
            let pending = PendingAsk {
                id: &id,
                questions: &questions,
                asked_at: chrono::Utc::now()
                    .format("%Y-%m-%dT%H:%M:%S%.3fZ")
                    .to_string(),
            };
            // silent-ok: Pending is plain serde data, serialization cannot fail
            if let Ok(text) = serde_json::to_string_pretty(&pending)
                && let Err(e) = std::fs::create_dir_all(&ctx.session_dir)
                    .and_then(|()| std::fs::write(ctx.session_dir.join(PENDING_ASK_FILE), text))
            {
                log(
                    Level::Warn,
                    "ask_user: pending ask write failed",
                    json!({
                        "path": ctx.session_dir.join(PENDING_ASK_FILE).display().to_string(),
                        "error": e.to_string(),
                        "reason": "ask id will not survive a restart",
                    }),
                );
            }
            // Key order (`skipped` first); serde_json maps sort keys.
            Ok(format!(
                r#"{{"skipped":true,"message":{}}}"#,
                Value::from(ASK_USER_REPLY)
            ))
        })
    }
}

/// The `ask_user` event for a completed call: the id of `pending_ask.json` when it holds these
/// questions, else a fresh one (the marker write failed). None when `input` does not validate.
pub fn ask_user_event(session_dir: &Path, input: &Value) -> Option<Event> {
    ask_user_event_from_marker(session_dir, input).map(|(event, _)| event)
}

/// [`ask_user_event`] plus whether the id came from the marker (false = fresh id fallback).
pub fn ask_user_event_from_marker(session_dir: &Path, input: &Value) -> Option<(Event, bool)> {
    let questions = parse_questions(input).ok()?; // silent-ok: invalid questions yield None; the caller reports the validation error to the model
    let marker = std::fs::read_to_string(session_dir.join(PENDING_ASK_FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let marked = marker
        .filter(|m| serde_json::to_value(&questions).ok().as_ref() == m.get("questions"))
        .and_then(|m| m.get("id").and_then(Value::as_str).map(str::to_owned));
    let from_marker = marked.is_some();
    let id = marked.unwrap_or_else(uuid_v4);
    Some((Event::AskUser { id, questions }, from_marker))
}
