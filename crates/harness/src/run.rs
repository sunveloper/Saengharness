// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! The agent loop: one turn = steps over the `common::llm` stream until a step ends the turn.
//! Rules: docs/harness.md#agent-loop.

use std::path::Path;

use common::llm::{
    CallOptions, CallUsage, ChatRequest, FinishReason, LiveUsage, LlmClient, LlmError, Message,
    Recovery, RecoverySource, Segment, StreamEnd, StreamEvent, ThinkTagStream, ToolCall,
    classify_provider_error, classify_stream_end, classify_thrown, history_leaks_think_tags,
    strip_think_scaffolding,
};
use futures_util::StreamExt;
use serde_json::{Value, json};

use crate::agent::{Host, Runner, Turn};
use crate::compact;
use crate::efficiency;
use crate::events::Event;
use crate::log::{Level, Logger};
use crate::policy_guard::{self, Judgement, Refusal};
use crate::send_file;
use crate::session::{Output, RunState};
use crate::shell_guard::{self, TurnGuard};
use crate::tools::files::count_tokens;
use crate::tools::session_tools::{
    self, ASK_USER, TODO_LOOP_CHILD_STOP_AT, TODO_LOOP_RECOVER_AT, TODO_LOOP_STOP_AT,
    TODO_LOOP_STOP_MESSAGE, WRITE_TODOS,
};
use crate::tools::{Tool, ToolCtx, ToolError, image, notebook};

/// `MAX_AGENT_STEPS_DEFAULT`: LLM steps per turn.
pub const MAX_AGENT_STEPS: u32 = 2000;
/// `STEP_WARNING_MESSAGE`: the reply when the step budget runs out.
pub const STEP_WARNING: &str = "I've made quite a few responses in a row. Let me pause here to make sure we're still on the right track. Please let me know if you'd like me to continue or if you'd like to guide me in a different direction.";
const STEP_LIMIT_NOTE: &str = "<system>The assistant has responded too many times in a row. The assistant's turn has automatically been ended. The maximum number of responses can be configured via maxAgentSteps.</system>";
/// `MAX_CONSECUTIVE_STREAM_RECOVERIES`; the value lives in `common::llm` (`retry_cap`).
pub const MAX_RECOVERIES: u32 = RecoverySource::StreamInterrupted.retry_cap(true);
/// Consecutive `agent`/`send_message` calls without a task the run answers before it stops
/// (design output-limit-retry, Part B).
pub const MISSING_TASK_STOP: u32 = 3;
/// Connect retries per LLM call.
pub const MAX_RETRIES: u32 = 3;
/// `STATE_SNAPSHOT_INTERRUPTION_MESSAGE`: closes every snapshot, so a killed turn's session says
/// it was cut off.
pub const INTERRUPTION_MESSAGE: &str =
    "The session ended before this response completed. Partial progress has been preserved.";
/// The common guard default (`GuardLimits::enabled`); recoveries of guard sources never retry.
const GUARDS_ENABLED: bool = true;

/// Builds the session's system prompt template for `(cwd, model)` (`prompt::build`).
pub type BuildPrompt = Box<dyn Fn(&Path, &str) -> String + Send + Sync>;

/// Called once per turn before the prompt joins the history: `(prompt, history, tool names)`;
/// `Some(block)` is appended to this turn's prompt (`"{prompt}\n\n{block}"`). The bin's curated
/// memory review nudge. docs/harness.md#memory-tool.
pub type PromptHook = Box<dyn Fn(&str, &[Message], &[String]) -> Option<String> + Send + Sync>;

/// Builds the provider client for a model id, e.g. `deepseek-v4-flash`.
pub type Connect = Box<dyn Fn(&str) -> Result<LlmClient, String> + Send + Sync>;

/// Builds the tools for a turn's project dir (`Turn::cwd`).
pub type ToolsFor = Box<dyn Fn(&Path) -> Vec<Box<dyn Tool>> + Send + Sync>;

pub struct LlmRunner {
    connect: Connect,
    tools: Vec<Box<dyn Tool>>,
    build_prompt: BuildPrompt,
    pub prompt_hook: Option<PromptHook>,
    /// Set: the tools are rebuilt from each turn's cwd (`--cwd`), replacing `tools`.
    pub tools_for: Option<ToolsFor>,
    pub max_steps: u32,
    /// Provider name in the unsupported-field warning ([`PROVIDER_ENV`]); blank = `provider`.
    pub provider: String,
    /// `(name, task id)` of every background sub-agent still running; a final answer while one
    /// runs is held. Default = none.
    pub running_agents: RunningAgents,
    /// The brief write scope of a role run (env `SAENGHARNESS_POLICY_SCOPE`, `from_env`); `None` =
    /// no limit for the orchestrator, no code writes for a coder. docs/orchestrator.md#guard-engine.
    pub scope: Option<common::policy::Scope>,
    /// Kills every running background task (an orchestrator violation); returns how many.
    /// `from_env` = the process registry; default = none (tests share one process).
    pub stop_background: StopBackground,
    /// This run is a sub-agent (`agents::nested()` in `from_env`): its final answer goes to an
    /// LLM and must be English (D12, docs/orchestrator.md#language-guard). Default = top level,
    /// never checked.
    pub nested: bool,
    /// P1 soft blocking (env `SAENGHARNESS_POLICY_SOFT`, `from_env`): a refusal below the strike
    /// limit refuses the call and the turn goes on; `false` = every refusal stops the turn.
    /// `from_env`: on unless the env is `0`/`false`; default (`new`, tests) = off, today's stop.
    pub soft_block: bool,
    /// Owner approval card settings (`approval::Settings::from_env` in `from_env`; a sub-agent
    /// never asks, D-A3). Default (`new`, tests) = off: no ask-tier key, today's behavior.
    pub approval: crate::approval::Settings,
    /// Tool-result processing (`efficiency::Config::from_env` in `from_env`; default = on).
    pub efficiency: efficiency::Config,
    log: Logger,
}

pub type StopBackground = Box<dyn Fn() -> usize + Send + Sync>;

pub type RunningAgents = Box<dyn Fn() -> Vec<(String, String)> + Send + Sync>;

impl LlmRunner {
    pub fn new(connect: Connect, tools: Vec<Box<dyn Tool>>, build_prompt: BuildPrompt) -> Self {
        LlmRunner {
            connect,
            tools,
            build_prompt,
            prompt_hook: None,
            tools_for: None,
            max_steps: MAX_AGENT_STEPS,
            provider: String::new(),
            running_agents: Box::new(Vec::new),
            scope: None,
            stop_background: Box::new(|| 0),
            nested: false,
            soft_block: false,
            approval: crate::approval::Settings::default(),
            efficiency: efficiency::Config::default(),
            log: Logger::from_env(),
        }
    }

    /// Production runner: endpoint and settings from the process env (the profile).
    pub fn from_env(tools: Vec<Box<dyn Tool>>) -> Self {
        let build = |cwd: &Path, model: &str| {
            crate::prompt::build_for(
                cwd,
                std::env::home_dir().as_deref(),
                model,
                &crate::tools::agents::parent_id(),
            )
        };
        let connect = |model: &str| {
            let config = client_config(model, &|k| std::env::var(k).ok())?;
            LlmClient::new(config).map_err(|e| e.to_string())
        };
        let mut runner = Self::new(Box::new(connect), tools, Box::new(build));
        runner.provider = std::env::var(PROVIDER_ENV).unwrap_or_default(); // silent-ok: unset = generic name in the warning
        runner.running_agents = Box::new(|| crate::tools::background::global().running_agents());
        runner.scope =
            policy_guard::scope_from(std::env::var(common::policy::SCOPE_ENV).ok().as_deref());
        runner.stop_background = Box::new(|| crate::tools::background::global().stop_all());
        runner.nested = crate::tools::agents::nested();
        runner.soft_block =
            policy_guard::parse_soft(std::env::var(policy_guard::SOFT_ENV).ok().as_deref()); // silent-ok: unset = soft blocking on
        if !runner.nested {
            runner.approval = crate::approval::Settings::from_env();
        }
        runner.efficiency = efficiency::Config::from_env();
        runner
    }
}

/// What the ladder decided for one refusal ([`LlmRunner::judge_refusal`]).
struct Verdict {
    step: policy_guard::Step,
    strike: u32,
    of: u32,
    repeat: u32,
}

/// Env holding the profile's provider name (`[provider_<name>]`), shown in the
/// unsupported-field warning; unset = `provider`.
pub const PROVIDER_ENV: &str = "SAENGHARNESS_LLM_PROVIDER";

/// `error` event source of an unsupported-field warning (the bot puts these above the reply).
pub const UNSUPPORTED_SOURCE: &str = "unsupported";

/// `⚠️ <provider>: <feature> not supported (HTTP <status>)`.
pub fn unsupported_warning(provider: &str, feature: &str, status: u16) -> String {
    let provider = Some(provider.trim())
        .filter(|p| !p.is_empty())
        .unwrap_or("provider");
    format!("⚠️ {provider}: {feature} not supported (HTTP {status})")
}

/// Optional parts of a request a provider may reject with 400: the client's `extra_body` keys,
/// then `image input` when a message carries a picture.
fn optional_features(client: &LlmClient, request: &ChatRequest) -> Vec<String> {
    let mut features = client.extra_keys();
    if request
        .messages
        .iter()
        .any(|m| matches!(m, Message::Image { .. }))
    {
        features.push("image input".into());
    }
    features
}

/// Env holding the profile's OpenAI-compatible base URL (`[provider_<name>] base_url`).
pub const BASE_URL_ENV: &str = "SAENGHARNESS_LLM_BASE_URL";
/// Env holding its key (`[provider_<name>] api_key`); unset or blank = no auth header.
pub const API_KEY_ENV: &str = "SAENGHARNESS_LLM_API_KEY";

/// Env holding the profile's effort (`[profile_<name>] effort`), sent as `reasoning_effort`;
/// unset or blank = not sent.
pub const EFFORT_ENV: &str = "SAENGHARNESS_LLM_EFFORT";

/// Env holding extra request headers as a JSON object of string values (provider identity
/// headers, e.g. OpenCode Go's `x-opencode-session`, built by the bot per thread); unset, blank
/// or `{}` = none.
pub const HEADERS_ENV: &str = "SAENGHARNESS_LLM_HEADERS";

/// Loopback-only header naming the logical agent (`main` or a child's `SAENGHARNESS_AGENT_NAME`)
/// when calling a bot-owned local proxy (`saengharness-thread-*` bearer).
pub const AGENT_HEADER: &str = "x-saengharness-agent";

