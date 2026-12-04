//! Tool-result processing at the `Dispatch::Done` hook (docs/efficiency.md#wiring, design
//! docs/designs/token-efficiency.md): one transform per result, before it enters history
//! (C1, C2), the full text stashed when elided, fail-open on a stash error or a panic.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use common::efficiency::{self as pipeline, Elided, Input, Stage, ToolClass};
use common::llm::Message;
use serde_json::Value;

use crate::log::Level;
use crate::policy_guard::sha256_hex;
use crate::tools::files::{BLOCKED, DOES_NOT_EXIST, OUTSIDE_PROJECT, READ_ERROR, TOO_LARGE};
use crate::tools::paths;

/// `[efficiency] enabled` (`bot::harness::efficiency_env`): `0`/`false` = results pass untouched.
pub const ENABLED_ENV: &str = "SAENGHARNESS_EFFICIENCY_ENABLED";
pub const NORMALIZE_ENV: &str = "SAENGHARNESS_EFFICIENCY_NORMALIZE";
pub const COLLAPSE_ENV: &str = "SAENGHARNESS_EFFICIENCY_COLLAPSE_REPEATS";
pub const COMMAND_FILTERS_ENV: &str = "SAENGHARNESS_EFFICIENCY_COMMAND_FILTERS";
pub const ELIDE_TOKENS_ENV: &str = "SAENGHARNESS_EFFICIENCY_ELIDE_TOKENS";
pub const ELIDE_HEAD_ENV: &str = "SAENGHARNESS_EFFICIENCY_ELIDE_HEAD_LINES";
pub const ELIDE_TAIL_ENV: &str = "SAENGHARNESS_EFFICIENCY_ELIDE_TAIL_LINES";
pub const ELIDE_NEEDLE_ENV: &str = "SAENGHARNESS_EFFICIENCY_ELIDE_NEEDLE_LINES";
pub const READ_DEDUP_ENV: &str = "SAENGHARNESS_EFFICIENCY_READ_DEDUP";
pub const LOOP_WARN_ENV: &str = "SAENGHARNESS_EFFICIENCY_LOOP_WARN";
pub const LOOP_STOP_ENV: &str = "SAENGHARNESS_EFFICIENCY_LOOP_STOP";

/// Session subdir holding the full text of elided results: `<session dir>/stash/<hash12>.log`.
pub const STASH_DIR: &str = "stash";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub enabled: bool,
    /// `[efficiency] read_dedup`: an unchanged re-read returns a stub ([`ReadLedger`]).
    pub read_dedup: bool,
    /// `[efficiency] loop_warn`: the run length of identical consecutive calls that gets a note
    /// ([`LoopGuard`]); 0 = no notes.
    pub loop_warn: usize,
    /// `[efficiency] loop_stop`: the run length at which the call is refused; 0 = never refused.
    pub loop_stop: usize,
    pub compact: pipeline::Config,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            enabled: true,
            read_dedup: true,
            loop_warn: 4,
            loop_stop: 8,
            compact: pipeline::Config::default(),
        }
    }
}

impl Config {
    /// Process env; unset = the design default, an unparsable value = WARN + the default.
    pub fn from_env() -> Self {
        // config-ok: child env set by the bot (`bot::harness::efficiency_env`), not a setting
        let (cfg, warnings) = Self::parse(&|k| std::env::var(k).ok());
        let log = crate::log::Logger::from_env();
        for warning in warnings {
            log.stderr(Level::Warn, &warning, None);
        }
        cfg
    }

