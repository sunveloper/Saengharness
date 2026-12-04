//! agy stall watch. After a model error (503) agy
//! retries on its own; the retry's reply lands in the transcript but is never streamed as a
//! `result` event and agy never exits. The runner calls `observe` on each progress tick and
//! acts on the verdict: `Deliver` = kill agy, use the text; `Retry` = kill agy, retry one
//! effort lower (`agy::after_run`).
use super::stream::{objects, read_transcript, transcript_path};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// An error was seen this turn, a final reply (content, no tool calls) followed, and
    /// nothing moved for `deliver_after_s`.
    Deliver(String),
    /// The turn is still erroring: `max_errors` errors, or the streak lasted `give_up_after_s`.
    Retry(String),
}

#[derive(Debug, Clone)]
pub struct StallWatch {
    pub deliver_after_s: f64,
    pub give_up_after_s: f64,
    pub max_errors: usize,
    pub brain_dir: PathBuf,
    conversation_id: Option<String>,
    last_state: Option<(usize, usize)>,
    quiet_since: f64,
    streak_since: Option<f64>,
}

/// `~/.gemini/antigravity-cli/brain`.
pub fn default_brain_dir(home: &Path) -> PathBuf {
    home.join(".gemini").join("antigravity-cli").join("brain")
}

fn kind(e: &Value) -> &str {
    e.get("type").and_then(Value::as_str).unwrap_or("")
}

fn truthy_str(e: &Value, k: &str) -> Option<String> {
    match e.get(k)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Null | Value::String(_) | Value::Bool(false) => None,
        other => Some(other.to_string()),
    }
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        Some(_) => true,
    }
}

impl StallWatch {
    /// Defaults 15 s / 90 s / 3 errors.
    pub fn new(brain_dir: &Path) -> Self {
        Self {
            deliver_after_s: 15.0,
            give_up_after_s: 90.0,
            max_errors: 3,
            brain_dir: brain_dir.to_path_buf(),
            conversation_id: None,
            last_state: None,
            quiet_since: 0.0,
            streak_since: None,
        }
    }

    /// One tick: `stdout` so far, `now` in seconds on a monotonic clock.
    pub fn observe(&mut self, stdout: &str, now: f64) -> Option<Verdict> {
        let mut has_result = false;
        for e in objects(stdout) {
            match e.get("event").and_then(Value::as_str) {
                Some("result") => has_result = true,
                Some("init") if self.conversation_id.is_none() => {
                    self.conversation_id = truthy_str(&Value::Object(e), "conversation_id");
                }
                _ => {}
            }
        }
        if has_result {
            return None;
        }
        let conv = self.conversation_id.as_deref()?;
        let entries = read_transcript(&transcript_path(&self.brain_dir, conv));
        self.observe_entries(stdout.len(), &entries, now)
    }

    /// Pure decision over the transcript `entries`; `stdout_len` counts as progress.
    pub fn observe_entries(
        &mut self,
        stdout_len: usize,
        entries: &[Value],
        now: f64,
    ) -> Option<Verdict> {
        let start = entries
            .iter()
            .rposition(|e| kind(e) == "USER_INPUT")
            .map_or(0, |i| i + 1);
        let turn = &entries[start..];
        let state = (stdout_len, turn.len());
        if self.last_state != Some(state) {
            self.last_state = Some(state);
            self.quiet_since = now;
        }
        let errors = turn.iter().filter(|e| kind(e) == "ERROR_MESSAGE").count();
        if errors == 0 {
            return None;
        }
        let last = turn.last()?;
        if kind(last) == "ERROR_MESSAGE" {
            let since = *self.streak_since.get_or_insert(now);
            if errors >= self.max_errors || now - since >= self.give_up_after_s {
                let text = truthy_str(last, "error")
                    .or_else(|| truthy_str(last, "content"))
                    .unwrap_or_else(|| "unknown error".into());
                return Some(Verdict::Retry(text));
            }
            return None;
        }
        self.streak_since = None;
        if kind(last) == "PLANNER_RESPONSE"
            && truthy(last.get("content"))
            && !truthy(last.get("tool_calls"))
            && now - self.quiet_since >= self.deliver_after_s
        {
            return truthy_str(last, "content").map(Verdict::Deliver);
        }
        None
    }
}
