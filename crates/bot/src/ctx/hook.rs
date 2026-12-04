//! `saengharness hook ctx`: claude's PreToolUse hook. A noisy Bash command (tests, builds,
//! installs, recursive listings) is rewritten to `"<exe>" ctx run --timeout N --b64 <cmd>` so
//! its output goes through the context sandbox. Fail-open: anything unexpected prints nothing
//! and exits 0, leaving the tool call untouched. Claude only (agy has no hook).

use std::sync::LazyLock;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE;
use regex::Regex;
use serde_json::{Value, json};

/// Seconds `ctx run` gives up before claude's own Bash timeout fires.
pub const TIMEOUT_MARGIN_S: i64 = 5;
/// Claude's Bash timeout when the call names none.
pub const DEFAULT_TIMEOUT_MS: i64 = 120_000;

const PREFIX: &str = r"(?:^|[;&|(]\s*|\bthen\s+|\bdo\s+)";

static NOISY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?x){PREFIX}(?:
            (?:python3?\s+-m\s+)?pytest\b
          | (?:npm|pnpm|yarn|bun)\s+(?:test|install|ci|add|i\b|run\s+(?:test|build|lint|check|typecheck)|build|lint)\b
          | (?:npx\s+)?(?:jest|vitest|tsc|eslint|playwright\s+test)\b
          | cargo\s+(?:build|test|check|clippy)\b
          | go\s+(?:test|build|vet)\b
          | (?:mvn|mvnw|\./mvnw|gradle|gradlew|\./gradlew)\b
          | dotnet\s+(?:build|test|restore)\b
          | make\b
          | (?:ruff|mypy|pylint|flake8)\b
          | pip3?\s+install\b
          | find\s
          | grep\s+(?:-\w*[rR]\w*)\b
          | ls\s+-\w*R
          | tree\b
        )"
    ))
    .unwrap()
});

// `git\s+log\b` not followed by a count bound: the regex crate has no lookaround, so the
// "bounded by a count" check runs by hand on the rest of the line after each match.
static GIT_LOG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"{PREFIX}git\s+log\b")).unwrap());
static GIT_LOG_BOUNDED_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s-n\s*\d|\s-\d+\b|--max-count").unwrap());

static BOUNDED_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\|\s*(?:head|tail|wc|less|more)\b").unwrap());

fn unbounded_git_log(command: &str) -> bool {
    GIT_LOG_RE.find_iter(command).any(|m| {
        let rest = &command[m.end()..];
        let line = rest.split('\n').next().unwrap_or("");
        !GIT_LOG_BOUNDED_RE.is_match(line)
    })
}

/// True when `command`'s output is worth sandboxing; a pipe into head/tail/wc/less/more is
/// already bounded.
pub fn is_noisy(command: &str) -> bool {
    let trimmed = command.trim();
    (NOISY_RE.is_match(trimmed) || unbounded_git_log(trimmed)) && !BOUNDED_RE.is_match(command)
}

/// Claude's Bash `timeout` (ms) as an integer: missing/null/0 is the default; a non-numeric
/// value is `None` (the hook then swallows it).
fn timeout_ms(value: Option<&Value>) -> Option<i64> {
    let ms = match value {
        None | Some(Value::Null) => 0,
        Some(Value::Bool(b)) => i64::from(*b),
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64))?,
        Some(Value::String(s)) if s.is_empty() => 0,
        Some(Value::String(s)) => s.trim().parse().ok()?, // silent-ok: unparsable timeout text yields None, the caller documents it
        Some(_) => return None,
    };
    Some(if ms == 0 { DEFAULT_TIMEOUT_MS } else { ms })
}

/// The hook's JSON answer for one PreToolUse payload, or `None` to leave the call alone.
/// `exe` is the saengharness executable the rewrite runs (`SAENGHARNESS_CTX_EXE`, else this exe).
pub fn decide(payload: &Value, exe: &str) -> Option<Value> {
    if payload.get("tool_name")?.as_str()? != "Bash" {
        return None;
    }
    let input = payload.get("tool_input")?.as_object()?;
    let command = input.get("command")?.as_str()?;
    let background = input.get("run_in_background").is_some_and(truthy);
    if background || command.contains("ctx run") || !is_noisy(command) {
        return None;
    }
    let ctx_timeout =
        (timeout_ms(input.get("timeout"))?.div_euclid(1000) - TIMEOUT_MARGIN_S).max(10);
    let b64 = URL_SAFE.encode(command.as_bytes());
    let exe = exe.replace('\\', "/");
    let mut updated = input.clone();
    updated.insert(
        "command".into(),
        Value::String(format!(
            "\"{exe}\" ctx run --timeout {ctx_timeout} --b64 {b64}"
        )),
    );
    Some(json!({
        "hookSpecificOutput": { "hookEventName": "PreToolUse", "updatedInput": updated }
    }))
}

/// Whether a JSON value is non-empty: false for null, false, 0, "", `[]` and `{}`.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// What the hook process prints for raw stdin: the JSON answer, or `""` (also for garbage).
pub fn respond(stdin: &str, exe: &str) -> String {
    let payload = match serde_json::from_str::<Value>(stdin) {
        Ok(payload) => payload,
        Err(e) => {
            tracing::warn!(len = stdin.len(), error = %e, outcome = "ignored", "hook: ctx payload unparsable");
            return String::new();
        }
    };
    let tool = payload
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or("");
    match decide(&payload, exe) {
        Some(v) => {
            tracing::info!(tool, outcome = "rewritten", "hook: ctx payload handled");
            v.to_string()
        }
        None => {
            tracing::info!(
                tool,
                outcome = "ignored",
                reason = "not a noisy foreground Bash call",
                "hook: ctx payload handled"
            );
            String::new()
        }
    }
}