    /// `(config, one WARN text per unparsable value)`.
    pub fn parse(get: &dyn Fn(&str) -> Option<String>) -> (Self, Vec<String>) {
        let mut cfg = Config::default();
        let mut warnings = Vec::new();
        let mut bad = |key: &str, raw: &str, want: &str| {
            warnings.push(format!(
                "op=efficiency.config key={key} value={raw:?} want={want} used=default"
            ));
        };
        let mut flag = |key: &str, slot: &mut bool| {
            if let Some(raw) = get(key) {
                match raw.trim().to_ascii_lowercase().as_str() {
                    "1" | "true" => *slot = true,
                    "0" | "false" => *slot = false,
                    _ => bad(key, &raw, "0|1|true|false"),
                }
            }
        };
        flag(ENABLED_ENV, &mut cfg.enabled);
        flag(READ_DEDUP_ENV, &mut cfg.read_dedup);
        flag(NORMALIZE_ENV, &mut cfg.compact.normalize);
        flag(COLLAPSE_ENV, &mut cfg.compact.collapse);
        flag(COMMAND_FILTERS_ENV, &mut cfg.compact.filters);
        let mut count = |key: &str, slot: &mut usize| {
            if let Some(raw) = get(key) {
                match raw.trim().parse::<usize>() {
                    Ok(n) => *slot = n,
                    Err(e) => bad(key, &raw, &format!("a non-negative integer ({e})")),
                }
            }
        };
        count(ELIDE_TOKENS_ENV, &mut cfg.compact.elide_tokens);
        count(ELIDE_HEAD_ENV, &mut cfg.compact.head_lines);
        count(ELIDE_TAIL_ENV, &mut cfg.compact.tail_lines);
        count(ELIDE_NEEDLE_ENV, &mut cfg.compact.needle_lines);
        count(LOOP_WARN_ENV, &mut cfg.loop_warn);
        count(LOOP_STOP_ENV, &mut cfg.loop_stop);
        (cfg, warnings)
    }
}

/// What the model sees for one tool result, plus the numbers of its `SAENGHARNESS_EFFICIENCY` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Processed {
    pub text: String,
    /// Tokens before / after the pipeline.
    pub raw: usize,
    pub sent: usize,
    pub class: ToolClass,
    /// Kept stages, in order (`read_dedup`, `normalize`, `filter:<name>`, `collapse`, `elide`).
    pub stages: Vec<&'static str>,
    pub stashed: bool,
}

/// Lowercase class name, the `class` key of the efficiency line.
pub fn class_name(class: ToolClass) -> &'static str {
    match class {
        ToolClass::Exec => "exec",
        ToolClass::Search => "search",
        ToolClass::Web => "web",
        ToolClass::Mcp => "mcp",
        ToolClass::Exact => "exact",
        ToolClass::Other => "other",
    }
}

fn stage_name(stage: Stage) -> &'static str {
    match stage {
        Stage::Normalize => "normalize",
        Stage::Filter(label) => label,
        Stage::LineCap => "linecap",
        Stage::Collapse => "collapse",
        Stage::Elide => "elide",
    }
}

/// Where a run stashes, absolute (the model passes it to `read_files` unchanged): the thread's
/// session dir. A sub-agent (`<thread>/agents/<name>`) uses its parent thread's, not its own:
/// the policy guard treats everything under `agents/` as agent state a role cannot read.
pub fn stash_dir(session_dir: &Path) -> PathBuf {
    let thread = crate::policy_guard::state_dirs(session_dir)
        .pop()
        .unwrap_or_else(|| session_dir.to_path_buf());
    let dir = thread.join(STASH_DIR);
    std::path::absolute(&dir).unwrap_or(dir) // silent-ok: a relative path still names the file
}

fn display(dir: &Path) -> String {
    dir.to_string_lossy().replace('\\', "/")
}

/// Writes `<dir>/<hash12>.log`; the name is a content hash, so an existing file is the same text.
fn write_stash(dir: &Path, elided: &Elided) -> Result<PathBuf, String> {
    let file = dir.join(format!("{}.log", elided.hash12));
    std::fs::create_dir_all(dir).map_err(|e| format!("create_dir_all: {e}"))?;
    if !file.exists() {
        std::fs::write(&file, &elided.full).map_err(|e| format!("write: {e}"))?;
    }
    Ok(file)
}

/// The `command` string of an exec call (`run_terminal_command`, `task_output`), when the input has one.
fn command_of(class: ToolClass, input: &Value) -> Option<&str> {
    match class {
        ToolClass::Exec => input.get("command")?.as_str(),
        _ => None,
    }
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-string panic".into())
}

