//! Progress watchdog: every backend run is cut by the condition it is in (M3). See `docs/watch.md`.
//!
//! The runner feeds each new stdout chunk to a [`Watch`] every poll; [`Watch::check`] names
//! the first condition whose limit is reached; the runner kills the tree and keeps its
//! stdout, the backend's parser delivers the reply so far and the job posts [`trip_notice`]. Only
//! progress resets the clock: new thinking, new answer text, a tool call, a tool result. Retry noise,
//! heartbeats and init events do not.
//!
//! Conditions, checked in this order: `max_total` > `repeat_answer` > `repeat_think` > `tool`
//! (a call has no result yet) > `silent`. A loop ([`crate::repetition`]) trips only if its
//! stream still grew after the loop was first seen. Pure logic: the caller passes `now`
//! (wall clock, epoch seconds), so restart recovery can rebuild a watch from file times.

mod follow;
mod hooks;

use common::config::keys::{self, FloatKey, StrKey};
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use common::config::Settings;
use serde_json::{Map, Value};

use crate::repetition::{Finding, LoopKind, TAIL_CHARS, ToolSig, find_loop, tool_signature};

pub use follow::{FileFollower, READ_MAX_BYTES, RECOVERY_POLL, Recovery};
pub use hooks::{WatchHooks, epoch_now};

pub const KEY_MAX_HOURS: FloatKey = keys::SAENGHARNESS_WATCH_MAX_HOURS;
pub const KEY_LONG_MAX_HOURS: FloatKey = keys::SAENGHARNESS_WATCH_LONG_MAX_HOURS;
pub const KEY_REPEAT_ANSWER_MIN: FloatKey = keys::SAENGHARNESS_WATCH_REPEAT_ANSWER_MIN;
pub const KEY_REPEAT_THINK_MIN: FloatKey = keys::SAENGHARNESS_WATCH_REPEAT_THINK_MIN;
pub const KEY_TOOL_MIN: FloatKey = keys::SAENGHARNESS_WATCH_TOOL_MIN;
pub const KEY_SILENT_MIN: FloatKey = keys::SAENGHARNESS_WATCH_SILENT_MIN;
pub const KEY_STALL_DETECT: StrKey = keys::SAENGHARNESS_STALL_DETECT;

const TOOLS_KEPT: usize = 50;
const STALL_OFF: [&str; 4] = ["0", "false", "off", "no"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Condition {
    Silent,
    Tool,
    RepeatAnswer,
    RepeatThink,
    MaxTotal,
}

impl Condition {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Silent => "silent",
            Self::Tool => "tool",
            Self::RepeatAnswer => "repeat_answer",
            Self::RepeatThink => "repeat_think",
            Self::MaxTotal => "max_total",
        }
    }

    /// The stream name in notices ([`crate::i18n`]); empty for non-loop conditions.
    fn loop_what(self) -> &'static str {
        match self {
            Self::RepeatAnswer => crate::t!(th: "คำตอบ/tool ", en: "answer/tool "),
            Self::RepeatThink => crate::t!(th: "ความคิด", en: "thought "),
            _ => "",
        }
    }
}

/// Seconds per condition. `max_total_s` 0 = no cap; `repeat` false = no loop trips.
/// `long_total_s` replaces `max_total_s` on a long turn ([`Limits::long`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Limits {
    pub silent_s: f64,
    pub tool_s: f64,
    pub repeat_answer_s: f64,
    pub repeat_think_s: f64,
    pub max_total_s: f64,
    pub long_total_s: f64,
    pub repeat: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            silent_s: 60.0 * 60.0,
            tool_s: 120.0 * 60.0,
            repeat_answer_s: 5.0 * 60.0,
            repeat_think_s: 10.0 * 60.0,
            max_total_s: 24.0 * 3600.0,
            long_total_s: 336.0 * 3600.0,
            repeat: true,
        }
    }
}

