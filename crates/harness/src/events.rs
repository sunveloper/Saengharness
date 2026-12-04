// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Turn events and their two renderings: `--json` (one JSON object per stdout line, read by the
//! bot) and human (text on stdout, markers on stderr).

use std::io::Write;

use serde::Serialize;
use serde_json::Value;

/// One question of an `ask_user` call, as its schema parses it (unknown keys dropped,
/// `multiSelect` defaulted).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    pub question: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub options: Vec<AskOption>,
    pub multi_select: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validation: Option<Validation>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AskOption {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Rules for the "Other" text input.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Validation {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_length: Option<serde_json::Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_length: Option<serde_json::Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Event {
    Start {
        agent_id: String,
        message_history_length: usize,
    },
    /// One assistant step's text.
    Text {
        text: String,
    },
    Error {
        message: String,
        /// `stream-interrupted|output-limit|repeat-guard|reasoning-runaway|timeout|provider-error`.
        #[serde(skip_serializing_if = "Option::is_none")]
        source: Option<String>,
    },
    ToolCall {
        tool_call_id: String,
        tool_name: String,
        input: Value,
    },
    ToolResult {
        tool_call_id: String,
        tool_name: String,
        output: String,
    },
    Finish {
        agent_id: String,
        total_cost: f64,
    },
    /// A file the final answer attached (`send_file` marker, checked); the bot uploads it.
    SendFile {
        path: String,
        caption: String,
        bytes: u64,
    },
    AskUser {
        id: String,
        questions: Vec<Question>,
    },
    /// A reasoning delta: one line per delta in `--json`, folded onto one stderr line otherwise.
    ReasoningChunk {
        agent_id: String,
        chunk: String,
    },
    /// Run-cumulative token totals (finished calls + the streaming call so far). The progress
    /// card prices it live; the per-call lines stay on stderr (`SAENGHARNESS_USAGE`).
    Usage {
        agent_id: String,
        /// Prompt tokens including cache hits, as sent by the provider.
        input: u64,
        output: u64,
        /// Cache-hit part of `input`.
        cache_hit: u64,
        /// Cache-write part of `input` (the cc endpoint); omitted at 0.
        #[serde(skip_serializing_if = "is_zero")]
        cache_write: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        tok_per_s: Option<f64>,
    },
    /// A role's call the policy guard refused (docs/orchestrator.md#guard-engine). `soft` = the
    /// turn went on (P1); hard = the orchestrator's turn stops (exit 5), a child's stops the
    /// child's turn (M6; its caller reads `status: policy_violation`).
    PolicyViolation {
        role: String,
        tool: String,
        paths: Vec<String>,
        classes: Vec<String>,
        /// Enforcement layer (2 = pre-call file guard; 3-5 = shell guard, M3).
        layer: u8,
        /// Lines in `<session dir>/orchestrator/violations.jsonl`, this one included.
        strike: u32,
        /// The denied change was undone (layers 4-5); `false` = nothing was written.
        restored: bool,
        /// The restore failed: the thread needs the owner (no auto-resume).
        quarantined: bool,
        /// The turn went on (a soft block below the strike limit); `false` = it stopped.
        soft: bool,
        /// First 12 hex of sha256 over the refused targets (`policy_guard::fingerprint`).
        fingerprint: String,
        /// Refusals of these targets in this turn, this one included.
        repeat: u32,
        /// The strike limit the ladder used for this role.
        of: u32,
    },
}

/// Owner approval card events (docs/designs/anvil-soft-block-and-approval.md, Implementation
/// notes): one JSON line each on stdout, keys exactly as written (snake_case). Kept out of
/// [`Event`] so its exhaustive matchers stay as they are; `approval::default_sink` writes them.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ApprovalEvent {
    ApprovalRequest {
        id: String,
        key: String,
        tool: String,
        timeout_s: u64,
    },
    /// Every heartbeat (30 s) while the card is pending: progress for the bot's stall watchdog.
    ApprovalWait { id: String, waited_s: u64 },
    /// `decision` = `once|session|reject|timeout|unavailable`; `by` = `owner|harness|boot`.
    ApprovalDecision {
        id: String,
        decision: String,
        by: String,
    },
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Writes events in the chosen mode. Write errors are ignored: a closed pipe must not fail the
/// turn, whose state is saved regardless.
pub struct Emitter<'a> {
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
    pub json: bool,
    thinking: String,
    /// `--events-file`: every event as a `--json` line, whatever the mode (a sub-agent's live
    /// feed for the bot's card, docs/harness.md#sub-agents).
    events: Option<std::fs::File>,
}

impl<'a> Emitter<'a> {
    pub fn new(out: &'a mut dyn Write, err: &'a mut dyn Write, json: bool) -> Self {
        Emitter {
            out,
            err,
            json,
            thinking: String::new(),
            events: None,
        }
    }

    pub fn with_events_file(mut self, file: std::fs::File) -> Self {
        self.events = Some(file);
        self
    }

    pub fn emit(&mut self, event: &Event) {
        if let Some(file) = self.events.as_mut()
            // silent-ok: Event is plain serde data, serialization cannot fail
            && let Ok(line) = serde_json::to_string(event)
        {
            let _ = writeln!(file, "{line}"); // silent-ok: a lost card line must not fail the turn
        }
        if self.json {
            // silent-ok: Event is plain serde data, serialization cannot fail
            if let Ok(line) = serde_json::to_string(event) {
                let _ = writeln!(self.out, "{line}"); // silent-ok: stdout write; no other channel to report it
            }
            return;
        }
        match event {
            Event::Text { text } => {
                let _ = writeln!(self.out, "{text}"); // silent-ok: stdout write; no other channel to report it
            }
            Event::Error { message, .. } => self.line(&format!("error: {message}")),
            Event::ToolCall { tool_name, .. } => self.line(&format!("[tool] {tool_name}")),
            Event::AskUser { questions, .. } => {
                for q in questions {
                    self.line(&format!("[ask] {}", q.question));
                }
            }
            Event::ReasoningChunk { chunk, .. } => {
                self.thinking.push_str(chunk);
                let mut folded = self
                    .thinking
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                self.line(&format!("[thinking] {folded}"));
                // A delta ending in whitespace leaves a word break for the next one.
                if !folded.is_empty() && self.thinking.ends_with(char::is_whitespace) {
                    folded.push(' ');
                }
                self.thinking = folded;
            }
            Event::SendFile { path, .. } => self.line(&format!("[file] {path}")),
            Event::PolicyViolation {
                role, tool, paths, ..
            } => self.line(&format!(
                "[policy] {role}: {tool} on {} refused",
                paths.join(", ")
            )),
            Event::Start { .. }
            | Event::ToolResult { .. }
            | Event::Finish { .. }
            | Event::Usage { .. } => {}
        }
    }

    /// A failed run: `error: agent run failed: <message>` on stderr, and an `error` event in the
    /// events file only (a sub-agent card's ❌ line reads the reason there; stdout keeps its shape).
    pub fn fail(&mut self, message: &str) {
        if let Some(file) = self.events.as_mut() {
            let event = serde_json::json!({"type": "error", "message": message});
            let _ = writeln!(file, "{event}"); // silent-ok: a lost card line must not fail the turn
        }
        self.line(&format!("error: agent run failed: {message}"));
    }

    /// One stderr line.
    pub fn line(&mut self, text: &str) {
        let _ = writeln!(self.err, "{text}"); // silent-ok: stderr write; no other channel to report it
    }
}