/// The one transform of a tool result (C1): `output` in, what the model sees out. A stash write
/// error or a panic in the pipeline returns the original output (never a marker whose file is
/// missing). `emit(level, text)` is the harness logger.
pub fn process(
    cfg: &Config,
    tool: &str,
    input: &Value,
    output: String,
    session_dir: &Path,
    tokens: &dyn Fn(&str) -> usize,
    emit: &mut dyn FnMut(Level, String),
) -> Processed {
    let class = ToolClass::of(tool);
    let raw = tokens(&output);
    let untouched = |text: String| Processed {
        text,
        raw,
        sent: raw,
        class,
        stages: Vec::new(),
        stashed: false,
    };
    if !cfg.enabled {
        return untouched(output);
    }
    let dir = stash_dir(session_dir);
    let shown = display(&dir);
    let command = command_of(class, input);
    let run = |text: &str| {
        let call = Input {
            tool,
            class,
            command,
            text,
            stash_dir: Some(&shown),
        };
        pipeline::compact(&call, &cfg.compact, tokens)
    };
    // One result string, or its `stdout` / `stderr` strings (D1): each part runs the pipeline
    // alone, so the stash holds real lines and every stage sees real newlines.
    let wrapped = unwrap_fields(class, &output);
    let done = catch_unwind(AssertUnwindSafe(|| match &wrapped {
        Some((_, parts)) => parts
            .iter()
            .map(|(key, text)| (Some(*key), run(text)))
            .collect::<Vec<_>>(),
        None => vec![(None, run(&output))],
    }));
    let outs = match done {
        Ok(outs) => outs,
        Err(payload) => {
            emit(
                Level::Error,
                format!(
                    "op=efficiency.fallback tool={tool} err={:?} next=original_output",
                    panic_text(payload.as_ref())
                ),
            );
            return untouched(output);
        }
    };
    if outs.iter().all(|(_, out)| out.stages.is_empty()) {
        return untouched(output);
    }
    for (_, out) in &outs {
        if let Some(elided) = &out.elided
            && let Err(err) = write_stash(&dir, elided)
        {
            emit(
                Level::Error,
                format!(
                    "op=efficiency.stash tool={tool} path={shown}/{}.log err={err:?} next=original_output",
                    elided.hash12
                ),
            );
            return untouched(output);
        }
    }
    let mut stages: Vec<&'static str> = Vec::new();
    for (key, out) in &outs {
        for report in &out.stages {
            let name = stage_name(report.stage);
            let field = match key {
                Some(k) => format!(" field={k}"),
                None => String::new(),
            };
            emit(
                Level::Debug,
                format!(
                    "op=efficiency.stage tool={tool} stage={name} before={} after={}{field}",
                    report.before, report.after
                ),
            );
            if !stages.contains(&name) {
                stages.push(name);
            }
        }
    }
    let stashed = outs.iter().any(|(_, out)| out.elided.is_some());
    let text = match wrapped {
        Some((mut map, _)) => {
            for (key, out) in outs {
                if let Some(key) = key
                    && let Some(slot) = map.get_mut(key)
                {
                    *slot = Value::String(out.text);
                }
            }
            Value::Object(map).to_string()
        }
        None => outs.into_iter().next().map_or(output, |(_, o)| o.text),
    };
    Processed {
        sent: tokens(&text),
        stages,
        stashed,
        text,
        raw,
        class,
    }
}

