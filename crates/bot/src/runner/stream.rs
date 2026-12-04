//! Reading a CLI's stdout file while it runs: the incremental follower, the finish-event
//! detector, the degenerate-stream check.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Top-level `type` values that end a CLI turn.
pub const FINISH_EVENT_TYPES: [&str; 2] = ["result", "run_result"];
/// Bytes of stdout tail the degenerate check reads.
pub const DEGENERATE_TAIL_BYTES: u64 = 20_000;
/// Shortest stripped text the degenerate check judges.
pub const DEGENERATE_MIN_LEN: usize = 15;
/// Top-char share that makes text degenerate.
pub const DEGENERATE_DOMINANCE: f64 = 0.85;

/// Watches the NDJSON stream for the CLI's own finish event. Only a whole line that parses as a
/// JSON object with top-level `type` in [`FINISH_EVENT_TYPES`] (or `event == "result"`) counts,
/// so a finish event quoted inside the reply text never fires; a line split across polls waits
/// for its newline. A later `system`/`init` event un-sees it: Claude CLI resuming a session with
/// a stopped background task emits a `result` (num_turns 0) before the real turn's `init`.
/// It also keeps the size of the last `system`/`background_tasks_changed` task set: the CLI
/// stays alive after its `result` while sub agents and `run_in_background` shells run.
#[derive(Debug, Default)]
pub struct FinishDetector {
    buf: String,
    seen: bool,
    background: usize,
}

impl FinishDetector {
    /// Feed the next stdout chunk.
    pub fn feed(&mut self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        self.buf.push_str(chunk);
        let Some(cut) = self.buf.rfind('\n') else {
            return;
        };
        let rest = self.buf.split_off(cut + 1);
        let done = std::mem::replace(&mut self.buf, rest);
        for line in done.split('\n') {
            match line_kind(line) {
                Some(LineKind::Finish) => self.seen = true,
                Some(LineKind::Init) => self.seen = false,
                Some(LineKind::Background(n)) => self.background = n,
                None => {}
            }
        }
    }

    /// Whether a finish event was seen.
    pub fn seen(&self) -> bool {
        self.seen
    }

    /// Background tasks the CLI reported running in its last `background_tasks_changed`.
    pub fn background(&self) -> usize {
        self.background
    }
}

enum LineKind {
    Finish,
    Init,
    Background(usize),
}

fn line_kind(line: &str) -> Option<LineKind> {
    let line = line.trim();
    if !line.starts_with('{') {
        return None;
    }
    let Ok(serde_json::Value::Object(obj)) = serde_json::from_str::<serde_json::Value>(line) else {
        return None;
    };
    let field = |k: &str| obj.get(k).and_then(|v| v.as_str());
    if field("type").is_some_and(|t| FINISH_EVENT_TYPES.contains(&t))
        || field("event") == Some("result")
    {
        Some(LineKind::Finish)
    } else if field("type") == Some("system") && field("subtype") == Some("init") {
        Some(LineKind::Init)
    } else if field("type") == Some("system")
        && field("subtype") == Some("background_tasks_changed")
    {
        let tasks = obj.get("tasks").and_then(|v| v.as_array());
        Some(LineKind::Background(tasks.map_or(0, Vec::len)))
    } else {
        None
    }
}

/// Incremental reader of a file another process is writing: each [`Self::read`] returns the
/// bytes appended since the last call as text, holding back an incomplete UTF-8 tail.
pub(crate) struct Follower {
    path: PathBuf,
    file: Option<File>,
    pending: Vec<u8>,
}

impl Follower {
    pub(crate) fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            file: None,
            pending: Vec::new(),
        }
    }

    /// New text since the last call; "" when nothing new or the file is unreadable.
    pub(crate) fn read(&mut self) -> String {
        if self.file.is_none() {
            // silent-ok: file not created yet is normal before the first output, retried on the next read
            self.file = File::open(&self.path).ok();
        }
        let Some(file) = self.file.as_mut() else {
            return String::new();
        };
        if file.read_to_end(&mut self.pending).is_err() {
            return String::new();
        }
        decode_utf8_prefix(&mut self.pending)
    }
}

