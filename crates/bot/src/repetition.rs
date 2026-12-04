//! Answer/tool and thinking loop detection for the watchdog (M3).
//!
//! Pure detectors: [`crate::watch`] owns the clocks, limits and kill. Three shapes:
//! - tool: the same [`tool_signature`] [`TOOL_REPEAT`] times in a row at the end of `tools`,
//!   the run breaking where two adjacent calls are >= [`TOOL_WAIT_GAP_SECS`] apart
//!   (a blocking `task_output` wait, not a loop);
//! - line: one line of at least [`LINE_MIN_CHARS`] seen [`LINE_REPEAT`] times and filling
//!   [`LINE_DOMINANCE`] of the last [`LINE_WINDOW`] lines (alternating output passes);
//! - period: the text ends in one block of [`PERIOD_MIN`]..=[`PERIOD_MAX`] chars repeated
//!   [`PERIOD_REPEAT`] times (loops without newlines, paragraphs).
//!
//! Digits are not normalized: "test 17/200" and "test 18/200" differ. Lengths count chars
//! (Unicode code points), not bytes.

use std::collections::HashMap;

use serde_json::Value;

pub const TAIL_CHARS: usize = 20_000;
pub const TOOL_REPEAT: usize = 6;
pub const LINE_MIN_CHARS: usize = 40;
pub const LINE_REPEAT: usize = 8;
pub const LINE_WINDOW: usize = 40;
pub const LINE_DOMINANCE: f64 = 0.6;
pub const PERIOD_MIN: usize = 20;
pub const PERIOD_MAX: usize = 2_000;
pub const PERIOD_REPEAT: usize = 4;
pub const PERIOD_TAIL: usize = 8_000;
pub const SAMPLE_CHARS: usize = 120;

/// Two otherwise identical calls this many seconds apart are a documented blocking wait
/// (e.g. `task_output` with `wait_seconds` 600), not a loop: a degenerate loop repeats
/// within seconds. Ceiling — spacing below it stays a loop.
pub const TOOL_WAIT_GAP_SECS: f64 = 60.0;