/// The JSON object of an Exec / Search result holding a string `stdout`, and the text parts to
/// compact (`stdout`, then a string `stderr`). `None` = plain text or another JSON shape.
type Wrapped = (serde_json::Map<String, Value>, Vec<(&'static str, String)>);

fn unwrap_fields(class: ToolClass, output: &str) -> Option<Wrapped> {
    if !matches!(class, ToolClass::Exec | ToolClass::Search) || !output.starts_with('{') {
        return None;
    }
    // silent-ok: plain text that starts with `{` is not a result object; the whole-text path takes it
    let Value::Object(map) = serde_json::from_str::<Value>(output).ok()? else {
        return None;
    };
    let parts: Vec<(&'static str, String)> = ["stdout", "stderr"]
        .into_iter()
        .filter_map(|key| Some((key, map.get(key)?.as_str()?.to_owned())))
        .collect();
    (parts.first()?.0 == "stdout").then_some((map, parts))
}

/// A command failing this many times in a row gets a note ([`LoopGuard`]); the next attempt after
/// [`RETRY_STOP`] - 1 failures is refused. Not configurable (docs/efficiency.md#loop-guard).
pub const RETRY_WARN: usize = 3;
pub const RETRY_STOP: usize = 5;
const TERMINAL: &str = "run_terminal_command";
/// Tools [`LoopGuard`] never judges: `write_todos` has its own ladder in `run.rs`; `task_output`
/// is a polling tool (waiting on a background task repeats the same input by design); `browser`
/// and `computer_use` are stateful host bundles polled with the same input while a page or the
/// desktop settles. The `computer__find|schema|call` gateway is the same bundle ([`LOOP_EXEMPT_PREFIX`]).
/// No tool const exists in this crate for the bundles (their names live in `bot`), so they are named here.
const LOOP_EXEMPT: [&str; 4] = [
    crate::tools::session_tools::WRITE_TODOS,
    crate::tools::background::TASK_OUTPUT,
    "browser",
    "computer_use",
];
const LOOP_EXEMPT_PREFIX: &str = "computer__";
/// A non-error result of these resets the failure streak: the code the command checks may have
/// changed (a child ran, a branch merged).
const DELEGATION: [&str; 3] = ["agent", "send_message", crate::tools::merge::MERGE_BRANCH];

/// `input` with every object's keys sorted, so key order never changes a call's identity.
fn canonical(input: &Value) -> Value {
    match input {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|k| (k.clone(), canonical(&map[k])))
                    .collect(),
            )
        }
        Value::Array(list) => Value::Array(list.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

/// The input object of a call's raw `arguments` as `LlmRunner::dispatch` reads it (empty = `{}`,
/// a JSON string unwrapped up to 3 times); `None` = not an object (dispatch answers Invalid).
pub fn call_input(arguments: &str) -> Option<Value> {
    let mut input = if arguments.trim().is_empty() {
        Value::Object(Default::default())
    } else {
        Value::String(arguments.to_owned())
    };
    for _ in 0..3 {
        let Value::String(text) = &input else { break };
        input = serde_json::from_str(text).ok()?; // silent-ok: invalid JSON is answered by dispatch (Invalid + event)
    }
    input.is_object().then_some(input)
}

/// `Some(true)` = the result of `run_terminal_command` reports a non-zero `exitCode` (the key
/// `tools/terminal.rs` appends after `stdout`); a result without one (timeout, spawn error,
/// background start) is not a counted failure.
fn command_failed(output: &str) -> bool {
    serde_json::from_str::<Value>(output)
        .ok()
        .and_then(|v| v.get("exitCode")?.as_i64())
        .is_some_and(|code| code != 0)
}

/// A `write_file` / `str_replace` result that changed the file: a JSON object without `errorMessage`.
fn edit_succeeded(output: &str) -> bool {
    serde_json::from_str::<Value>(output)
        .ok()
        .is_some_and(|v| v.is_object() && v.get("errorMessage").is_none())
}

/// What D8 (design main-only-repos) appends: the fix for a hook that accepts commits only on the
/// protected branch. Always the child wording: [`LoopGuard`] has no role to branch on.
const MAIN_ONLY_HINT: &str = "this repo's hook may accept commits only on main/master; the owner can add it to [orchestrator] main_only_repos (docs/orchestrator.md#main-only-repos). A child reports it as blocked.";

/// Words a hook that guards the branch refusal uses; `commit` alone is not one (the command echo
/// is stripped by [`output_text`] before the match).
const MAIN_ONLY_WORDS: [&str; 5] = ["hook", "branch", "protected", "allowed", "only"];

/// The output part of a `run_terminal_command` result: `stdout`, `stderr` and `errorMessage`,
/// decoded. The `command` key echoes the command line, which may itself name `master`/`branch`
/// (`git commit -m 'fix master branch'`), so it is never scanned; a result of another shape is
/// scanned whole.
fn output_text(output: &str) -> String {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(output) else {
        return output.to_owned(); // silent-ok: not a terminal result = nothing to strip
    };
    let parts: Vec<&str> = ["stdout", "stderr", "errorMessage"]
        .iter()
        .filter_map(|key| map.get(*key).and_then(Value::as_str))
        .collect();
    if parts.is_empty() {
        return output.to_owned(); // silent-ok: no output key = scan it all
    }
    parts.join("\n")
}

/// `output` names `main`/`master` as a word plus one of [`MAIN_ONLY_WORDS`], case-blind. A token
/// keeps `.`, `_`, `-` and `\` inside it, so `src/main.rs` and `mainline` never read as `main`; a
/// trailing `.`/`,` is dropped, so `commits only on main.` does.
fn names_a_protected_branch(output: &str) -> bool {
    let text = output.to_lowercase();
    let words: Vec<&str> = text
        .split(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '\\')))
        .filter(|word| !word.is_empty())
        .map(|word| word.trim_end_matches(['.', ',', ';', ':', '!', '?', '"', '\'', '`']))
        .collect();
    (words.contains(&"main") || words.contains(&"master"))
        && MAIN_ONLY_WORDS.iter().any(|word| words.contains(word))
}

/// `input`'s `command` runs `git commit`: a command segment (`common::rule_hook::segments`) whose
/// words hold `git` followed by `commit` (`git -C <dir> commit` too).
/// ponytail: word scan, flags not parsed; a false hit only appends one heuristic hint.
fn runs_git_commit(input: &Value) -> bool {
    let Some(command) = input.get("command").and_then(Value::as_str) else {
        return false;
    };
    common::rule_hook::segments(command).iter().any(|segment| {
        let words: Vec<&str> = segment.split_whitespace().collect();
        words
            .iter()
            .position(|word| *word == "git")
            .is_some_and(|git| words[git + 1..].contains(&"commit"))
    })
}

/// The result is a JSON object carrying `errorMessage` (`tools::terminal::error_message`).
pub(crate) fn has_error_message(output: &str) -> bool {
    serde_json::from_str::<Value>(output)
        .ok()
        .is_some_and(|v| v.get("errorMessage").is_some())
}

/// D8: a failed `git commit` in a repo not marked main-only ([`crate::shell_guard::main_only`],
/// the thread's test seam then the env) whose result names `main`/`master` as a word plus a
/// hook/branch word (case-blind) gets one note. Heuristic only: it never changes the flow.
fn main_only_hint(
    tool: &str,
    input: &Value,
    output: &str,
    emit: &mut dyn FnMut(Level, String),
) -> Option<String> {
    if tool != TERMINAL
        || !command_failed(output)
        || crate::shell_guard::main_only()
        || !runs_git_commit(input)
        || !names_a_protected_branch(&output_text(output))
    {
        return None;
    }
    emit(
        Level::Info,
        format!("op=efficiency.main_only_hint tool={tool}"),
    );
    Some(MAIN_ONLY_HINT.to_owned())
}

fn refusal(status: &str, cause: String, retry: &str) -> String {
    format!(
        "[NOT_RUN] {}",
        serde_json::json!({"status": status, "cause": cause, "retry": retry})
    )
}

/// What [`LoopGuard::before`] decides for a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Before {
    /// Run it; the text (if any) is a note to append after this step's results.
    Run(Option<String>),
    /// Do not run it: this is its tool result (`[NOT_RUN] {..}`).
    Refuse(String),
}

