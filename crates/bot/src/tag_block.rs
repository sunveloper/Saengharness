//! The tag-block scanner both reply markers share (ROADMAP §5.4): the follow-up chips
//! (`claude::stream::strip_and_extract_followups`) and the LLM feedback block
//! (`llm_feedback::parts`). One tag rule (any tag whose name holds a word, any case, open and
//! close names may differ), one block scan (any close closes the innermost open tag; only the
//! outermost pair is a block), one code-span mask (a tag the reply only quotes is text), one span
//! cut and one "a JSON value runs to the end" check. What each caller does with strays, unclosed
//! tags and bodies stays its own rule. Doc: docs/llm-feedback.md#parser.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

/// Any open or close tag whose name holds `word`, any case. Group 1 = `/` on a close tag, group 2
/// = the name. Whitespace after `<` or `</` and attributes (`\s[^>]*`) before `>` are part of the
/// tag (`< name >`, `<name type="json">`, `</ name>`).
pub fn tag(word: &str) -> Regex {
    Regex::new(&format!(
        r"(?i)<\s*(/?)\s*([a-z0-9_\-]*{}[a-z0-9_\-]*)(?:\s[^>]*)?>",
        regex::escape(word)
    ))
    // A `regex::escape`d word inside a fixed pattern always compiles.
    .unwrap()
}

/// One outermost `<…word…>…</…word…>` span: the whole match and its body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    pub start: usize,
    pub end: usize,
    pub body: (usize, usize),
}

/// What [`extract`] found: the blocks, the close tags nothing was open for, and the starts of the
/// open tags no close tag matched.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tags {
    pub blocks: Vec<Block>,
    pub strays: Vec<(usize, usize)>,
    pub unclosed: Vec<usize>,
}

/// Every outermost block of `tag` in `text`. Any close tag closes the innermost open one, so a
/// mismatched pair (`<suggest_followups> … </followups>`) is one block and nested wrapper tags
/// stay inside the outer block's body.
pub fn extract(tag: &Regex, text: &str) -> Tags {
    let mut tags = Tags::default();
    let mut open: Vec<(usize, usize)> = Vec::new();
    for capture in tag.captures_iter(text) {
        // A `captures_iter` match always fills group 0.
        let whole = capture.get(0).unwrap();
        if capture.get(1).is_some_and(|g| g.as_str() == "/") {
            match open.pop() {
                Some((start, body_start)) if open.is_empty() => tags.blocks.push(Block {
                    start,
                    end: whole.end(),
                    body: (body_start, whole.start()),
                }),
                Some(_) => {}
                None => tags.strays.push((whole.start(), whole.end())),
            }
        } else {
            open.push((whole.start(), whole.end()));
        }
    }
    tags.unclosed = open.iter().map(|&(start, _)| start).collect();
    tags
}

/// Code the model quotes: a fenced block, or an inline span on one line.
pub static CODE_SPAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)```[^\n]*\n.*?```|`[^`\n]+`").unwrap());
const MASK_OPEN: char = '\u{E000}';
const MASK_CLOSE: char = '\u{E001}';
static MASK: LazyLock<Regex> = LazyLock::new(|| Regex::new("\u{E000}(\\d+)\u{E001}").unwrap());

/// `text` with every code span replaced by a private-use placeholder, except a fenced block that
/// holds `keep` (the bare marker form may come fenced). [`Masked::unmask`] puts them back.
pub struct Masked {
    pub text: String,
    pub spans: Vec<String>,
}

impl Masked {
    pub fn new(text: &str, keep: &str) -> Self {
        Self::keeping(text, &[keep])
    }

    /// [`Masked::new`] leaving a fenced block unmasked when it holds any of `keeps`.
    pub fn keeping(text: &str, keeps: &[&str]) -> Self {
        let mut spans = Vec::new();
        let masked = CODE_SPAN.replace_all(text, |captures: &regex::Captures| {
            let code = &captures[0];
            if code.starts_with("```") && keeps.iter().any(|k| code.contains(k)) {
                return code.to_string();
            }
            spans.push(code.to_string());
            format!("{MASK_OPEN}{}{MASK_CLOSE}", spans.len() - 1)
        });
        Self {
            text: masked.into_owned(),
            spans,
        }
    }

    /// `s` with this mask's placeholders restored; one the model typed itself stays as written.
    pub fn unmask(&self, s: &str) -> String {
        MASK.replace_all(s, |captures: &regex::Captures| {
            captures[1]
                .parse::<usize>()
                .ok()
                .and_then(|index| self.spans.get(index))
                .cloned()
                // silent-ok: a mask index the model typed itself stays as written
                .unwrap_or_else(|| captures[0].to_string())
        })
        .into_owned()
    }
}

/// `text` without the `(start, end)` spans (sorted here; they must not overlap).
pub fn cut(text: &str, mut spans: Vec<(usize, usize)>) -> String {
    spans.sort_unstable();
    let mut kept = String::with_capacity(text.len());
    let mut last = 0;
    for (start, end) in spans {
        kept.push_str(&text[last..start]);
        last = end;
    }
    kept.push_str(&text[last..]);
    kept
}

/// The JSON value `slice` starts with, when only whitespace or a closing fence follows it.
pub fn json_to_end(slice: &str) -> Option<Value> {
    json_to_end_closing(slice, None)
}

/// [`json_to_end`] that also lets a run of close tags (`</…>` matched by `closing`, group 1 =
/// `/`) and fences follow the value.
pub fn json_to_end_closing(slice: &str, closing: Option<&Regex>) -> Option<Value> {
    let mut stream = serde_json::Deserializer::from_str(slice).into_iter::<Value>();
    let Some(Ok(value)) = stream.next() else {
        return None;
    };
    let mut rest = slice[stream.byte_offset()..].trim_start();
    loop {
        if let Some(after) = rest.strip_prefix("```") {
            rest = after.trim_start();
            continue;
        }
        let close = closing.and_then(|re| re.captures(rest)).filter(|c| {
            c.get(0).is_some_and(|m| m.start() == 0) && c.get(1).is_some_and(|g| g.as_str() == "/")
        });
        match close {
            Some(c) => rest = rest[c[0].len()..].trim_start(),
            None => break,
        }
    }
    rest.is_empty().then_some(value)
}