impl Limits {
    /// `[saengharness] watch_*` (minutes floor 1, hours floor 0) and `stall_detect`. Read per
    /// run, so a changed config reaches the next run.
    pub fn from_settings(settings: &Settings) -> Self {
        let min = |key| settings.float(key, 1.0) * 60.0;
        // Default "on": unset or "" keeps loop trips on; only an explicit off value stops them.
        let repeat = settings
            .get(KEY_STALL_DETECT)
            .is_none_or(|raw| !STALL_OFF.contains(&raw.trim().to_lowercase().as_str()));
        Self {
            silent_s: min(KEY_SILENT_MIN),
            tool_s: min(KEY_TOOL_MIN),
            repeat_answer_s: min(KEY_REPEAT_ANSWER_MIN),
            repeat_think_s: min(KEY_REPEAT_THINK_MIN),
            max_total_s: settings.float(KEY_MAX_HOURS, 0.0) * 3600.0,
            long_total_s: settings.float(KEY_LONG_MAX_HOURS, 0.0) * 3600.0,
            repeat,
        }
    }

    /// These limits for a [`long_turn`]: `long_total_s` becomes the total cap.
    pub fn long(self) -> Self {
        Self {
            max_total_s: self.long_total_s,
            ..self
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Trip {
    pub condition: Condition,
    /// How long the condition held (the whole run for `max_total`).
    pub held_s: f64,
    pub limit_s: f64,
    pub run_s: f64,
    pub finding: Option<Finding>,
    pub tool: Option<String>,
}

/// The loop a stream is in, for the card warning.
#[derive(Debug, Clone, PartialEq)]
pub struct LoopInfo {
    pub condition: Condition,
    pub kind: LoopKind,
    pub sample: String,
    pub count: usize,
    pub since: f64,
    pub limit_s: f64,
}

/// What the card and the status line show. `condition` is `Tool` or `Silent`.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub started: f64,
    pub last_progress: f64,
    pub progressed: bool,
    pub condition: Condition,
    pub limit_s: f64,
    pub tool: Option<String>,
    pub loop_info: Option<LoopInfo>,
}

/// One text stream (answer or thinking) and the loop it is in.
#[derive(Default)]
struct Stream {
    tail: String,
    tail_chars: usize,
    /// Chars ever added: growth survives the bounded tail.
    size: usize,
    dirty: bool,
    finding: Option<Finding>,
    since: f64,
    mark: usize,
}

impl Stream {
    fn add(&mut self, text: &str) {
        let n = text.chars().count();
        self.tail.push_str(text);
        self.tail_chars += n;
        if self.tail_chars > 2 * TAIL_CHARS {
            self.tail = crate::repetition::tail_chars(&self.tail, TAIL_CHARS).to_string();
            self.tail_chars = TAIL_CHARS;
        }
        self.size += n;
        self.dirty = true;
    }

    fn reset(&mut self) {
        self.tail.clear();
        self.tail_chars = 0;
        self.dirty = true;
    }
}

#[derive(Clone, Copy)]
enum Which {
    Answer,
    Think,
}

pub struct Watch {
    limits: Limits,
    started: f64,
    last_progress: f64,
    progressed: bool,
    partial: String,
    /// The open line is plain text, already counted.
    mid_plain: bool,
    /// Tool call id -> tool name, in insertion order.
    pending: Vec<(String, String)>,
    think_tokens: i64,
    /// Claude background tasks running (last `background_tasks_changed`): silent/tool trips hold.
    background: usize,
    /// Tool signature + the epoch seconds its call started (tool-loop gap check).
    tools: Vec<(ToolSig, f64)>,
    tool_calls: usize,
    answer: Stream,
    think: Stream,
}

impl Watch {
    pub fn new(limits: Limits, started: f64) -> Self {
        Self {
            limits,
            started,
            last_progress: started,
            progressed: false,
            partial: String::new(),
            mid_plain: false,
            pending: Vec::new(),
            think_tokens: 0,
            background: 0,
            tools: Vec::new(),
            tool_calls: 0,
            answer: Stream::default(),
            think: Stream::default(),
        }
    }

    // ── input ──────────────────────────────────────────────────────

    /// A new stdout chunk. JSON lines wait for their newline; plain text counts at once.
    pub fn feed(&mut self, text: &str, now: f64) {
        if text.is_empty() {
            return;
        }
        let joined = std::mem::take(&mut self.partial) + &text.replace('\r', "");
        let mut lines: Vec<&str> = joined.split('\n').collect();
        // silent-ok: split always yields one element, pop cannot fail
        self.partial = lines.pop().unwrap_or_default().to_string();
        for line in lines {
            if self.mid_plain {
                self.mid_plain = false;
                self.text(Which::Answer, &format!("{line}\n"), now);
            } else {
                self.line(line, now);
            }
        }
        let head = self.partial.trim_start();
        if !self.partial.is_empty()
            && (self.mid_plain || (!head.is_empty() && !head.starts_with('{')))
        {
            let open = std::mem::take(&mut self.partial);
            self.text(Which::Answer, &open, now);
            self.mid_plain = true;
        }
    }

    fn line(&mut self, line: &str, now: f64) {
        let stripped = line.trim();
        if stripped.is_empty() {
            return;
        }
        if stripped.starts_with('{')
            && let Ok(Value::Object(event)) = serde_json::from_str::<Value>(stripped)
        {
            match event.get("type") {
                Some(Value::String(kind))
                    if matches!(kind.as_str(), "system" | "assistant" | "user" | "result") =>
                {
                    self.claude(&event, kind, now);
                }
                _ if event.contains_key("event") => self.agy(&event, now),
                Some(Value::String(kind)) => self.harness(&event, kind, now),
                _ => {}
            }
            return;
        }
        self.text(Which::Answer, &format!("{line}\n"), now);
    }

    fn claude(&mut self, event: &Map<String, Value>, kind: &str, now: f64) {
        if kind == "system" {
            if event.get("subtype").and_then(Value::as_str) == Some("background_tasks_changed") {
                let tasks = event.get("tasks").and_then(Value::as_array);
                self.background = tasks.map_or(0, Vec::len);
                self.progress(now);
            }
            if event.get("subtype").and_then(Value::as_str) == Some("thinking_tokens") {
                let tokens = event.get("estimated_tokens").and_then(Value::as_i64);
                let delta = event.get("estimated_tokens_delta").and_then(Value::as_f64);
                let rising =
                    tokens.is_some_and(|t| t > self.think_tokens) || delta.is_some_and(|d| d > 0.0);
                if let Some(t) = tokens {
                    self.think_tokens = t;
                }
                if rising {
                    self.progress(now);
                }
            }
            return;
        }
        if kind == "result" {
            self.progress(now);
            return;
        }
        self.think_tokens = 0; // the estimate restarts with each thinking block
        let content = match event.get("message") {
            Some(Value::Object(message)) => message.get("content"),
            _ => event.get("content"),
        };
        let Some(Value::Array(blocks)) = content else {
            return;
        };
        for block in blocks {
            let Value::Object(block) = block else {
                continue;
            };
            let btype = block.get("type").and_then(Value::as_str);
            if kind == "user" {
                if btype == Some("tool_result") {
                    self.tool_end(block.get("tool_use_id"), now);
                }
                continue;
            }
            match btype {
                Some("text") => {
                    let text = format!("{}\n", py_str(block.get("text")));
                    self.text(Which::Answer, &text, now);
                }
                Some("tool_use") => {
                    let name = block.get("name").and_then(Value::as_str);
                    self.tool_start(block.get("id"), name, block.get("input"), now);
                }
                Some("thinking" | "redacted_thinking") => {
                    // Claude Code sends the block empty: its arrival is the progress.
                    let text = format!("{}\n", py_str(block.get("thinking")));
                    self.text(Which::Think, &text, now);
                    self.progress(now);
                }
                _ => {}
            }
        }
    }

    fn harness(&mut self, event: &Map<String, Value>, kind: &str, now: f64) {
        match kind {
            "reasoning_chunk" => self.text(Which::Think, &py_str(event.get("chunk")), now),
            "text" => self.text(Which::Answer, &py_str(event.get("text")), now),
            "tool_call" => {
                let name = event.get("toolName").and_then(Value::as_str);
                self.tool_start(event.get("toolCallId"), name, event.get("input"), now);
            }
            "tool_result" => self.tool_end(event.get("toolCallId"), now),
            "subagent_start" | "subagent_finish" | "finish" | "run_result" | "ask_user" => {
                self.progress(now);
            }
            _ => {}
        }
    }

    fn agy(&mut self, event: &Map<String, Value>, now: f64) {
        if event.get("event").and_then(Value::as_str) != Some("step_update") {
            return;
        }
        let Some(Value::Object(step)) = event.get("step_update") else {
            return;
        };
        let index = match step.get("step_index") {
            None | Some(Value::Null) => "None".to_string(),
            Some(other) => py_str(Some(other)),
        };
        let key = Value::String(format!("agy:{index}"));
        match step.get("step_type").and_then(Value::as_str) {
            Some("tool") => {
                if step.get("state").and_then(Value::as_str) != Some("ACTIVE") {
                    self.tool_end(Some(&key), now);
                // silent-ok: key built as a String just above
                } else if !self.is_pending(key.as_str().unwrap_or_default()) {
                    // Tool steps may run in parallel.
                    let info = step.get("tool_info").and_then(Value::as_object);
                    let name = step
                        .get("tool_name")
                        .and_then(Value::as_str)
                        .filter(|n| !n.is_empty())
                        .or_else(|| info.and_then(|i| i.get("name")).and_then(Value::as_str));
                    let args = info.and_then(|i| i.get("parameters"));
                    self.tool_start(Some(&key), name, args, now);
                }
            }
            Some("agent_response") => {
                // A tool step is not always marked done; the model talking again means its
                // tools returned.
                self.pending.retain(|(id, _)| !id.starts_with("agy:"));
                self.text(Which::Answer, &py_str(step.get("text_delta")), now);
            }
            _ => {}
        }
    }

    fn is_pending(&self, id: &str) -> bool {
        self.pending.iter().any(|(k, _)| k == id)
    }

    fn tool_start(
        &mut self,
        call_id: Option<&Value>,
        name: Option<&str>,
        args: Option<&Value>,
        now: f64,
    ) {
        let empty = Value::Object(Map::new());
        let sig = tool_signature(name, args.filter(|a| !a.is_null()).unwrap_or(&empty));
        if let Some(id) = call_key(call_id) {
            match self.pending.iter_mut().find(|(k, _)| *k == id) {
                Some(slot) => slot.1 = sig.0.clone(),
                None => self.pending.push((id, sig.0.clone())),
            }
        }
        self.tools.push((sig, now));
        let excess = self.tools.len().saturating_sub(TOOLS_KEPT);
        self.tools.drain(..excess);
        self.tool_calls += 1;
        // A tool call ends the text segment before it: text loops are judged on the text
        // since the last call, tool loops on the calls.
        self.answer.reset();
        self.think.reset();
        self.progress(now);
    }

    fn tool_end(&mut self, call_id: Option<&Value>, now: f64) {
        if let Some(id) = call_key(call_id) {
            self.pending.retain(|(k, _)| *k != id);
        }
        self.progress(now);
    }

    fn text(&mut self, which: Which, text: &str, now: f64) {
        if text.is_empty() {
            return;
        }
        self.stream_mut(which).add(text);
        if !text.trim().is_empty() {
            self.progress(now);
        }
    }

    /// Outside activity of this run (a sub agent's events file grew): progress, no stream text.
    pub fn heartbeat(&mut self, now: f64) {
        self.progress(now);
    }

    fn progress(&mut self, now: f64) {
        self.last_progress = self.last_progress.max(now);
        self.progressed = true;
    }

    // ── judgement ──────────────────────────────────────────────────

    fn stream_mut(&mut self, which: Which) -> &mut Stream {
        match which {
            Which::Answer => &mut self.answer,
            Which::Think => &mut self.think,
        }
    }

    fn streams(&self) -> [(Condition, &Stream, f64); 2] {
        [
            (
                Condition::RepeatAnswer,
                &self.answer,
                self.limits.repeat_answer_s,
            ),
            (
                Condition::RepeatThink,
                &self.think,
                self.limits.repeat_think_s,
            ),
        ]
    }

    fn mark(&self, stream: &Stream, finding: &Finding) -> usize {
        if finding.kind == LoopKind::Tool {
            self.tool_calls
        } else {
            stream.size
        }
    }

    fn scan(&mut self, now: f64) {
        if !self.limits.repeat {
            return;
        }
        for which in [Which::Answer, Which::Think] {
            let tool_calls = self.tool_calls;
            let tools: &[(ToolSig, f64)] = match which {
                Which::Answer => &self.tools,
                Which::Think => &[],
            };
            let stream = match which {
                Which::Answer => &self.answer,
                Which::Think => &self.think,
            };
            if !stream.dirty {
                continue;
            }
            let found = find_loop(&stream.tail, tools);
            let stream = self.stream_mut(which);
            stream.dirty = false;
            if let Some(hit) = &found {
                let changed = stream
                    .finding
                    .as_ref()
                    .is_none_or(|old| (old.kind, &old.sample) != (hit.kind, &hit.sample));
                if changed {
                    stream.since = now;
                    stream.mark = if hit.kind == LoopKind::Tool {
                        tool_calls
                    } else {
                        stream.size
                    };
                }
            }
            stream.finding = found;
        }
    }

    fn tool_name(&self) -> Option<String> {
        self.pending.last().map(|(_, name)| name.clone())
    }

    /// The first condition whose limit is reached, or None.
    pub fn check(&mut self, now: f64) -> Option<Trip> {
        let run = now - self.started;
        let held = now - self.last_progress;
        let lim = self.limits.clone();
        if lim.max_total_s > 0.0 && run >= lim.max_total_s {
            return Some(trip(Condition::MaxTotal, run, lim.max_total_s, run));
        }
        self.scan(now);
        for (condition, stream, limit) in self.streams() {
            if let Some(found) = &stream.finding
                && now - stream.since >= limit
                && self.mark(stream, found) != stream.mark
            {
                return Some(Trip {
                    finding: Some(found.clone()),
                    ..trip(condition, now - stream.since, limit, run)
                });
            }
        }
        if self.background > 0 {
            // A sub agent may work quietly for hours; max_total and the loop trips still apply.
        } else if !self.pending.is_empty() {
            if held >= lim.tool_s {
                return Some(Trip {
                    tool: self.tool_name(),
                    ..trip(Condition::Tool, held, lim.tool_s, run)
                });
            }
        } else if held >= lim.silent_s {
            return Some(trip(Condition::Silent, held, lim.silent_s, run));
        }
        None
    }

    /// What the card and the status line show (plain data, publishable).
    pub fn snapshot(&mut self, now: f64) -> Snapshot {
        self.scan(now);
        let waiting = !self.pending.is_empty();
        let loop_info = self
            .streams()
            .into_iter()
            .find_map(|(condition, stream, limit)| {
                stream.finding.as_ref().map(|found| LoopInfo {
                    condition,
                    kind: found.kind,
                    sample: found.sample.clone(),
                    count: found.count,
                    since: stream.since,
                    limit_s: limit,
                })
            });
        Snapshot {
            started: self.started,
            last_progress: self.last_progress,
            progressed: self.progressed,
            condition: if waiting {
                Condition::Tool
            } else {
                Condition::Silent
            },
            limit_s: if waiting {
                self.limits.tool_s
            } else {
                self.limits.silent_s
            },
            tool: if waiting { self.tool_name() } else { None },
            loop_info,
        }
    }
}

fn trip(condition: Condition, held_s: f64, limit_s: f64, run_s: f64) -> Trip {
    Trip {
        condition,
        held_s,
        limit_s,
        run_s,
        finding: None,
        tool: None,
    }
}

/// Text of a value: strings raw, falsy values empty, other JSON as text.
fn py_str(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => String::new(),
        Some(other) => other.to_string(),
    }
}

/// A tool call id as the pending-map key; JSON null or missing = no id.
fn call_key(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

/// job id -> latest snapshot; written by the runner poll, read by the card and status line.
#[derive(Default)]
pub struct Snapshots(Mutex<HashMap<String, Snapshot>>);

impl Snapshots {
    pub fn publish(&self, job_id: &str, snap: Snapshot) {
        if !job_id.is_empty() {
            self.lock().insert(job_id.to_string(), snap);
        }
    }

    pub fn unpublish(&self, job_id: &str) {
        self.lock().remove(job_id);
    }

    pub fn get(&self, job_id: &str) -> Option<Snapshot> {
        self.lock().get(job_id).cloned()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Snapshot>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `45s · 1m35s · 30m · 2h01m · 12h` (negative = 0s).
pub fn dur(seconds: f64) -> String {
    let s = if seconds > 0.0 { seconds as u64 } else { 0 };
    if s < 90 {
        return format!("{s}s");
    }
    if s < 7200 {
        let (m, s) = (s / 60, s % 60);
        return if s > 0 {
            format!("{m}m{s:02}s")
        } else {
            format!("{m}m")
        };
    }
    let (h, m) = (s / 3600, s / 60 % 60);
    if m > 0 {
        format!("{h}h{m:02}m")
    } else {
        format!("{h}h")
    }
}

/// The card's loop warning, or None when the job is not looping.
pub fn warning_line(snap: &Snapshot, now: f64) -> Option<String> {
    let found = snap.loop_info.as_ref()?;
    let left = found.since + found.limit_s - now;
    let (what, sample, count, left) = (
        found.condition.loop_what(),
        &found.sample,
        found.count,
        dur(left),
    );
    Some(crate::t!(
        th: format!("⚠️ {what}วนซ้ำ: «{sample}» ×{count} — หยุดใน {left} ถ้ายังวน"),
        en: format!("⚠️ {what}loop: «{sample}» ×{count} — stops in {left} if it keeps looping"),
    ))
}

/// The channel notice after a trip (a normal message, never ephemeral).
pub fn trip_notice(backend: &str, trip: &Trip) -> String {
    let (held, limit) = (dur(trip.held_s), dur(trip.limit_s));
    let what = match (trip.condition, &trip.finding) {
        (Condition::MaxTotal, _) => {
            crate::t!(th: format!("รันครบเพดาน {limit}"), en: format!("hit the total cap {limit}"))
        }
        (Condition::Tool, _) => {
            let tool = py_none(&trip.tool);
            crate::t!(
                th: format!("รอ tool `{tool}` มา {held} (เกณฑ์ {limit})"),
                en: format!("waited on tool `{tool}` for {held} (limit {limit})"),
            )
        }
        (condition, Some(found)) => {
            let (what, sample, count) = (condition.loop_what(), &found.sample, found.count);
            crate::t!(
                th: format!("{what}วนซ้ำ «{sample}» ×{count} นาน {held} (เกณฑ์ {limit})"),
                en: format!("{what}loop «{sample}» ×{count} for {held} (limit {limit})"),
            )
        }
        _ => crate::t!(
            th: format!("ไม่มี progress มา {held} (เกณฑ์ {limit})"),
            en: format!("no progress for {held} (limit {limit})"),
        ),
    };
    crate::t!(
        th: format!("⏹️ หยุด {backend}: {what} — ส่งผลลัพธ์เท่าที่ได้แล้ว · session เดิมยังอยู่ พิมพ์ต่อได้"),
        en: format!(
            "⏹️ Stopped {backend}: {what} — partial result sent · the session is kept, keep typing"
        ),
    )
}

/// The same trip in English: the log line and the self-repair packet.
pub fn trip_reason(backend: &str, trip: &Trip) -> String {
    let (held, limit) = (dur(trip.held_s), dur(trip.limit_s));
    let tail = " — killed by the progress watchdog";
    match (trip.condition, &trip.finding) {
        (Condition::MaxTotal, _) => format!("{backend} reached the total cap ({limit}){tail}"),
        (Condition::Tool, _) => format!(
            "{backend} waited on tool {} for {held} (limit {limit}){tail}",
            py_none(&trip.tool)
        ),
        (condition, Some(found)) => {
            let stream = if condition == Condition::RepeatThink {
                "thinking"
            } else {
                "answer"
            };
            format!(
                "{backend} {stream} looped ({} ×{}) for {held} (limit {limit}): {}{tail}",
                found.kind.as_str(),
                found.count,
                found.sample
            )
        }
        _ => format!("No progress from {backend} for {held} (limit {limit}){tail}"),
    }
}

/// Text of an optional name: `None` when missing.
fn py_none(name: &Option<String>) -> &str {
    name.as_deref().unwrap_or("None")
}