/// Live loop guard (docs/efficiency.md#loop-guard, design P0.6): one per run. Identical
/// consecutive calls (tool name + sha256 of the key-sorted input) get a note at `loop_warn` and are
/// refused at `loop_stop`; the same `run_terminal_command` command failing gets a note at
/// [`RETRY_WARN`] and is refused at [`RETRY_STOP`]. A successful `write_file` / `str_replace`
/// resets both. Notes and refusals are new messages (C5); the [`LOOP_EXEMPT`] tools are never
/// judged (`write_todos`, `task_output`), though each still breaks an identical run.
#[derive(Debug, Default)]
pub struct LoopGuard {
    /// Identity of the previous call (tool, input hash) and the run length counting it.
    last: Option<(String, String)>,
    run: usize,
    /// First non-empty line of the last result of a call that ran: the `loop_stopped` cause names it.
    last_result: Option<String>,
    /// sha256 of the command that failed last and its consecutive failures.
    failing: Option<(String, usize)>,
}

impl LoopGuard {
    fn on(cfg: &Config) -> bool {
        cfg.enabled && cfg.loop_warn > 0
    }

    fn reset(&mut self) {
        *self = LoopGuard::default();
    }

    /// Judges a call before it runs; `arguments` = the call's raw argument text. Counts the call
    /// whether it is run or refused (a model repeating a refused call stays refused).
    pub fn before(
        &mut self,
        cfg: &Config,
        tool: &str,
        arguments: &str,
        emit: &mut dyn FnMut(Level, String),
    ) -> Before {
        if !Self::on(cfg) {
            return Before::Run(None);
        }
        let Some(input) = call_input(arguments) else {
            self.last = None; // an invalid call breaks the run; dispatch answers it
            self.run = 0;
            return Before::Run(None);
        };
        let id = (
            tool.to_owned(),
            sha256_hex(canonical(&input).to_string().as_bytes()),
        );
        self.run = if self.last.as_ref() == Some(&id) {
            self.run + 1
        } else {
            1
        };
        self.last = Some(id);
        if LOOP_EXEMPT.contains(&tool) || tool.starts_with(LOOP_EXEMPT_PREFIX) {
            return Before::Run(None);
        }
        let run = self.run;
        let mut log = |kind: &str, action: &str, n: usize| {
            emit(
                Level::Info,
                format!("op=efficiency.loop_guard kind={kind} tool={tool} run={n} action={action}"),
            );
        };
        if cfg.loop_stop > 0 && run >= cfg.loop_stop {
            log("identical", "refuse", run);
            let cause = match &self.last_result {
                Some(line) => format!(
                    "{tool} was called with the same arguments {run} times in a row; last result: {line}"
                ),
                None => format!("{tool} was called with the same arguments {run} times in a row"),
            };
            return Before::Refuse(refusal(
                "loop_stopped",
                cause,
                "change the arguments, use another tool, or explain the blocker to the user",
            ));
        }
        if tool == TERMINAL
            && let Some((hash, fails)) = &self.failing
            && Some(hash.as_str()) == command_hash(&input).as_deref()
            && fails + 1 >= RETRY_STOP
        {
            log("retry", "refuse", fails + 1);
            return Before::Refuse(refusal(
                "retry_stopped",
                format!("the same command failed {fails} times in a row"),
                "change the command or fix the cause; do not run it unchanged",
            ));
        }
        if run >= cfg.loop_warn {
            log("identical", "note", run);
            return Before::Run(Some(format!(
                "You have called {tool} with the same arguments {run} times in a row. If you are waiting on something, use task_output or wait longer between checks; otherwise change the arguments, use another tool, or explain the blocker to the user."
            )));
        }
        Before::Run(None)
    }