/// Drain the decodable prefix of `pending` as text (invalid bytes become U+FFFD); an incomplete
/// trailing sequence stays in `pending` for the next read.
pub(crate) fn decode_utf8_prefix(pending: &mut Vec<u8>) -> String {
    let mut out = String::new();
    let mut start = 0;
    while start < pending.len() {
        match std::str::from_utf8(&pending[start..]) {
            Ok(s) => {
                out.push_str(s);
                start = pending.len();
            }
            Err(e) => {
                let valid = start + e.valid_up_to();
                out.push_str(&String::from_utf8_lossy(&pending[start..valid]));
                match e.error_len() {
                    Some(n) => {
                        out.push('\u{FFFD}');
                        start = valid + n;
                    }
                    None => {
                        start = valid;
                        break;
                    }
                }
            }
        }
    }
    pending.drain(..start);
    out
}

/// The last `limit` bytes of `path` as text, invalid UTF-8 dropped; "" when unreadable.
pub fn read_tail(path: &Path, limit: u64) -> String {
    let read = || -> std::io::Result<Vec<u8>> {
        let mut f = File::open(path)?;
        let size = f.seek(SeekFrom::End(0))?;
        f.seek(SeekFrom::Start(size.saturating_sub(limit)))?;
        let mut data = Vec::new();
        f.read_to_end(&mut data)?;
        Ok(data)
    };
    match read() {
        Ok(data) => String::from_utf8_lossy(&data).replace('\u{FFFD}', ""),
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, reason = "tail unreadable, empty text", "runner: read tail failed");
            String::new()
        }
    }
}

/// A job's captured stdout/stderr: invalid UTF-8 replaced, newlines normalised to `\n`;
/// "" when unreadable.
pub fn read_text_file(path: &Path) -> String {
    match std::fs::read(path) {
        Ok(data) => String::from_utf8_lossy(&data)
            .replace("\r\n", "\n")
            .replace('\r', "\n"),
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, reason = "output unreadable, empty text", "runner: read output failed");
            String::new()
        }
    }
}

/// A collapsed model repeating one char: stripped length >= [`DEGENERATE_MIN_LEN`] and the most
/// common char >= [`DEGENERATE_DOMINANCE`] of it.
pub fn looks_degenerate(text: &str) -> bool {
    let stripped: Vec<char> = text.trim().chars().collect();
    if stripped.len() < DEGENERATE_MIN_LEN {
        return false;
    }
    let mut counts = std::collections::HashMap::new();
    for c in &stripped {
        *counts.entry(*c).or_insert(0usize) += 1;
    }
    let top = counts.values().copied().max().unwrap_or(0);
    top as f64 / stripped.len() as f64 >= DEGENERATE_DOMINANCE
}

/// [`looks_degenerate`] over the `reasoning_chunk.chunk` / `text.text` payloads in the last
/// [`DEGENERATE_TAIL_BYTES`] of the stdout file.
pub fn stdout_tail_is_degenerate(path: &Path) -> bool {
    let mut joined = String::new();
    for line in read_tail(path, DEGENERATE_TAIL_BYTES).lines() {
        let Ok(serde_json::Value::Object(ev)) = serde_json::from_str(line.trim()) else {
            continue;
        };
        let key = match ev.get("type").and_then(|t| t.as_str()) {
            Some("reasoning_chunk") => "chunk",
            Some("text") => "text",
            _ => continue,
        };
        match ev.get(key) {
            Some(serde_json::Value::String(s)) => joined.push_str(s),
            Some(other) => joined.push_str(&other.to_string()),
            None => {}
        }
    }
    looks_degenerate(&joined)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_decode_holds_back_a_split_char() {
        let bytes = "aก".as_bytes();
        let mut pending = bytes[..2].to_vec();
        assert_eq!(decode_utf8_prefix(&mut pending), "a");
        assert_eq!(pending.len(), 1);
        pending.extend_from_slice(&bytes[2..]);
        assert_eq!(decode_utf8_prefix(&mut pending), "ก");
        assert!(pending.is_empty());
    }

    #[test]
    fn runner_decode_replaces_an_invalid_byte_mid_stream() {
        let mut pending = b"a\xffb".to_vec();
        assert_eq!(decode_utf8_prefix(&mut pending), "a\u{FFFD}b");
        assert!(pending.is_empty());
    }
}