/// Loopback-only per-run header identifying one logical harness turn when calling a bot-owned
/// local proxy (lets `chatgpt_api` scope `x-codex-turn-state` to one turn).
pub const TURN_HEADER: &str = "x-saengharness-turn";

const THREAD_KEY_PREFIX: &str = "saengharness-thread-";

/// Whether `base` is an HTTP(S) URL whose host is loopback (`127.0.0.1`, `localhost`, or `[::1]`).
fn is_loopback_base_url(base: &str) -> bool {
    let trimmed = base.trim();
    let Some(rest) = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let hostport = authority
        .rsplit_once('@')
        .map_or(authority, |(_, after)| after);
    if let Some(after_open) = hostport.strip_prefix('[') {
        return after_open
            .split_once(']')
            .is_some_and(|(host, _)| host == "::1");
    }
    let host = hostport.split_once(':').map_or(hostport, |(h, _)| h);
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1"
}

fn random_turn_id() -> String {
    let mut b = [0u8; 16];
    if getrandom::fill(&mut b).is_err() {
        // ponytail: no OS randomness; clock nanos + monotonic counter keep turn ids distinct per run.
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            // silent-ok: clock before epoch falls back to zero + atomic counter
            .unwrap_or_default();
        b[..8].copy_from_slice(&(nanos as u64).to_le_bytes());
        b[8..].copy_from_slice(
            &SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                .to_le_bytes(),
        );
    }
    b.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Client for a model id at the profile endpoint: [`BASE_URL_ENV`] (required, a hard error naming
/// it when missing) + [`API_KEY_ENV`] (optional) + [`EFFORT_ENV`] (optional) + [`HEADERS_ENV`]
/// (optional). The model id goes to the API as is.
pub fn client_config(
    model: &str,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<common::llm::ClientConfig, String> {
    let set = |key: &str| env(key).filter(|v| !v.trim().is_empty());
    let base = set(BASE_URL_ENV).ok_or_else(|| {
        format!("{BASE_URL_ENV} is not set: the harness needs the profile's provider URL")
    })?;
    let mut config = common::llm::ClientConfig::openai_compatible(&base, set(API_KEY_ENV), model)
        .map_err(|e| e.to_string())?;
    if let Some(headers) = set(HEADERS_ENV) {
        config.headers = headers_from(&headers)?;
    }
    if is_loopback_base_url(&base)
        && config
            .api_key
            .as_deref()
            .is_some_and(|k| k.trim().starts_with(THREAD_KEY_PREFIX))
    {
        let has_agent = config
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case(AGENT_HEADER));
        let has_turn = config
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case(TURN_HEADER));
        if !has_agent {
            let agent = set(crate::tools::agents::NAME_ENV)
                .map(|v| v.trim().to_owned())
                .unwrap_or_else(|| "main".to_owned());
            config.headers.push((AGENT_HEADER.to_owned(), agent));
        }
        if !has_turn {
            config
                .headers
                .push((TURN_HEADER.to_owned(), random_turn_id()));
        }
    }
    if let Some(effort) = set(EFFORT_ENV) {
        let mut body = serde_json::Map::new();
        body.insert("reasoning_effort".into(), effort.trim().into());
        config.extra_body = Some(body);
    }
    // A positive integer, else the 280 s default.
    if let Some(secs) = env(IDLE_TIMEOUT_ENV)
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|s| *s > 0)
    {
        config.guards.idle_timeout = std::time::Duration::from_secs(secs);
    }
    config.guards.idle_trip_warn = bot_retries_idle(env);
    if let Some(cap) = env(MAX_OUTPUT_TOKENS_ENV)
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|n| *n > 0)
    {
        config.guards.max_tokens = cap;
        config.guards.nonstream_max_tokens = cap;
    }
    Ok(config)
}

/// Env holding the profile's output cap (`[profile_<name>] max_output_tokens`), sent as
/// `max_tokens`; unset, zero or junk = the guard default (131072).
pub const MAX_OUTPUT_TOKENS_ENV: &str = "SAENGHARNESS_MAX_OUTPUT_TOKENS";

/// [`HEADERS_ENV`] parsed: a JSON object of header names to string values, in name order. A
/// malformed value is a hard error naming the env (the bot always writes valid JSON).
fn headers_from(raw: &str) -> Result<Vec<(String, String)>, String> {
    let value: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("{HEADERS_ENV} is not valid JSON: {e}"))?;
    let Some(map) = value.as_object() else {
        return Err(format!(
            "{HEADERS_ENV} must be a JSON object of header names to string values"
        ));
    };
    map.iter()
        .map(|(name, value)| match value.as_str() {
            Some(value) => Ok((name.clone(), value.to_owned())),
            None => Err(format!(
                "{HEADERS_ENV}: header {name:?} needs a string value"
            )),
        })
        .collect()
}

/// The bot retries this run once on the idle-timeout text ([`common::llm::GuardLimits::BOT_IDLE_RETRY_ENV`] =
/// `1`): the idle trip and its give-up line log WARN.
pub fn bot_retries_idle(env: &dyn Fn(&str) -> Option<String>) -> bool {
    env(common::llm::GuardLimits::BOT_IDLE_RETRY_ENV).is_some_and(|v| v.trim() == "1")
}

/// The give-up log line for a recovery that ends the run: `(level, message)`. A source that never
/// retries (guard trips, output limit) says so; only an exhausted streak is "repeated". An idle
/// timeout the bot retries is WARN, everything else ERROR.
pub fn give_up_log(source: RecoverySource, streak: u32, bot_retries_idle: bool) -> (Level, String) {
    let message = if source.is_retryable(GUARDS_ENABLED) {
        format!("Giving up after {streak} stream recoveries")
    } else {
        format!(
            "Giving up: a {} recovery is never retried in-process",
            source.as_str()
        )
    };
    let level = if bot_retries_idle && source == RecoverySource::Timeout {
        Level::Warn
    } else {
        Level::Error
    };
    (level, message)
}

/// Env override of the stream idle timeout (seconds), `LLM_IDLE_TIMEOUT_SECONDS`.
pub const IDLE_TIMEOUT_ENV: &str = "LLM_IDLE_TIMEOUT_SECONDS";

/// `dropUnansweredToolCalls`: a call is answered by a tool message before the next user/system
/// message (or the end); unanswered calls are removed, then assistants left empty are dropped.
pub fn drop_unanswered_tool_calls(messages: Vec<Message>) -> Vec<Message> {
    let mut unanswered: Vec<(usize, String)> = Vec::new();
    let mut pending: Vec<(usize, String)> = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        match message {
            Message::Assistant { tool_calls, .. } => {
                pending.extend(tool_calls.iter().map(|c| (index, c.id.clone())));
            }
            Message::Tool { tool_call_id, .. } => pending.retain(|(_, id)| id != tool_call_id),
            Message::User(_) | Message::System(_) => unanswered.append(&mut pending),
            // A tool's picture follows its results; it answers nothing and closes nothing.
            Message::Image { .. } => {}
        }
    }
    unanswered.append(&mut pending);
    if unanswered.is_empty() {
        return messages;
    }
    messages
        .into_iter()
        .enumerate()
        .filter_map(|(index, message)| match message {
            Message::Assistant {
                text,
                reasoning,
                mut tool_calls,
            } => {
                tool_calls.retain(|c| !unanswered.contains(&(index, c.id.clone())));
                let empty = text.is_empty() && reasoning.is_empty() && tool_calls.is_empty();
                (!empty).then_some(Message::Assistant {
                    text,
                    reasoning,
                    tool_calls,
                })
            }
            other => Some(other),
        })
        .collect()
}

/// What a snapshot saves: the history as if the session ended now (`getCancelledRunState`).
pub fn interrupted_state(history: &[Message], template: &str) -> RunState {
    let mut messages = drop_unanswered_tool_calls(history.to_vec());
    messages.push(Message::User(system(INTERRUPTION_MESSAGE)));
    RunState {
        messages,
        output: Output::Error {
            message: INTERRUPTION_MESSAGE.into(),
            kind: None,
        },
        system: template.into(),
        ended_at: Some(chrono::Utc::now().timestamp_millis()),
    }
}

/// Final answers held while background agents run, before the turn ends anyway.
const MAX_AGENT_HOLDS: u32 = 3;