    /// Reads the result of a call that ran: a successful edit resets the guard; a non-error
    /// `agent` / `send_message` / `merge_branch` result resets the failure streak; a
    /// `run_terminal_command` result updates the failure streak and may return a note; a failed
    /// `git commit` in an unmarked repo adds [`MAIN_ONLY_HINT`] (joined when both apply).
    pub fn after(
        &mut self,
        cfg: &Config,
        tool: &str,
        input: &Value,
        output: &str,
        emit: &mut dyn FnMut(Level, String),
    ) -> Option<String> {
        let retry = self.guard_after(cfg, tool, input, output, emit);
        let hint = main_only_hint(tool, input, output, emit);
        match (retry, hint) {
            (Some(retry), Some(hint)) => Some(format!("{retry} {hint}")),
            (retry, hint) => retry.or(hint),
        }
    }

    /// The guard half of [`LoopGuard::after`]: the failure streak and its [`RETRY_WARN`] note.
    fn guard_after(
        &mut self,
        cfg: &Config,
        tool: &str,
        input: &Value,
        output: &str,
        emit: &mut dyn FnMut(Level, String),
    ) -> Option<String> {
        if !Self::on(cfg) {
            return None;
        }
        if matches!(tool, "write_file" | "str_replace") && edit_succeeded(output) {
            self.reset();
            return None;
        }
        // Every call that ran records its first line: the `loop_stopped` cause names it (a refused
        // call never gets here, so it keeps the previous line).
        self.last_result = first_line(output);
        // `error_message` is the one error shape of these tools; anything else (a refusal text,
        // a JSON answer) counts as success: fail toward reset.
        if DELEGATION.contains(&tool) && !has_error_message(output) {
            self.failing = None;
            return None;
        }
        if tool != TERMINAL {
            return None;
        }
        let hash = command_hash(input)?;
        if !command_failed(output) {
            self.failing = None;
            return None;
        }
        let n = match &self.failing {
            Some((h, n)) if *h == hash => n + 1,
            _ => 1,
        };
        self.failing = Some((hash, n));
        if n < RETRY_WARN {
            return None;
        }
        emit(
            Level::Info,
            format!("op=efficiency.loop_guard kind=retry tool={tool} run={n} action=note"),
        );
        Some(format!(
            "The same command has failed {n} times in a row. Do not run it again unchanged: read the error, change the command or the code, or explain the blocker to the user."
        ))
    }
}