/// Keys that differ between two otherwise identical tool calls.
const VOLATILE_KEYS: [&str; 7] = [
    "id",
    "uuid",
    "timestamp",
    "session_id",
    "tool_use_id",
    "call_id",
    "request_id",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopKind {
    Tool,
    Line,
    Period,
}

impl LoopKind {
    /// The kind's log name: `tool` / `line` / `period` (log lines, self-repair packet).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tool => "tool",
            Self::Line => "line",
            Self::Period => "period",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub kind: LoopKind,
    pub sample: String,
    pub count: usize,
}

/// What makes two tool calls "the same": `(name, input JSON)`.
pub type ToolSig = (String, String);

/// Name (`tool` when missing or empty) + input with volatile keys dropped at any depth, as
/// JSON text with sorted keys and non-ASCII kept as is.
pub fn tool_signature(name: Option<&str>, args: &Value) -> ToolSig {
    let name = name.filter(|n| !n.is_empty()).unwrap_or("tool");
    let mut body = String::new();
    py_dumps(args, &mut body);
    (name.to_string(), body)
}

/// The loop a stream ends in. `text` = the stream's joined text, `tools` = its tool
/// signatures in call order, each with the epoch seconds of its start.
pub fn find_loop(text: &str, tools: &[(ToolSig, f64)]) -> Option<Finding> {
    if let Some(hit) = tool_loop(tools) {
        return Some(hit);
    }
    let text = tail_chars(text, TAIL_CHARS);
    if text.chars().count() < PERIOD_MIN * PERIOD_REPEAT {
        return None;
    }
    line_loop(text).or_else(|| period_loop(text))
}

/// The last `n` chars of `s`.
pub use common::text::clip_tail as tail_chars;

/// Split into lines, line breaks dropped.
pub(crate) fn splitlines(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let breaks = matches!(
            c,
            '\n' | '\r'
                | '\x0b'
                | '\x0c'
                | '\x1c'
                | '\x1d'
                | '\x1e'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if !breaks {
            continue;
        }
        out.push(&s[start..at]);
        start = at + c.len_utf8();
        if c == '\r' && chars.peek().is_some_and(|&(_, next)| next == '\n') {
            chars.next();
            start += 1;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

fn sample(text: &str) -> String {
    let joined = splitlines(text.trim())
        .into_iter()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ⏎ ");
    if joined.chars().count() <= SAMPLE_CHARS {
        return joined;
    }
    let mut cut: String = joined.chars().take(SAMPLE_CHARS - 1).collect();
    cut.push('…');
    cut
}

fn tool_loop(tools: &[(ToolSig, f64)]) -> Option<Finding> {
    let (last, _) = tools.last()?;
    // Walk back over the consecutive identical run; a >= 60 s gap between two adjacent
    // identical calls breaks it (blocking task_output waits spaced minutes apart).
    let mut run = 0usize;
    for i in (0..tools.len()).rev() {
        if tools[i].0 != *last {
            break;
        }
        if run > 0 && tools[i + 1].1 - tools[i].1 >= TOOL_WAIT_GAP_SECS {
            break;
        }
        run += 1;
    }
    (run >= TOOL_REPEAT).then(|| Finding {
        kind: LoopKind::Tool,
        sample: sample(&format!("{} {}", last.0, last.1)),
        count: run,
    })
}

fn line_loop(text: &str) -> Option<Finding> {
    let lines: Vec<&str> = splitlines(text)
        .into_iter()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let recent = &lines[lines.len().saturating_sub(LINE_WINDOW)..];
    // Counter.most_common(1): highest count, ties to the first seen.
    let mut counts: HashMap<&str, (usize, usize)> = HashMap::new();
    for (order, line) in recent.iter().enumerate() {
        if line.chars().count() >= LINE_MIN_CHARS {
            counts.entry(line).or_insert((0, order)).0 += 1;
        }
    }
    let (line, (seen, _)) = counts
        .into_iter()
        .max_by(|a, b| a.1.0.cmp(&b.1.0).then(b.1.1.cmp(&a.1.1)))?;
    if seen < LINE_REPEAT || (seen as f64) / (recent.len() as f64) < LINE_DOMINANCE {
        return None;
    }
    Some(Finding {
        kind: LoopKind::Line,
        sample: sample(line),
        count: lines.iter().filter(|l| **l == line).count(),
    })
}

fn period_loop(text: &str) -> Option<Finding> {
    let s: Vec<char> = tail_chars(text.trim_end(), PERIOD_TAIL).chars().collect();
    let n = s.len();
    for p in PERIOD_MIN..=PERIOD_MAX.min(n / PERIOD_REPEAT) {
        let block = &s[n - p..];
        if (1..PERIOD_REPEAT).any(|k| &s[n - (k + 1) * p..n - k * p] != block) {
            continue;
        }
        let block_text: String = block.iter().collect();
        let distinct: std::collections::HashSet<&str> = splitlines(&block_text)
            .into_iter()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        let symbols: std::collections::HashSet<&char> = block.iter().collect();
        // One-line blocks are line_loop's call; two lines toggling is a spinner; a bar of
        // 1-4 symbols is a separator or progress bar.
        if (block.contains(&'\n') && distinct.len() < 3) || symbols.len() < 5 {
            continue;
        }
        let mut count = PERIOD_REPEAT;
        while n >= (count + 1) * p && &s[n - (count + 1) * p..n - count * p] == block {
            count += 1;
        }
        return Some(Finding {
            kind: LoopKind::Period,
            sample: sample(&block_text),
            count,
        });
    }
    None
}

/// JSON text with sorted keys and non-ASCII kept as is, volatile keys dropped.
fn py_dumps(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map
                .keys()
                .filter(|k| !VOLATILE_KEYS.contains(&k.as_str()))
                .collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push_str(": ");
                py_dumps(&map[key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                py_dumps(item, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_chars_counts_chars() {
        assert_eq!(tail_chars("abcไทย", 2), "ทย");
        assert_eq!(tail_chars("ab", 5), "ab");
        assert_eq!(tail_chars("ab", 0), "");
    }

    #[test]
    fn splitlines_splits_on_every_line_boundary() {
        assert_eq!(splitlines("a\r\nb\rc\n\nd\n"), vec!["a", "b", "c", "", "d"]);
        assert_eq!(splitlines(""), Vec::<&str>::new());
    }
}