/// The note a held final answer gets: who still runs and what to do.
fn hold_note(running: &[(String, String)]) -> String {
    let list = running
        .iter()
        .map(|(name, id)| format!("{name} ({id})"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Your turn cannot end yet: background sub-agents are still running: {list}. Every background task is killed when this turn ends, and a scheduled wakeup does not keep them alive. Wait for each with task_output (wait_seconds up to 600, repeat until it exits), review its result, then answer; or kill one you no longer need with task_output stop: true."
    )
}

/// Rewrite notes a sub-agent's non-English final answer gets before it passes flagged (D12).
pub const MAX_LANGUAGE_REWRITES: u32 = 2;

/// First-line prefix of a sub-agent's answer still not English after the rewrite notes.
pub const NOT_ENGLISH_FLAG: &str = "[NOT_ENGLISH]";

/// The note a sub-agent's non-English final answer gets (English, like every prompt).
fn language_note(refusal: &common::policy::NotEnglish) -> String {
    format!(
        "Your final answer goes to the agent that started you, and that caller reads English only. It is not English: {}. Rewrite your whole final answer in English; quote a non-English string the task needs (an i18n label, a user message) in backticks or a code fence, at most {} non-English letters in total.",
        refusal.reason(),
        common::policy::MAX_QUOTED_NON_ENGLISH
    )
}

fn system(text: &str) -> String {
    format!("<system>{text}</system>")
}

/// ROADMAP M5: after a compaction the Notebook digest note (authoritative over anything older).
fn push_digest(history: &mut Vec<Message>, session_dir: &Path, role: Option<common::policy::Role>) {
    compact::append_evidence_block(history, session_dir);
    if let Some(note) = notebook::digest_note(session_dir, role) {
        history.push(Message::User(system(&note)));
    }
}

/// `{"k":v,...}` in the given key order, absent values skipped (serde_json maps sort keys).
fn ordered_json(fields: &[(&str, Option<Value>)]) -> String {
    let pairs: Vec<String> = fields
        .iter()
        .filter_map(|(key, value)| value.as_ref().map(|v| format!("\"{key}\":{v}")))
        .collect();
    format!("{{{}}}", pairs.join(","))
}

/// `SAENGHARNESS_USAGE {json}`: one line per LLM call, absent fields skipped. After the provider's
/// counters: the request's tool-schema tokens, its `context_tokens` estimate and, when an event
/// changed the prompt prefix since the previous call, the `+`-joined reasons
/// (docs/harness.md, "Usage on stderr").
fn usage_line(
    usage: &CallUsage,
    schema_tokens: usize,
    estimate: usize,
    prefix_break: Option<&str>,
) -> Option<String> {
    if usage.input.is_none() && usage.output.is_none() {
        return None;
    }
    let json = ordered_json(&[
        ("input", usage.input.map(Value::from)),
        ("output", usage.output.map(Value::from)),
        ("tok_per_s", usage.tok_per_s.map(Value::from)),
        ("prompt_n", usage.prompt_n.map(Value::from)),
        ("prompt_tok_per_s", usage.prompt_tok_per_s.map(Value::from)),
        ("cache_hit", usage.cache_hit.map(Value::from)),
        ("cache_write", usage.cache_write.map(Value::from)),
        ("schema_tokens", Some(Value::from(schema_tokens))),
        ("estimate", Some(Value::from(estimate))),
        ("prefix_break", prefix_break.map(Value::from)),
    ]);
    Some(format!("SAENGHARNESS_USAGE {json}"))
}

/// `SAENGHARNESS_EFFICIENCY {json}`: one line per tool result (what the model gets after
/// `efficiency::process`). `class` = the tool's class name, `raw` = tokens before, `sent` =
/// tokens pushed, `stages` = the kept stages, `stashed` = the full text went to the stash.
fn efficiency_line(tool: &str, done: &efficiency::Processed) -> String {
    let json = ordered_json(&[
        ("tool", Some(Value::from(tool))),
        (
            "class",
            Some(Value::from(efficiency::class_name(done.class))),
        ),
        ("raw", Some(Value::from(done.raw))),
        ("sent", Some(Value::from(done.sent))),
        ("stages", Some(Value::from(done.stages.clone()))),
        ("stashed", Some(Value::from(done.stashed))),
    ]);
    format!("SAENGHARNESS_EFFICIENCY {json}")
}

/// Message count and total tool-call count: a drop changes either.
fn history_shape(history: &[Message]) -> (usize, usize) {
    let calls: usize = history
        .iter()
        .map(|m| match m {
            Message::Assistant { tool_calls, .. } => tool_calls.len(),
            _ => 0,
        })
        .sum();
    (history.len(), calls)
}

/// `SAENGHARNESS_USAGE_LIVE {json}`: at most every 5 s while streaming.
fn live_line(usage: &LiveUsage) -> String {
    let json = ordered_json(&[
        ("input", usage.input.map(Value::from)),
        ("output", Some(Value::from(usage.output))),
        ("tok_per_s", usage.tok_per_s.map(Value::from)),
    ]);
    format!("SAENGHARNESS_USAGE_LIVE {json}")
}

/// Give-up text once recoveries run out (or a source that never retries).
fn give_up(recovery: &Recovery) -> String {
    let base = match recovery.source {
        RecoverySource::StreamInterrupted => {
            "The connection kept dropping mid-response after several retries. Please check your network connection and try again.".to_string()
        }
        RecoverySource::OutputLimit => {
            "The model ended after reasoning without producing a response. Try a simpler request or a different model.".to_string()
        }
        RecoverySource::ProviderError => {
            "The model provider kept returning errors mid-response after several retries. Try again in a moment, or switch to a different model.".to_string()
        }
        // Guard trips: the trip's own text is the recovery message.
        _ => recovery.message.clone(),
    };
    let message = match &recovery.detail {
        Some(detail) => format!("{base}\n\nLast error: {detail}"),
        None => base,
    };
    // The `Agent run error: ` prefix is dropped for network, server and timeout errors.
    match recovery.source {
        RecoverySource::StreamInterrupted
        | RecoverySource::ProviderError
        | RecoverySource::Timeout => message,
        _ => format!("Agent run error: {message}"),
    }
}

/// One LLM call's outcome.
#[derive(Default)]
struct Step {
    raw_text: String,
    reasoning: String,
    calls: Vec<ToolCall>,
    finish: Option<FinishReason>,
    recovery: Option<Recovery>,
    fatal: Option<LlmError>,
}

impl Step {
    fn assistant(&self, calls: Vec<ToolCall>) -> Option<Message> {
        (!self.raw_text.is_empty() || !self.reasoning.is_empty() || !calls.is_empty()).then(|| {
            Message::Assistant {
                text: self.raw_text.clone(),
                reasoning: self.reasoning.clone(),
                tool_calls: calls,
            }
        })
    }
}

/// Snapshot cadence: immediately, then at every step boundary that changed history. A per-step write
/// (a step is at least one model call) and loses nothing to a `!kill` during the next long call (M5.11).
struct Snapshots {
    last_len: Option<usize>,
    system: String,
}

impl Snapshots {
    fn maybe(&mut self, host: &mut dyn Host, history: &[Message]) {
        if self.last_len != Some(history.len()) {
            host.snapshot(&interrupted_state(history, &self.system));
            self.last_len = Some(history.len());
        }
    }
}

enum Dispatch {
    Done(ToolCall, Value, String),
    Invalid(String),
    /// The pre-call file guard refused a role's write: the tool did not run.
    Refused(ToolCall, Value, Refusal),
}

/// Run-cumulative token totals of the finished calls: the `type=usage` events carry them plus
/// the streaming call's counts so far, so every event is a full snapshot (last one wins).
#[derive(Default)]
struct RunUsage {
    input: u64,
    output: u64,
    cache_hit: u64,
    cache_write: u64,
    /// The next request's tool-schema tokens and `context_tokens` estimate (usage line keys).
    schema_tokens: usize,
    estimate: usize,
    /// Events that changed the prompt prefix since the last usage line, in order.
    prefix_breaks: Vec<String>,
}

impl LlmRunner {
    /// Records why the request prefix changed (C6): reported on the next usage line.
    fn note_prefix_break(&self, host: &mut dyn Host, totals: &mut RunUsage, reason: String) {
        self.log.log(
            host,
            Level::Info,
            &format!("op=efficiency.prefix_break reason={reason}"),
            None,
        );
        totals.prefix_breaks.push(reason);
    }

    /// A refusal from any layer: the violation line, the ladder (soft or hard), the ledger, the
    /// log line and the `policy_violation` event. The caller writes the tool result / note.
    #[allow(clippy::too_many_arguments)]
    fn judge_refusal(
        &self,
        host: &mut dyn Host,
        session_dir: &Path,
        agent_id: &str,
        ledger: &mut policy_guard::TurnLedger,
        refusal: &Refusal,
        input: &Value,
    ) -> Verdict {
        use policy_guard::Step;
        let role = refusal.role;
        let strike = policy_guard::record(session_dir, role, agent_id, refusal, input);
        let of = policy_guard::strike_limit(role);
        let step = match policy_guard::ladder(ledger, refusal, strike, of) {
            Step::Soft if !self.soft_block => Step::Hard(policy_guard::SOFT_OFF),
            step => step,
        };
        let repeat = ledger.note(refusal);
        let classes: Vec<String> = refusal.classes.iter().map(|c| c.id().to_owned()).collect();
        let fingerprint = policy_guard::fingerprint(refusal);
        let top = role.top_level();
        match step {
            Step::Soft => {
                self.log.log(
                    host,
                    Level::Warn,
                    "guard: soft block",
                    Some(json!({
                        "op": refusal.tool, "role": role.id(), "agent": agent_id,
                        "guard": shell_guard::guard_id(refusal), "layer": refusal.layer,
                        "class": classes, "paths": refusal.paths, "strike": strike, "of": of,
                        "fingerprint": fingerprint, "repeat": repeat, "next": "continue",
                    })),
                );
                if !top {
                    policy_guard::record_soft(session_dir, refusal, strike, of, repeat);
                }
            }
            Step::Hard(cause) => {
                self.log.log(
                    host,
                    if top { Level::Error } else { Level::Warn },
                    if top {
                        "policy: violation"
                    } else {
                        "policy: write refused"
                    },
                    Some(json!({
                        "op": refusal.tool, "role": role.id(), "agent": agent_id,
                        "layer": refusal.layer, "paths": refusal.paths,
                        "classes": classes, "restored": refusal.restored, "strike": strike,
                        "next": if top { "exit" } else { "stop the child's turn" },
                    })),
                );
                self.log.log(
                    host,
                    Level::Error,
                    "guard: circuit open",
                    Some(json!({
                        "cause": cause, "role": role.id(), "agent": agent_id, "strike": strike,
                        "of": of, "fingerprint": fingerprint, "next": "exit",
                    })),
                );
            }
        }
        let soft = step == Step::Soft;
        host.emit(&policy_guard::event(
            refusal, classes, strike, soft, repeat, of,
        ));
        Verdict {
            step,
            strike,
            of,
            repeat,
        }
    }

    async fn stream_step(
        &self,
        client: &LlmClient,
        request: &ChatRequest,
        agent_id: &str,
        implicit_open: bool,
        totals: &mut RunUsage,
        host: &mut dyn Host,
    ) -> Step {
        let mut step = Step::default();
        let mut end = StreamEnd::default();
        let mut think = ThinkTagStream::new(implicit_open);
        let options = CallOptions {
            max_tokens: None,
            max_retries: MAX_RETRIES,
        };
        let reasoning = |host: &mut dyn Host, segments: Vec<Segment>| {
            for segment in segments {
                if let Segment::Reasoning(chunk) = segment {
                    host.emit(&Event::ReasoningChunk {
                        agent_id: agent_id.into(),
                        chunk,
                    });
                }
            }
        };
        let mut stream = client.stream(request, options);
        while let Some(item) = stream.next().await {
            let event = match item {
                Ok(event) => event,
                Err(error) => {
                    step.fatal = Some(error);
                    break;
                }
            };
            end.observe(&event);
            match event {
                StreamEvent::Reasoning(chunk) => {
                    reasoning(host, think.disarm_implicit_open());
                    step.reasoning.push_str(&chunk);
                    host.emit(&Event::ReasoningChunk {
                        agent_id: agent_id.into(),
                        chunk,
                    });
                }
                StreamEvent::Text(chunk) => {
                    step.raw_text.push_str(&chunk);
                    reasoning(host, think.push(&chunk));
                }
                StreamEvent::ToolCall(call) => step.calls.push(call),
                StreamEvent::ChunkError(message) => {
                    self.log.log(
                        host,
                        Level::Warn,
                        "Invalid stream chunk",
                        Some(json!({ "error": message })),
                    );
                }
                StreamEvent::LiveUsage(usage) => {
                    host.line(&live_line(&usage));
                    // A snapshot, not a delta: this call's counts on top of the finished calls.
                    host.emit(&Event::Usage {
                        agent_id: agent_id.into(),
                        input: totals.input + usage.input.unwrap_or(0),
                        output: totals.output + usage.output,
                        cache_hit: totals.cache_hit + usage.cache_hit.unwrap_or(0),
                        cache_write: totals.cache_write + usage.cache_write.unwrap_or(0),
                        tok_per_s: usage.tok_per_s,
                    });
                }
                StreamEvent::Finish(finish) => {
                    let reasons = totals.prefix_breaks.join("+");
                    let reasons = (!reasons.is_empty()).then_some(reasons.as_str());
                    let line = finish.call_usage.as_ref().and_then(|usage| {
                        usage_line(usage, totals.schema_tokens, totals.estimate, reasons)
                    });
                    if let Some(line) = line {
                        host.line(&line);
                        totals.prefix_breaks.clear();
                    }
                    if let Some(usage) = &finish.call_usage {
                        totals.input += usage.input.unwrap_or(0);
                        totals.output += usage.output.unwrap_or(0);
                        totals.cache_hit += usage.cache_hit.unwrap_or(0);
                        totals.cache_write += usage.cache_write.unwrap_or(0);
                        host.emit(&Event::Usage {
                            agent_id: agent_id.into(),
                            input: totals.input,
                            output: totals.output,
                            cache_hit: totals.cache_hit,
                            cache_write: totals.cache_write,
                            tok_per_s: usage.tok_per_s,
                        });
                    }
                    step.finish = Some(finish.reason);
                }
            }
        }
        step.recovery = match step.fatal.take() {
            None => classify_stream_end(&end),
            // Compaction fixes this one; the loop retries it, recovery would resend it as is.
            Some(error) if compact::is_context_overflow(&error) => {
                step.fatal = Some(error);
                None
            }
            Some(LlmError::Guard(trip)) => Some(Recovery {
                source: trip.source(),
                message: trip.message(),
                delay: None,
                detail: None,
                status_code: None,
            }),
            Some(error) => match classify_provider_error(false, &error)
                .or_else(|| classify_thrown(false, &error))
            {
                Some(recovery) => Some(recovery),
                None => {
                    step.fatal = Some(error);
                    None
                }
            },
        };
        let completed = step.fatal.is_none()
            && step.recovery.is_none()
            && step.calls.is_empty()
            && step
                .finish
                .is_some_and(|r| !matches!(r, FinishReason::Length | FinishReason::Unknown));
        reasoning(host, think.flush(completed));
        step
    }

    /// Parse and run one call. Arguments double-encoded as a JSON string are unwrapped up to 3 times.
    /// `capped` = the step ended at the output token limit: broken JSON then says so.
    async fn dispatch(
        &self,
        call: ToolCall,
        ctx: &ToolCtx,
        capped: bool,
        role: Option<common::policy::Role>,
        turn_guard: &mut TurnGuard,
        host: &mut dyn Host,
    ) -> Dispatch {
        let Some(tool) = self.tools.iter().find(|t| t.def().name == call.name) else {
            // Design role-guidebook D3: a role calling a tool outside its row learns who may.
            if let Some(r) = role.filter(|r| !crate::roles::spec(*r).offers(&call.name)) {
                let route = policy_guard::route(
                    &common::policy::guidebook::Action::Tool(&call.name),
                    r,
                    None,
                    &[],
                );
                self.log.log(
                    host,
                    Level::Info,
                    "op=tool.not_offered",
                    Some(json!({"tool": call.name, "role": r.id(), "authorized": route.ids(), "next": "refused"})),
                );
                return Dispatch::Invalid(format!(
                    "[BLOCKED] tools: {} is not offered to the {} role; {} {}",
                    call.name,
                    r.id(),
                    route.text(),
                    common::policy::guard_tag(common::policy::GUARD_TOOLS)
                ));
            }
            return Dispatch::Invalid(format!(
                "Tool `{}` is not currently available. Make sure to only use tools provided at the start of the conversation AND that you most recently have permission to use. {}",
                call.name,
                common::policy::guard_tag(common::policy::GUARD_TOOLS)
            ));
        };
        // A tool with no parameters is often called with "" arguments; an empty string is
        // never cut-off JSON, so it means `{}`.
        let mut input = if call.arguments.trim().is_empty() {
            self.log.log(
                host,
                Level::Info,
                "op=tool.args coerced=empty_to_object",
                Some(json!({ "tool": call.name })),
            );
            json!({})
        } else {
            Value::String(call.arguments.clone())
        };
        for _ in 0..3 {
            let Value::String(text) = &input else { break };
            match serde_json::from_str::<Value>(text) {
                Ok(parsed) => input = parsed,
                // Owner 2026-10-30 (job 7b741168): JSON cut by the output cap cannot be repaired;
                // say why and ask for smaller calls instead of the same one again.
                Err(e) if capped => {
                    return Dispatch::Invalid(format!(
                        "Invalid parameters for {}: the reply hit the output token limit, so the tool arguments were cut off mid-JSON ({e}). Re-issue it as smaller calls: split a long edit into several str_replace or write_file calls of a few hundred lines each.",
                        call.name
                    ));
                }
                Err(e) => {
                    return Dispatch::Invalid(format!(
                        "Invalid parameters for {}: expected the tool arguments to be an object, but received a string. Parsing as JSON failed: {e}. The arguments may be malformed or incomplete. Re-issue the tool call with the full arguments object and properly escaped string values.\n\n{}",
                        call.name,
                        crate::tools::example_hint(tool.as_ref())
                    ));
                }
            }
        }
        if !input.is_object() {
            return Dispatch::Invalid(format!(
                "Invalid parameters for {}: expected the tool arguments to be an object, but received a string. Parsing succeeded, but the parsed value was still a string. Re-issue the tool call with the full arguments object and properly escaped string values.\n\n{}",
                call.name,
                crate::tools::example_hint(tool.as_ref())
            ));
        }
        let def = tool.def();
        let result = match crate::tools::unrecognized_keys(
            &def.name,
            &def.parameters,
            tool.aliases(),
            &input,
        ) {
            Some(err) => Err(err),
            // ROADMAP M2 layer 2: a role's file paths are judged before the tool runs.
            None => match role.map(|r| {
                (
                    r,
                    policy_guard::judge(r, &call.name, &input, ctx, self.scope.as_ref()),
                )
            }) {
                Some((_, Judgement::Refused(refusal))) => {
                    return Dispatch::Refused(call, input, refusal);
                }
                Some((_, Judgement::Blocked(output))) => Ok(output),
                // ROADMAP M3 layers 3-5 (docs/orchestrator.md#shell-guard-and-restore): judged
                // before the call runs and again after it ran.
                Some((role, Judgement::Run)) => {
                    let mut header = None;
                    let after =
                        match shell_guard::before_call(turn_guard, role, &call.name, &input, ctx) {
                            Ok(after) => after,
                            // Design orchestrator-git-open D2: a dangerous command of the
                            // orchestrator in full_shell mode runs at once, as Granted.
                            Err(refusal) if shell_guard::auto_run(role, &input, &refusal) => {
                                shell_guard::before_call_auto(turn_guard, role, &input, ctx)
                            }
                            // Design thread-settings P7: an always-card kind (in-place push)
                            // waits for the owner's card, attended or not.
                            Err(refusal) => match shell_guard::owner_card(role, &input, &refusal) {
                                Some(key) => {
                                    match self.owner_card(&key, &call.name, &input, ctx).await {
                                        Ok(h) => {
                                            header = h;
                                            shell_guard::before_call_auto(
                                                turn_guard, role, &input, ctx,
                                            )
                                        }
                                        Err(text) => return Dispatch::Done(call, input, text),
                                    }
                                }
                                None => return Dispatch::Refused(call, input, refusal),
                            },
                        };
                    let result = self
                        .call_tool(tool.as_ref(), &call.name, &input, ctx)
                        .await
                        .map(|out| match header {
                            Some(h) => format!("{h}\n{out}"),
                            None => out,
                        });
                    if let Some(refusal) = after.and_then(|after| {
                        shell_guard::after_call(turn_guard, after, &call.name, &input, ctx)
                    }) {
                        return Dispatch::Refused(call, input, refusal);
                    }
                    result
                }
                None => self.call_tool(tool.as_ref(), &call.name, &input, ctx).await,
            },
        };
        match result {
            Ok(output) => Dispatch::Done(call, input, output),
            Err(ToolError::Invalid(message)) => {
                let formatted = serde_json::to_string_pretty(&input).unwrap_or_default(); // silent-ok: serde_json::Value always serializes; only echoes the input back
                Dispatch::Invalid(format!(
                    "{message}\n\nOriginal tool call input:\n{formatted}\n\n{}",
                    crate::tools::example_hint(tool.as_ref())
                ))
            }
            Err(ToolError::Crash(reason)) => {
                self.log.log(
                    host,
                    Level::Error,
                    &format!("Tool {} crashed", call.name),
                    Some(json!({ "error": reason })),
                );
                host.emit(&Event::Error {
                    message: format!(
                        "Tool `{}` crashed: {reason}. The tool result below records the failure — fix the arguments and retry, or use a different tool.",
                        call.name
                    ),
                    source: None,
                });
                let output = format!("Error: tool `{}` crashed: {reason}", call.name);
                Dispatch::Done(call, input, output)
            }
        }
    }
}

impl LlmRunner {
    /// The owner's card for an always-card shell `key` (design thread-settings P7): `Ok(header)`
    /// = run (`None` = a session grant, no header); `Err` = the whole tool result, not run.
    async fn owner_card(
        &self,
        key: &str,
        name: &str,
        input: &Value,
        ctx: &ToolCtx,
    ) -> Result<Option<String>, String> {
        let do_instead = "leave the push undone and name it in your final answer";
        let Some(gate) = crate::approval::gate(&ctx.session_dir) else {
            crate::log::Logger::from_env().stderr(
                Level::Error,
                "approval: no gate for this turn",
                Some(
                    json!({"key": key, "tool": name, "next": "approval_timeout cause unavailable"}),
                ),
            );
            return Err(crate::approval::unavailable(key, do_instead));
        };
        let preview = crate::approval::preview(input);
        match gate
            .ask(
                key,
                name,
                &preview,
                "in-place push: the owner approves every push",
                do_instead,
            )
            .await
        {
            crate::approval::Answer::Granted => Ok(None),
            crate::approval::Answer::Approved {
                session,
                by,
                waited_s,
            } => Ok(Some(crate::approval::approved_header(
                key, session, &by, waited_s, None,
            ))),
            crate::approval::Answer::Refused(text) => Err(text),
        }
    }

    /// Runs a call the policy guard let through; an ask-tier `tool:<name>` key first waits for
    /// the owner (design Part 2, Lifecycle 2-6). Not listed = the plain call.
    async fn call_tool(
        &self,
        tool: &dyn Tool,
        name: &str,
        input: &Value,
        ctx: &ToolCtx,
    ) -> Result<String, ToolError> {
        let Some(key) = crate::approval::call_key(&self.approval, name) else {
            return tool.call(input.clone(), ctx).await;
        };
        let do_instead = "go on without it";
        let Some(gate) = crate::approval::gate(&ctx.session_dir) else {
            self.log.stderr(
                Level::Error,
                "approval: no gate for this turn",
                Some(
                    json!({"key": key, "tool": name, "next": "approval_timeout cause unavailable"}),
                ),
            );
            return Ok(crate::approval::unavailable(&key, do_instead));
        };
        let preview = crate::approval::preview(input);
        match gate.ask(&key, name, &preview, "", do_instead).await {
            crate::approval::Answer::Granted => tool.call(input.clone(), ctx).await,
            crate::approval::Answer::Approved {
                session,
                by,
                waited_s,
            } => {
                let header = crate::approval::approved_header(&key, session, &by, waited_s, None);
                tool.call(input.clone(), ctx)
                    .await
                    .map(|out| format!("{header}\n{out}"))
            }
            crate::approval::Answer::Refused(text) => Ok(text),
        }
    }
}

impl Runner for LlmRunner {
    async fn run(&mut self, turn: Turn<'_>, host: &mut dyn Host) -> Result<RunState, String> {
        if let Some(tools_for) = &self.tools_for {
            self.tools = tools_for(turn.cwd);
        }
        let agent_id = turn.agent.id.clone();
        // A role run's file tools pass the policy guard; base3/browser have none.
        let role = common::policy::Role::of(&agent_id);
        let mut client = (self.connect)(&turn.agent.model)?;
        // Set once a 400 dropped the optional fields: no extra_body, no images, no second retry.
        let mut plain = false;
        // The stored template is reused only when tagged for this agent: the role identity lives
        // in it, so another agent (a mode switch) or no tag (a file from before the tag, agent
        // unknown) rebuilds once and tags it.
        let stored = turn
            .previous
            .as_ref()
            .map(|prev| prev.system.as_str())
            .filter(|system| !crate::session::split_system(system).1.is_empty());
        let template = match stored.map(|s| (s, crate::session::split_system(s).0)) {
            Some((system, Some(built_for))) if built_for == agent_id => system.to_owned(),
            stored => {
                if let Some((_, built_for)) = stored {
                    self.log.log(
                        host,
                        Level::Info,
                        "op=harness.system_rebuilt",
                        Some(json!({ "from": built_for.unwrap_or("untagged"), "to": agent_id })),
                    );
                }
                crate::session::tag_system(
                    &agent_id,
                    &(self.build_prompt)(turn.cwd, &turn.agent.model),
                )
            }
        };
        let system_prompt = crate::prompt::with_date(
            crate::session::split_system(&template).1,
            chrono::Local::now().date_naive(),
        );
        let ended_at = turn.previous.as_ref().and_then(|s| s.ended_at);
        let previous = turn.previous.map(|s| s.messages).unwrap_or_default(); // silent-ok: no previous session (first turn) means empty history
        let shape_before = history_shape(&previous);
        let mut history = drop_unanswered_tool_calls(previous);
        // The stored session ended mid-call: the cleaned prefix differs from the one cached.
        let dropped_at_start = history_shape(&history) != shape_before;
        // Idle time the prompt cache had to survive; only meaningful after an assistant reply.
        let mut cache_gap_ms = ended_at
            .filter(|_| {
                history
                    .iter()
                    .any(|m| matches!(m, Message::Assistant { .. }))
            })
            .map(|at| (chrono::Utc::now().timestamp_millis() - at).max(0) as u64);
        let budget = compact::model_budget(&|k| std::env::var(k).ok());
        let max_context = budget.max_context;
        host.emit(&Event::Start {
            agent_id: agent_id.clone(),
            message_history_length: history.len(),
        });
        self.log.log(
            host,
            Level::Info,
            "Agent run start",
            Some(json!({ "agent": agent_id, "model": turn.agent.model, "history": history.len() })),
        );
        let names: Vec<String> = self.tools.iter().map(|t| t.def().name).collect();
        let prompt = match self
            .prompt_hook
            .as_ref()
            .and_then(|hook| hook(turn.prompt, &history, &names))
        {
            Some(block) => format!("{}\n\n{block}", turn.prompt),
            None => turn.prompt.to_owned(),
        };
        let ctx = ToolCtx {
            cwd: turn.cwd.to_path_buf(),
            session_dir: turn.session_dir.to_path_buf(),
            read_allow: turn.read_allow.to_vec(),
            read_allow_all: turn.read_allow_all,
        };
        // The owner's merge approval runs the merge before the first step (design
        // orchestrator-merge-card-no-timeout); its result heads the prompt, before the digest.
        let merged = (role == Some(common::policy::Role::Orchestrator))
            .then(|| crate::tools::merge::approved_merge(&ctx))
            .flatten();
        // ROADMAP M5: the Notebook digest heads each orchestrator turn (docs/orchestrator.md#notebook).
        let prompt = notebook::turn_prompt(turn.session_dir, role, prompt);
        let prompt = match merged {
            Some(block) => format!("{block}\n\n{prompt}"),
            None => prompt,
        };
        // Sub-agent models: rebuilt every turn (the ceiling and the mapping change), only when
        // the tool is offered (orchestrator, 2+ options); never in the stored system prompt.
        let prompt = if names
            .iter()
            .any(|n| n == crate::tools::sub_agent_models::SET_SUB_AGENT_MODELS)
        {
            crate::tools::sub_agent_models::turn_prompt(
                turn.session_dir,
                &crate::tools::sub_agent_models::Ceiling::from_env(),
                prompt,
            )
        } else {
            prompt
        };
        history.push(Message::User(prompt));
        let mut live_prompt = Some(history.len() - 1);
        let mut snapshots = Snapshots {
            last_len: None,
            system: template.clone(),
        };
        snapshots.maybe(host, &history);

        let mut turn_guard = shell_guard::turn_start(role, &ctx).with_scope(self.scope.clone());
        // P1: this turn's refused targets and turn-end catches (the soft/hard ladder).
        let mut ledger = policy_guard::TurnLedger::default();
        // P0.3 read dedup: what this run delivered in full (docs/efficiency.md#read-dedup).
        let mut reads = efficiency::ReadLedger::default();
        // P0.6 live loop guard: identical consecutive calls, a command failing again and again.
        let mut loops = efficiency::LoopGuard::default();
        // The last step's final answer ran the turn-end check (reset every step).
        let mut checked_end;
        if role.is_some_and(|r| !r.top_level()) {
            policy_guard::clear_soft(&ctx.session_dir);
        }
        // Design Part 2: this turn's approval state, gone when the turn returns.
        let approval = crate::approval::open(
            &ctx.session_dir,
            self.approval.clone(),
            role.map_or(agent_id.as_str(), |r| r.id()),
            &agent_id,
        );
        let mut tools: Vec<_> = self.tools.iter().map(|t| t.def()).collect();
        let mut tool_names: Vec<String> = tools.iter().map(|t| t.name.clone()).collect();
        let mut steps_left = self.max_steps;
        let mut streak = 0;
        // Output-limit continuations are counted apart from stream-interruption ones.
        let mut output_limit_streak = 0;
        let mut missing_task_streak = 0;
        let mut step_number = 0;
        let mut overflow_retried = false;
        let mut holds = 0;
        let mut rewrites = 0;
        let mut run_usage = RunUsage::default();
        if dropped_at_start {
            self.note_prefix_break(host, &mut run_usage, "drop_unanswered".into());
        }
        let output = 'run: loop {
            checked_end = false;
            if steps_left == 0 {
                self.log.log(
                    host,
                    Level::Warn,
                    "Detected too many consecutive assistant messages without user prompt",
                    None,
                );
                host.emit(&Event::Text {
                    text: STEP_WARNING.into(),
                });
                history.push(Message::Assistant {
                    text: STEP_WARNING.into(),
                    reasoning: String::new(),
                    tool_calls: vec![],
                });
                history.push(Message::User(STEP_LIMIT_NOTE.into()));
                break Output::Text {
                    text: STEP_WARNING.into(),
                };
            }
            steps_left -= 1;
            step_number += 1;
            // Dead in practice (the loop only pushes answered calls); the pre-loop drop above
            // is the one that breaks the prefix and is reported.
            history = drop_unanswered_tool_calls(history);
            if let Some(trim) = compact::trim_images(&mut history) {
                self.note_prefix_break(host, &mut run_usage, "trim_images".into());
                self.log
                    .log(host, Level::Info, "Images trimmed", Some(json!(trim)));
                // Same length, new content: snapshot anyway.
                snapshots.last_len = None;
                snapshots.maybe(host, &history);
            }
            let implicit_open = history_leaks_think_tags(history.iter().filter_map(|m| match m {
                Message::Assistant { text, .. } => Some(text.as_str()),
                _ => None,
            }));
            let mut tokens = compact::context_tokens(&system_prompt, &history, &tools);
            // The gap only describes the cache before step 1; each step re-warms it.
            if let Some(done) = compact::maybe_compact(compact::Request {
                cache_gap_ms: cache_gap_ms.take(),
                assistant_tool_budget: budget.assistant_tool_budget,
                user_budget: budget.user_budget,
                ..compact::Request::new(&history, live_prompt, tokens, max_context)
            }) {
                self.log.log(
                    host,
                    Level::Info,
                    "Context compaction completed",
                    Some(done.event),
                );
                (history, live_prompt) = (done.compaction.messages, done.compaction.live_prompt);
                push_digest(&mut history, turn.session_dir, role);
                snapshots.maybe(host, &history);
                self.note_prefix_break(
                    host,
                    &mut run_usage,
                    format!("compaction:{}", done.trigger.as_str()),
                );
                // The request is the compacted one: the estimate follows it.
                tokens = compact::context_tokens(&system_prompt, &history, &tools);
            }
            run_usage.schema_tokens = compact::schema_tokens(&tools);
            run_usage.estimate = tokens;
            let mut messages = vec![Message::System(system_prompt.clone())];
            messages.extend(
                history
                    .iter()
                    .filter(|m| !(plain && matches!(m, Message::Image { .. })))
                    .cloned(),
            );
            let request = ChatRequest {
                messages,
                tools: tools.clone(),
                tool_choice: None,
            };
            self.log.log(
                host,
                Level::Debug,
                &format!("Start agent {agent_id} step {step_number}"),
                None,
            );
            let step = self
                .stream_step(
                    &client,
                    &request,
                    &agent_id,
                    implicit_open,
                    &mut run_usage,
                    host,
                )
                .await;
            let shown = strip_think_scaffolding(&step.raw_text);
            if !shown.trim().is_empty() {
                host.emit(&Event::Text {
                    text: shown.clone(),
                });
            }

            if let Some(error) = &step.fatal {
                // The provider counted more than the estimate: compact and retry the step once.
                if !overflow_retried && step.calls.is_empty() && compact::is_context_overflow(error)
                {
                    let tokens = compact::context_tokens(&system_prompt, &history, &tools);
                    if let Some(done) = compact::maybe_compact(compact::Request {
                        overflow: true,
                        assistant_tool_budget: budget.assistant_tool_budget,
                        user_budget: budget.user_budget,
                        ..compact::Request::new(&history, live_prompt, tokens, max_context)
                    }) {
                        self.log.log(
                            host,
                            Level::Info,
                            "Context compaction completed",
                            Some(done.event),
                        );
                        (history, live_prompt) =
                            (done.compaction.messages, done.compaction.live_prompt);
                        push_digest(&mut history, turn.session_dir, role);
                        snapshots.maybe(host, &history);
                        self.note_prefix_break(
                            host,
                            &mut run_usage,
                            format!("compaction:{}", done.trigger.as_str()),
                        );
                    }
                    overflow_retried = true;
                    steps_left += 1;
                    step_number -= 1;
                    continue;
                }
                // The provider rejected an optional field: warn per field, resend once without.
                let status = match error {
                    LlmError::Api(api) => api.status_code,
                    _ => None,
                };
                let features = optional_features(&client, &request);
                if !plain && step.calls.is_empty() && status == Some(400) && !features.is_empty() {
                    for feature in &features {
                        host.emit(&Event::Error {
                            message: unsupported_warning(&self.provider, feature, 400),
                            source: Some(UNSUPPORTED_SOURCE.into()),
                        });
                    }
                    self.log.log(
                        host,
                        Level::Warn,
                        "Provider rejected optional fields: retrying without them",
                        Some(json!({ "features": features, "error": error.to_string() })),
                    );
                    client = client.without_extra_body();
                    self.note_prefix_break(host, &mut run_usage, "extra_body_retry".into());
                    plain = true;
                    steps_left += 1;
                    step_number -= 1;
                    continue;
                }
                history.extend(step.assistant(step.calls.clone()));
                self.log.log(
                    host,
                    Level::Error,
                    "Agent execution failed",
                    Some(json!({ "error": error.to_string() })),
                );
                if error.is_auth() {
                    self.log.log(
                        host,
                        Level::Error,
                        "op=agent.auth_rejected",
                        Some(json!({ "error": error.to_string(), "next": "run ends with kind=auth" })),
                    );
                }
                break Output::Error {
                    message: format!("Agent run error: {error}"),
                    kind: error.is_auth().then(|| "auth".to_owned()),
                };
            }
            overflow_retried = false;
            if let Some(recovery) = &step.recovery {
                host.emit(&Event::Error {
                    message: recovery.message.clone(),
                    source: Some(recovery.source.as_str().into()),
                });
                history.extend(step.assistant(vec![]));
                let is_output_limit = recovery.source == RecoverySource::OutputLimit;
                let tried = if is_output_limit {
                    output_limit_streak
                } else {
                    streak
                };
                if tried >= recovery.source.retry_cap(GUARDS_ENABLED) {
                    let (level, message) = give_up_log(
                        recovery.source,
                        tried,
                        client.config().guards.idle_trip_warn,
                    );
                    let next = if level == Level::Warn {
                        "bot idle retry"
                    } else {
                        "run ends with the error"
                    };
                    self.log.log(
                        host,
                        level,
                        &message,
                        Some(json!({ "source": recovery.source.as_str(), "streak": tried, "next": next })),
                    );
                    break Output::Error {
                        message: give_up(recovery),
                        kind: None,
                    };
                }
                let attempt = tried + 1;
                if is_output_limit {
                    output_limit_streak = attempt;
                } else {
                    streak = attempt;
                }
                self.log.log(
                    host,
                    Level::Warn,
                    "Stream recovery: continuing the step",
                    Some(json!({ "source": recovery.source.as_str(), "streak": attempt })),
                );
                history.push(Message::User(system(&recovery.message)));
                snapshots.maybe(host, &history);
                if let Some(delay) = recovery.delay {
                    tokio::time::sleep(delay).await;
                }
                continue;
            }
            if streak > 0 || output_limit_streak > 0 {
                self.log.log(
                    host,
                    Level::Info,
                    "Stream-interruption retry succeeded; turn continued normally",
                    None,
                );
                streak = 0;
                output_limit_streak = 0;
            }

            if step.calls.is_empty() {
                history.extend(step.assistant(vec![]));
                snapshots.maybe(host, &history);
                // A reply made only of `<think>` scaffolding keeps the turn going.
                if shown.trim().is_empty() && !step.raw_text.trim().is_empty() {
                    continue;
                }
                // Owner 2026-11-17: background agents die with the turn; an answer while one
                // runs is held up to MAX_AGENT_HOLDS times (docs/harness.md#background-tasks, agent hold).
                let running = (self.running_agents)();
                if !running.is_empty() && holds < MAX_AGENT_HOLDS {
                    holds += 1;
                    self.log.log(
                        host,
                        Level::Warn,
                        "Final answer held: background agents still running",
                        Some(json!({ "hold": holds, "agents": running })),
                    );
                    history.push(Message::User(system(&hold_note(&running))));
                    snapshots.maybe(host, &history);
                    continue;
                }
                if !running.is_empty() {
                    self.log.log(
                        host,
                        Level::Warn,
                        "Turn ends with background agents running; they are killed",
                        Some(json!({ "holds": holds, "agents": running })),
                    );
                }
                // P1 design step 6: the turn-end cross-check runs before the answer ends the
                // turn, so a soft catch gets one more LLM step with the warning note.
                checked_end = true;
                if let Some(refusal) = shell_guard::turn_end_check(&turn_guard, role, &ctx) {
                    let verdict = self.judge_refusal(
                        host,
                        &ctx.session_dir,
                        &agent_id,
                        &mut ledger,
                        &refusal,
                        &json!({}),
                    );
                    let hard = verdict.step != policy_guard::Step::Soft;
                    history.push(Message::User(system(&policy_guard::warning(
                        &refusal,
                        verdict.strike,
                        &ctx.session_dir,
                        hard,
                        self.soft_block,
                    ))));
                    snapshots.maybe(host, &history);
                    if hard {
                        break Output::PolicyViolation {
                            message: policy_guard::one_line(&refusal, verdict.strike),
                        };
                    }
                    continue;
                }
                // ROADMAP D12: a sub-agent's answer goes to an LLM, so it is English; the
                // top-level answer to the owner is never checked (docs/orchestrator.md#language-guard).
                if self.nested
                    && let Err(refusal) = common::policy::check_english(&shown)
                {
                    let fields = json!({ "rewrite": rewrites + 1, "outside": refusal.outside,
                                         "inside": refusal.inside, "sample": refusal.sample });
                    if rewrites < MAX_LANGUAGE_REWRITES {
                        rewrites += 1;
                        self.log.log(
                            host,
                            Level::Warn,
                            "Final answer not English: rewrite asked",
                            Some(fields),
                        );
                        history.push(Message::User(system(&language_note(&refusal))));
                        snapshots.maybe(host, &history);
                        continue;
                    }
                    self.log.log(
                        host,
                        Level::Warn,
                        "Final answer not English: passed flagged",
                        Some(json!({ "rewrites": rewrites, "outside": refusal.outside,
                                     "inside": refusal.inside, "sample": refusal.sample })),
                    );
                    break Output::Text {
                        text: format!("{NOT_ENGLISH_FLAG} {}\n{shown}", refusal.reason()),
                    };
                }
                break Output::Text { text: shown };
            }

            let mut answered = Vec::new();
            let mut results = Vec::new();
            let mut notes = Vec::new();
            let mut pictures = Vec::new();
            let capped = step.finish == Some(FinishReason::Length);
            // Set by a hard stop: the rest of this response is not run, the turn ends.
            let mut stopped: Option<(Refusal, u32)> = None;
            // Set by a soft block: the rest of this response is skipped, the turn goes on.
            let mut skipped = false;
            for call in step.calls.clone() {
                if stopped.is_some() || skipped {
                    let output = if stopped.is_some() {
                        policy_guard::NOT_RUN
                    } else {
                        policy_guard::SKIPPED
                    };
                    host.emit(&Event::ToolResult {
                        tool_call_id: call.id.clone(),
                        tool_name: call.name.clone(),
                        output: output.into(),
                    });
                    results.push(Message::Tool {
                        tool_call_id: call.id.clone(),
                        content: output.into(),
                    });
                    answered.push(call);
                    continue;
                }
                // P0.6: a note after this step's results at `loop_warn`; at `loop_stop` the
                // tool does not run and its answer is the refusal (not a policy strike).
                match loops.before(
                    &self.efficiency,
                    &call.name,
                    &call.arguments,
                    &mut |l, t| self.log.log(host, l, &t, None),
                ) {
                    efficiency::Before::Run(Some(note)) => notes.push(Message::User(system(&note))),
                    efficiency::Before::Run(None) => {}
                    efficiency::Before::Refuse(output) => {
                        host.emit(&Event::ToolCall {
                            tool_call_id: call.id.clone(),
                            tool_name: call.name.clone(),
                            input: efficiency::call_input(&call.arguments).unwrap_or_default(), // silent-ok: a refusal only follows a parsed input
                        });
                        host.emit(&Event::ToolResult {
                            tool_call_id: call.id.clone(),
                            tool_name: call.name.clone(),
                            output: output.clone(),
                        });
                        results.push(Message::Tool {
                            tool_call_id: call.id.clone(),
                            content: output,
                        });
                        answered.push(call);
                        continue;
                    }
                }
                // `dispatch` takes `call`; an `agent` call it answers as invalid still counts as a
                // failed one (llm-feedback-triage item 29 #5).
                let is_agent = call.name == "agent";
                // Part B: a model that keeps omitting the task of `agent`/`send_message` is stopped;
                // any other call (or one carrying a task) resets the streak. A bare
                // `send_message {}` lists agents and is no task-less delegation.
                let task_less = matches!(call.name.as_str(), "agent" | "send_message")
                    && efficiency::call_input(&call.arguments).is_some_and(|input| {
                        crate::tools::agents::missing_task(&input)
                            && (is_agent || input.get("to").is_some_and(|t| !t.is_null()))
                    });
                missing_task_streak = if task_less {
                    missing_task_streak + 1
                } else {
                    0
                };
                if missing_task_streak > MISSING_TASK_STOP {
                    let keys = efficiency::call_input(&call.arguments)
                        .and_then(|i| i.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()))
                        .unwrap_or_default(); // silent-ok: parsed above, only for the message
                    let message = format!(
                        "Agent run error: stopped after {missing_task_streak} `{}` calls in a row without a task (`brief` or `prompt`/`message` missing; received keys: [{}]). Send the full brief in one call.",
                        call.name,
                        keys.join(", ")
                    );
                    self.log.log(
                        host,
                        Level::Error,
                        "op=agent.missing_task_stop",
                        Some(json!({ "tool": call.name, "streak": missing_task_streak,
                                     "received_keys": keys, "next": "run ends with the error" })),
                    );
                    break 'run Output::Error {
                        message,
                        kind: None,
                    };
                }
                match self
                    .dispatch(call, &ctx, capped, role, &mut turn_guard, host)
                    .await
                {
                    Dispatch::Refused(call, input, refusal) => {
                        let verdict = self.judge_refusal(
                            host,
                            &ctx.session_dir,
                            &agent_id,
                            &mut ledger,
                            &refusal,
                            &input,
                        );
                        let strike = verdict.strike;
                        host.emit(&Event::ToolCall {
                            tool_call_id: call.id.clone(),
                            tool_name: call.name.clone(),
                            input,
                        });
                        let output = match verdict.step {
                            policy_guard::Step::Soft => policy_guard::soft_block(
                                &refusal,
                                strike,
                                verdict.of,
                                verdict.repeat,
                                &ctx.session_dir,
                                ledger.agent_fails,
                            ),
                            // Switch off = today's refusal text for every cause (rollback).
                            policy_guard::Step::Hard(cause) => policy_guard::hard_output(
                                &refusal,
                                cause,
                                strike,
                                verdict.of,
                                self.soft_block,
                            ),
                        };
                        host.emit(&Event::ToolResult {
                            tool_call_id: call.id.clone(),
                            tool_name: call.name.clone(),
                            output: output.clone(),
                        });
                        results.push(Message::Tool {
                            tool_call_id: call.id.clone(),
                            content: output,
                        });
                        answered.push(call);
                        if verdict.step == policy_guard::Step::Soft {
                            skipped = true;
                            continue;
                        }
                        // A hard stop ends every role's turn (a child's since M6: its caller
                        // gets `status: policy_violation`); the orchestrator's background tasks too.
                        if refusal.role.top_level() {
                            let killed = (self.stop_background)();
                            self.log.log(
                                host,
                                Level::Info,
                                "policy: background tasks stopped",
                                Some(
                                    json!({ "killed": killed, "reason": "orchestrator violation" }),
                                ),
                            );
                        }
                        stopped = Some((refusal, strike));
                    }
                    Dispatch::Done(call, input, mut output) => {
                        ledger.note_agent_result(&call.name, &output);
                        if call.name == WRITE_TODOS
                            && let Some(unchanged) =
                                session_tools::write_todos_unchanged(&history, &input, &tool_names)
                        {
                            self.log.log(
                                host,
                                Level::Info,
                                "write_todos repeated the recorded list unchanged",
                                None,
                            );
                            output = unchanged;
                        }
                        let ask = match call.name.as_str() {
                            ASK_USER => {
                                session_tools::ask_user_event_from_marker(&ctx.session_dir, &input)
                            }
                            _ => None,
                        };
                        host.emit(&Event::ToolCall {
                            tool_call_id: call.id.clone(),
                            tool_name: call.name.clone(),
                            input: input.clone(),
                        });
                        if let Some((event, from_marker)) = ask {
                            let (level, msg) = if from_marker {
                                (Level::Info, "ask_user question handed to the host")
                            } else {
                                (
                                    Level::Warn,
                                    "ask_user pending marker missing; event uses a fresh id",
                                )
                            };
                            self.log.log(host, level, msg, None);
                            host.emit(&event);
                        }
                        let mut has_picture = false;
                        if self
                            .tools
                            .iter()
                            .any(|t| t.media() && t.def().name == call.name)
                        {
                            // The json part is the tool message, each media part a
                            // user message after every result; the event never carries base64.
                            let (text, picture) = image::split_output(&output);
                            output = text;
                            has_picture = !picture.is_empty();
                            pictures.extend(picture);
                        }
                        // P0.3: an unchanged re-read of a file already delivered becomes a stub
                        // (C1: before the push); a read with a picture is left whole.
                        let reads_files = call.name == efficiency::READ_FILES && !has_picture;
                        let stub = if reads_files {
                            reads.stub(
                                &self.efficiency,
                                &input,
                                &output,
                                &history,
                                &count_tokens,
                                &mut |level, text| self.log.log(host, level, &text, None),
                            )
                        } else {
                            None
                        };
                        let dedup_raw = stub.as_ref().map(|s| s.raw);
                        if let Some(stub) = stub {
                            output = stub.text;
                        }
                        // P0.6: judged on the raw result (an edit resets, a failed command counts).
                        if let Some(note) = loops.after(
                            &self.efficiency,
                            &call.name,
                            &input,
                            &output,
                            &mut |l, t| self.log.log(host, l, &t, None),
                        ) {
                            notes.push(Message::User(system(&note)));
                        }
                        // C1: the one transform, before the result enters history; the event and
                        // the history entry carry the same text.
                        let mut done = efficiency::process(
                            &self.efficiency,
                            &call.name,
                            &input,
                            output,
                            &ctx.session_dir,
                            &count_tokens,
                            &mut |level, text| self.log.log(host, level, &text, None),
                        );
                        if let Some(raw) = dedup_raw {
                            done.raw = raw; // tokens before stubbing
                            done.stages.insert(0, efficiency::READ_DEDUP_STAGE);
                        }
                        if reads_files {
                            reads.record(&self.efficiency, &call.id, &done.text);
                        } else if matches!(call.name.as_str(), "write_file" | "str_replace") {
                            reads.forget(&ctx.cwd, &input, &done.text, &mut |level, text| {
                                self.log.log(host, level, &text, None)
                            });
                        }
                        host.emit(&Event::ToolResult {
                            tool_call_id: call.id.clone(),
                            tool_name: call.name.clone(),
                            output: done.text.clone(),
                        });
                        host.line(&efficiency_line(&call.name, &done));
                        results.push(Message::Tool {
                            tool_call_id: call.id.clone(),
                            content: done.text,
                        });
                        answered.push(call);
                    }
                    Dispatch::Invalid(message) => {
                        if is_agent {
                            ledger.note_agent_invalid();
                        }
                        self.log.log(
                            host,
                            Level::Debug,
                            "Invalid tool call",
                            Some(json!({ "error": message })),
                        );
                        host.emit(&Event::Error {
                            message: message.clone(),
                            source: None,
                        });
                        notes.push(Message::User(system(&format!(
                            "Error during tool call: {message}. Please check the tool name and arguments and try again."
                        ))));
                    }
                }
            }
            // `request_tool` approved a bundle: its tools are offered from the next step.
            let added = approval.gate().take_unlocked();
            if !added.is_empty() {
                let names: Vec<String> = added.iter().map(|t| t.def().name).collect();
                self.log.log(
                    host,
                    Level::Info,
                    "approval: tools added for the next step",
                    Some(json!({ "added_tools": names })),
                );
                self.tools.extend(
                    added
                        .into_iter()
                        .filter(|t| !tool_names.contains(&t.def().name)),
                );
                tools = self.tools.iter().map(|t| t.def()).collect();
                tool_names = tools.iter().map(|t| t.name.clone()).collect();
                self.note_prefix_break(host, &mut run_usage, "tool_unlock".into());
            }
            let had_error = !notes.is_empty();
            history.extend(step.assistant(answered));
            history.extend(results);
            history.extend(pictures);
            history.extend(notes);
            if let Some((refusal, strike)) = stopped {
                history.push(Message::User(system(&policy_guard::warning(
                    &refusal,
                    strike,
                    &ctx.session_dir,
                    true,
                    self.soft_block,
                ))));
                snapshots.maybe(host, &history);
                break Output::PolicyViolation {
                    message: policy_guard::one_line(&refusal, strike),
                };
            }
            snapshots.maybe(host, &history);
            if skipped {
                continue;
            }
            // A no-op list repeated with nothing else in between is not progress: recover, then stop.
            if !had_error && step.calls.iter().all(|c| c.name == WRITE_TODOS) {
                let consecutive = session_tools::trailing_identical_todo_calls(&history);
                if consecutive >= TODO_LOOP_RECOVER_AT {
                    // A sub-agent is warned from `TODO_LOOP_STOP_AT` and stopped at the child cap.
                    let stop_at = if self.nested {
                        TODO_LOOP_CHILD_STOP_AT
                    } else {
                        TODO_LOOP_STOP_AT
                    };
                    let stopped = consecutive >= stop_at;
                    self.log.log(
                        host,
                        Level::Warn,
                        if stopped {
                            "Stopping a turn stuck repeating an unchanged to-do list"
                        } else {
                            "Model is repeating an unchanged to-do list; adding recovery guidance"
                        },
                        Some(json!({
                            "consecutive": consecutive,
                            "stop_at": stop_at,
                            "nested": self.nested,
                            "model": turn.agent.model,
                        })),
                    );
                    if stopped {
                        break Output::Error {
                            message: TODO_LOOP_STOP_MESSAGE.into(),
                            kind: None,
                        };
                    }
                    let note = if self.nested && consecutive >= TODO_LOOP_STOP_AT {
                        session_tools::todo_loop_child_warning(&tool_names, stop_at - consecutive)
                    } else {
                        session_tools::todo_loop_recovery_message(&tool_names)
                    };
                    history.push(Message::User(system(&note)));
                }
            }
        };
        // ROADMAP M3 layer 4 turn-end cross-check: a denied change the per-call checks missed.
        // A final answer already ran it (`checked_end`): only its excusals are spent here.
        let caught = if checked_end {
            turn_guard.spend_excused();
            None
        } else {
            shell_guard::turn_end(turn_guard, role, &ctx)
        };
        let output = match caught {
            Some(refusal) => {
                let verdict = self.judge_refusal(
                    host,
                    &ctx.session_dir,
                    &agent_id,
                    &mut ledger,
                    &refusal,
                    &json!({}),
                );
                let hard = verdict.step != policy_guard::Step::Soft;
                history.push(Message::User(system(&policy_guard::warning(
                    &refusal,
                    verdict.strike,
                    &ctx.session_dir,
                    hard,
                    self.soft_block,
                ))));
                snapshots.maybe(host, &history);
                // Soft here = the turn already ended another way (error, step budget): the note
                // stays in the history for the next turn, the output is kept.
                if hard {
                    Output::PolicyViolation {
                        message: policy_guard::one_line(&refusal, verdict.strike),
                    }
                } else {
                    output
                }
            }
            None => output,
        };
        let output = match output {
            Output::Text { text } => {
                // Owner 2026-11-13: an unreadable marker is not silent; the next turn opens with
                // a system note quoting it and the expected form (docs/harness.md#marker-feedback).
                if let Some(note) = send_file::marker_feedback(&text) {
                    self.log.log(
                        host,
                        Level::Info,
                        "Final answer held an unreadable marker; feedback queued for the next turn",
                        Some(json!({
                            "model": turn.agent.model,
                            "markers": send_file::unreadable_markers(&text).iter().map(|(b, _)| b.as_str()).collect::<Vec<_>>(),
                        })),
                    );
                    history.push(Message::User(system(&note)));
                }
                let (text, files) = send_file::deliver_as(&ctx, &text, role);
                files.iter().for_each(|e| host.emit(e));
                Output::Text { text }
            }
            other => other,
        };
        host.emit(&Event::Finish {
            agent_id,
            total_cost: 0.0,
        });
        Ok(RunState {
            messages: history,
            output,
            system: template,
            ended_at: Some(chrono::Utc::now().timestamp_millis()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: "echo".into(),
            arguments: "{}".into(),
        }
    }

    fn assistant(text: &str, calls: &[&str]) -> Message {
        Message::Assistant {
            text: text.into(),
            reasoning: String::new(),
            tool_calls: calls.iter().map(|id| call(id)).collect(),
        }
    }

    fn tool(id: &str) -> Message {
        Message::Tool {
            tool_call_id: id.into(),
            content: "ok".into(),
        }
    }

    #[test]
    fn unanswered_calls_are_dropped_and_empty_assistants_removed() {
        let history = vec![
            Message::User("go".into()),
            assistant("", &["a", "b"]),
            tool("a"),
            Message::User("next".into()),
            assistant("", &["c"]),
            assistant("trailing", &["d"]),
        ];
        let kept = drop_unanswered_tool_calls(history);
        assert_eq!(
            kept,
            vec![
                Message::User("go".into()),
                assistant("", &["a"]),
                tool("a"),
                Message::User("next".into()),
                assistant("trailing", &[]),
            ]
        );
    }

    #[test]
    fn answered_history_is_unchanged() {
        let history = vec![
            Message::User("go".into()),
            assistant("x", &["a"]),
            tool("a"),
        ];
        assert_eq!(drop_unanswered_tool_calls(history.clone()), history);
    }

    #[test]
    fn usage_line_skips_absent_fields() {
        let usage = CallUsage {
            input: Some(5),
            output: Some(2),
            tok_per_s: Some(31.5),
            ..CallUsage::default()
        };
        assert_eq!(
            usage_line(&usage, 40, 900, None).unwrap(),
            r#"SAENGHARNESS_USAGE {"input":5,"output":2,"tok_per_s":31.5,"schema_tokens":40,"estimate":900}"#
        );
        let written = CallUsage {
            input: Some(9),
            cache_hit: Some(3),
            cache_write: Some(4),
            ..CallUsage::default()
        };
        assert_eq!(
            usage_line(&written, 40, 900, Some("compaction:manual+tool_unlock")).unwrap(),
            r#"SAENGHARNESS_USAGE {"input":9,"cache_hit":3,"cache_write":4,"schema_tokens":40,"estimate":900,"prefix_break":"compaction:manual+tool_unlock"}"#
        );
        assert_eq!(usage_line(&CallUsage::default(), 40, 900, None), None);
    }

    /// `SAENGHARNESS_LLM_HEADERS` (docs/opencode-go.md): a JSON object becomes the client's extra
    /// headers; malformed values are hard errors naming the env.
    #[test]
    fn extra_headers_come_from_the_headers_env() {
        let env = |key: &str| {
            match key {
            BASE_URL_ENV => Some("https://opencode.ai/zen/go/v1".to_owned()),
            HEADERS_ENV => Some(
                r#"{"x-opencode-session":"ses_0123456789abABCDEFGHIJKLMN","x-opencode-client":"desktop"}"#
                    .to_owned(),
            ),
            _ => None,
        }
        };
        let config = client_config("deepseek-v4.1-flash", &env).expect("valid env");
        let mut headers = config.headers.clone();
        headers.sort();
        assert_eq!(
            headers,
            [
                ("x-opencode-client".to_owned(), "desktop".to_owned()),
                (
                    "x-opencode-session".to_owned(),
                    "ses_0123456789abABCDEFGHIJKLMN".to_owned()
                ),
            ]
        );
        let no_headers = client_config("m", &|k| match k {
            BASE_URL_ENV => Some("http://127.0.0.1:8080/v1".to_owned()),
            HEADERS_ENV => Some("{}".to_owned()),
            _ => None,
        })
        .expect("valid env");
        assert!(no_headers.headers.is_empty());
        let blank = client_config("m", &|k| match k {
            BASE_URL_ENV => Some("http://127.0.0.1:8080/v1".to_owned()),
            HEADERS_ENV => Some("  ".to_owned()),
            _ => None,
        })
        .expect("blank env is no headers");
        assert!(blank.headers.is_empty());
        for (raw, message) in [
            (
                "x",
                "SAENGHARNESS_LLM_HEADERS is not valid JSON: expected value at line 1 column 1",
            ),
            (
                "[\"x\"]",
                "SAENGHARNESS_LLM_HEADERS must be a JSON object of header names to string values",
            ),
            (
                r#"{"x-opencode-session":1}"#,
                "SAENGHARNESS_LLM_HEADERS: header \"x-opencode-session\" needs a string value",
            ),
        ] {
            let result = client_config("m", &|k| match k {
                BASE_URL_ENV => Some("http://127.0.0.1:8080/v1".to_owned()),
                HEADERS_ENV => Some(raw.to_owned()),
                _ => None,
            });
            assert_eq!(result.err().as_deref(), Some(message), "{raw}");
        }
    }

    #[test]
    fn a_timeout_give_up_says_never_retried_and_is_warn_when_the_bot_retries() {
        // The 2026-11-17 webhook: `streak: 0` under "repeated stream recoveries".
        let (level, message) = give_up_log(RecoverySource::Timeout, 0, false);
        assert_eq!(level, Level::Error);
        assert_eq!(
            message,
            "Giving up: a timeout recovery is never retried in-process"
        );
        assert!(!message.contains("repeated"));
        assert_eq!(give_up_log(RecoverySource::Timeout, 0, true).0, Level::Warn);
        // A guard trip the bot does not retry stays ERROR even with the env.
        assert_eq!(
            give_up_log(RecoverySource::RepeatGuard, 0, true),
            (
                Level::Error,
                "Giving up: a repeat-guard recovery is never retried in-process".into()
            )
        );
        // A retryable source that ran out: the streak is real.
        assert_eq!(
            give_up_log(RecoverySource::StreamInterrupted, MAX_RECOVERIES, true),
            (Level::Error, "Giving up after 3 stream recoveries".into())
        );
    }

    #[test]
    fn the_bot_idle_retry_env_turns_on_idle_trip_warn() {
        let with = |v: Option<&'static str>| {
            client_config("m", &move |k| match k {
                BASE_URL_ENV => Some("http://127.0.0.1:8080/v1".to_owned()),
                common::llm::GuardLimits::BOT_IDLE_RETRY_ENV => v.map(str::to_owned),
                _ => None,
            })
            .unwrap()
            .guards
            .idle_trip_warn
        };
        assert!(with(Some("1")));
        assert!(!with(None));
        assert!(!with(Some("0")));
    }

    #[test]
    fn local_thread_proxy_gets_agent_and_turn_headers_only_on_loopback_thread_key() {
        let env_main = |k: &str| match k {
            BASE_URL_ENV => Some("http://127.0.0.1:8766/chatgpt/v1".to_owned()),
            API_KEY_ENV => Some("saengharness-thread-42".to_owned()),
            _ => None,
        };
        let cfg1 = client_config("gpt-6.2-sol", &env_main).unwrap();
        let cfg2 = client_config("gpt-6.2-sol", &env_main).unwrap();
        let hdr = |c: &common::llm::ClientConfig, name: &str| {
            c.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.clone())
        };
        assert_eq!(hdr(&cfg1, "x-saengharness-agent").as_deref(), Some("main"));
        let turn1 = hdr(&cfg1, "x-saengharness-turn").expect("turn header present");
        let turn2 = hdr(&cfg2, "x-saengharness-turn").expect("turn header present");
        assert!(!turn1.is_empty() && turn1 != turn2, "{turn1} vs {turn2}");

        // Sub-agent env overrides agent name on localhost / [::1].
        let sub = client_config("gpt-6.2-sol", &|k| match k {
            BASE_URL_ENV => Some("http://localhost:8766/chatgpt/v1".to_owned()),
            API_KEY_ENV => Some("saengharness-thread-42".to_owned()),
            "SAENGHARNESS_AGENT_NAME" => Some("coder-w1".to_owned()),
            _ => None,
        })
        .unwrap();
        assert_eq!(
            hdr(&sub, "x-saengharness-agent").as_deref(),
            Some("coder-w1")
        );
        let ipv6 = client_config("gpt-6.2-sol", &|k| match k {
            BASE_URL_ENV => Some("http://[::1]:8766/chatgpt/v1".to_owned()),
            API_KEY_ENV => Some("saengharness-thread-42".to_owned()),
            _ => None,
        })
        .unwrap();
        assert_eq!(hdr(&ipv6, "x-saengharness-agent").as_deref(), Some("main"));

        // External host (even with thread-shaped key) and non-thread loopback (llama.cpp) get neither.
        for (url, key) in [
            (
                "https://api.deepseek.com/v1",
                Some("saengharness-thread-42"),
            ),
            (
                "https://127.0.0.1.evil.example/v1",
                Some("saengharness-thread-42"),
            ),
            ("http://127.0.0.1:8080/v1", Some("sk-local")),
            ("http://127.0.0.1:8080/v1", None),
        ] {
            let cfg = client_config("m", &|k| match k {
                BASE_URL_ENV => Some(url.to_owned()),
                API_KEY_ENV => key.map(str::to_owned),
                "SAENGHARNESS_AGENT_NAME" => Some("coder-w1".to_owned()),
                _ => None,
            })
            .unwrap();
            assert!(
                hdr(&cfg, "x-saengharness-agent").is_none()
                    && hdr(&cfg, "x-saengharness-turn").is_none(),
                "leaked internal headers to {url} / {key:?}: {:?}",
                cfg.headers
            );
        }
    }
}