/// Max characters of a result's first line kept in a `loop_stopped` cause.
const LAST_RESULT_CHARS: usize = 200;

/// The first non-empty line of a tool result, trimmed and capped at [`LAST_RESULT_CHARS`]
/// (char-boundary safe): what a refused identical call names.
fn first_line(output: &str) -> Option<String> {
    let line = output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    Some(match line.char_indices().nth(LAST_RESULT_CHARS) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_owned(),
    })
}

/// sha256 of a call's `command` string.
fn command_hash(input: &Value) -> Option<String> {
    Some(sha256_hex(input.get("command")?.as_str()?.as_bytes()))
}

/// The `read_files` tool name (the one tool [`ReadLedger`] reads and the write tools it forgets on).
pub const READ_FILES: &str = "read_files";
/// Stage name of a stubbed `read_files` result on the efficiency line.
pub const READ_DEDUP_STAGE: &str = "read_dedup";
const STUB_MARK: &str = "[unchanged since your read in tool call ";

/// A `read_files` result after stubbing: the text to send and the tokens it had before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stubbed {
    pub text: String,
    pub raw: usize,
}

/// Read dedup (docs/efficiency.md#read-dedup, design P0.3): one per run (a child is its own
/// process). Key = (entry `path`, sha256 of the entry `content`) = the delivered bytes, so any
/// window returning the same bytes matches and a changed file never does. Value = (tool_call_id,
/// sha256 of the whole tool message as pushed to history) of the full delivery.
#[derive(Debug, Default)]
pub struct ReadLedger {
    seen: HashMap<(String, String), (String, String)>,
}

/// The `{path, content, ..}` entries of a `read_files` output; `None` for anything else (error
/// text, a parts array, an entry of another shape): fail closed, the output stays untouched.
fn entries(output: &str) -> Option<Vec<Value>> {
    let Ok(Value::Array(list)) = serde_json::from_str::<Value>(output) else {
        return None;
    };
    let shaped = |e: &Value| {
        e.get("path").is_some_and(Value::is_string)
            && e.get("content").is_some_and(Value::is_string)
    };
    list.iter().all(shaped).then_some(list)
}

/// A status string or a budget cut, not file content: never stubbed, never recorded.
fn not_content(content: &str) -> bool {
    content.contains(TOO_LARGE)
        || content.starts_with(STUB_MARK)
        || [BLOCKED, DOES_NOT_EXIST, OUTSIDE_PROJECT, READ_ERROR]
            .iter()
            .any(|s| content.starts_with(s))
}

impl ReadLedger {
    /// Replaces the `content` of every entry already delivered in full, unchanged and still in
    /// `history`, with the stub (C1: the new result only, before it enters history). `None` =
    /// nothing stubbed (off, `fresh: true`, not a file list, no match).
    pub fn stub(
        &self,
        cfg: &Config,
        input: &Value,
        output: &str,
        history: &[Message],
        tokens: &dyn Fn(&str) -> usize,
        emit: &mut dyn FnMut(Level, String),
    ) -> Option<Stubbed> {
        if !cfg.enabled || !cfg.read_dedup || input.get("fresh") == Some(&Value::Bool(true)) {
            return None;
        }
        let mut list = entries(output)?;
        let mut stubbed = false;
        for entry in &mut list {
            let (Some(path), Some(content)) = (
                entry["path"].as_str().map(str::to_owned),
                entry["content"].as_str().map(str::to_owned),
            ) else {
                continue;
            };
            if not_content(&content) {
                continue;
            }
            let sha = sha256_hex(content.as_bytes());
            let Some((id, message_sha)) = self.seen.get(&(path.clone(), sha.clone())) else {
                continue;
            };
            let intact = history.iter().any(|m| {
                matches!(m, Message::Tool { tool_call_id, content }
                    if tool_call_id == id && sha256_hex(content.as_bytes()) == *message_sha)
            });
            if !intact {
                continue;
            }
            entry["content"] = Value::String(format!(
                "{STUB_MARK}{id} (sha {}); content is above. Pass fresh: true to read it again]",
                &sha[..8]
            ));
            emit(
                Level::Info,
                format!("op=efficiency.read_dedup path={path:?} of={id}"),
            );
            stubbed = true;
        }
        stubbed.then(|| Stubbed {
            text: Value::Array(list).to_string(),
            raw: tokens(output),
        })
    }

    /// Records the full (non-stub) entries of the `read_files` message about to be pushed as
    /// `tool_call_id`; a stubbed entry keeps its earlier record.
    pub fn record(&mut self, cfg: &Config, tool_call_id: &str, message: &str) {
        if !cfg.enabled || !cfg.read_dedup {
            return;
        }
        let Some(list) = entries(message) else {
            return;
        };
        let message_sha = sha256_hex(message.as_bytes());
        for entry in &list {
            let (Some(path), Some(content)) = (entry["path"].as_str(), entry["content"].as_str())
            else {
                continue;
            };
            if not_content(content) {
                continue;
            }
            self.seen.insert(
                (path.to_owned(), sha256_hex(content.as_bytes())),
                (tool_call_id.to_owned(), message_sha.clone()),
            );
        }
    }

    /// A `write_file` / `str_replace` result: drops every record of the written path (resolved
    /// as `read_files` displays it). A result that reports `errorMessage` changed nothing; any
    /// other text (even a crash) forgets, the fail-closed side.
    pub fn forget(
        &mut self,
        cwd: &Path,
        input: &Value,
        output: &str,
        emit: &mut dyn FnMut(Level, String),
    ) {
        let Some(raw) = input.get("path").and_then(Value::as_str) else {
            return;
        };
        if serde_json::from_str::<Value>(output)
            .ok()
            .is_some_and(|v| v.get("errorMessage").is_some())
        {
            return;
        }
        let shown = paths::resolve(cwd, raw)
            .display
            .to_string_lossy()
            .into_owned();
        let before = self.seen.len();
        self.seen.retain(|(path, _), _| *path != shown);
        let dropped = before - self.seen.len();
        if dropped > 0 {
            emit(
                Level::Info,
                format!("op=efficiency.read_forget path={shown:?} dropped={dropped}"),
            );
        }
    }
}
