// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! `<think>…</think>` routing for streamed `content`.
//!
//! Some providers (llama.cpp chat templates, Qwen, older DeepSeek) stream reasoning inline in
//! `content`. [`ThinkTagStream`] routes it to reasoning, holding back tags split across chunks.
//! Budgets are UTF-16 code units, as in JavaScript `String.length`.

const OPEN: &str = "<think>";
const CLOSE: &str = "</think>";
/// Armed implicit open: held head text released as plain text past this many units.
const IMPLICIT_OPEN_BUDGET_CHARS: usize = 4000;
/// A `<think>` after answer text is prose (not a block) once this many units pass unclosed.
const MID_PROSE_THINK_BUDGET_CHARS: usize = 1000;

/// One routed piece of streamed content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    Text(String),
    Reasoning(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Block {
    /// `<think>` opened before any answer text.
    Head,
    /// `<think>` opened after answer text: maybe prose that mentions the tag.
    MidProse,
}

/// Incremental splitter; feed every `content` delta through [`ThinkTagStream::push`].
#[derive(Debug, Default)]
pub struct ThinkTagStream {
    partial: String,
    held: String,
    implicit_open: bool,
    in_think_block: bool,
    explicit_block: Option<Block>,
    head_thought: String,
    mid_prose: String,
    saw_text: bool,
}

impl ThinkTagStream {
    /// `implicit_open`: the history shows the template already opened `<think>` (see
    /// [`history_leaks_think_tags`]), so head text is held as reasoning until `</think>`.
    pub fn new(implicit_open: bool) -> Self {
        Self {
            implicit_open,
            in_think_block: implicit_open,
            ..Self::default()
        }
    }

    /// Routes one `content` delta.
    pub fn push(&mut self, chunk: &str) -> Vec<Segment> {
        let mut out = Vec::new();
        if chunk.is_empty() {
            return out;
        }
        let mut buffer = std::mem::take(&mut self.partial);
        buffer.push_str(chunk);
        let mut rest = buffer.as_str();
        while !rest.is_empty() {
            if self.in_think_block {
                let Some(close) = rest.find(CLOSE) else { break };
                let inside = &rest[..close];
                rest = &rest[close + CLOSE.len()..];
                if self.explicit_block == Some(Block::MidProse) {
                    let held = format!("{}{inside}", std::mem::take(&mut self.mid_prose))
                        .replace(OPEN, "");
                    emit(&mut out, Segment::Reasoning(held));
                } else {
                    self.add_reasoning(&mut out, inside);
                }
                self.in_think_block = false;
                self.explicit_block = None;
                self.head_thought.clear();
                self.confirm_implicit_open(&mut out);
                continue;
            }
            let open = rest.find(OPEN);
            let close = rest.find(CLOSE);
            match (open, close) {
                (None, None) => break,
                (Some(open), close) if close.is_none_or(|close| open < close) => {
                    self.add_text(&mut out, &rest[..open]);
                    rest = &rest[open + OPEN.len()..];
                    self.in_think_block = true;
                    self.explicit_block = Some(if self.saw_text {
                        Block::MidProse
                    } else {
                        Block::Head
                    });
                }
                (_, Some(close)) => {
                    // Orphan close outside a block: drop the tag, keep the text.
                    self.add_text(&mut out, &rest[..close]);
                    rest = &rest[close + CLOSE.len()..];
                }
                (Some(_), None) => break,
            }
        }
        let hold = partial_tag_suffix_length(rest);
        let (body, tail) = rest.split_at(rest.len() - hold);
        self.partial = tail.to_string();
        if self.in_think_block {
            self.add_think_content(&mut out, body);
        } else {
            self.add_text(&mut out, body);
        }
        out
    }

    /// Native reasoning arrived, so content is never an implicit think block: release held text.
    pub fn disarm_implicit_open(&mut self) -> Vec<Segment> {
        let mut out = Vec::new();
        if self.implicit_open {
            self.abandon(&mut out);
        }
        out
    }

    /// End of step. `step_completed`: the step finished cleanly (no recovery, no tool call,
    /// finish reason known and not `length`); only then an unclosed head block becomes the answer.
    /// Idempotent.
    pub fn flush(&mut self, step_completed: bool) -> Vec<Segment> {
        let mut out = Vec::new();
        let trailing = std::mem::take(&mut self.partial);
        if !trailing.is_empty() {
            if self.in_think_block {
                self.add_think_content(&mut out, &trailing);
            } else {
                self.add_text(&mut out, &trailing);
            }
        }
        if self.implicit_open {
            self.abandon(&mut out);
        }
        if self.explicit_block == Some(Block::MidProse) {
            self.release_mid_prose(&mut out);
        }
        if self.explicit_block == Some(Block::Head) && step_completed {
            let answer = std::mem::take(&mut self.head_thought);
            self.explicit_block = None;
            self.in_think_block = false;
            if !is_js_blank(&answer) {
                self.add_text(&mut out, &answer);
            }
        }
        out
    }

    fn add_think_content(&mut self, out: &mut Vec<Segment>, text: &str) {
        if self.explicit_block != Some(Block::MidProse) {
            self.add_reasoning(out, text);
            return;
        }
        self.mid_prose.push_str(text);
        if utf16_len(&self.mid_prose) >= MID_PROSE_THINK_BUDGET_CHARS {
            self.release_mid_prose(out);
        }
    }

    fn release_mid_prose(&mut self, out: &mut Vec<Segment>) {
        let held = std::mem::take(&mut self.mid_prose);
        self.explicit_block = None;
        self.in_think_block = false;
        self.add_text(out, &format!("{OPEN}{held}"));
    }

    fn confirm_implicit_open(&mut self, out: &mut Vec<Segment>) {
        if !self.implicit_open {
            return;
        }
        self.implicit_open = false;
        emit(out, Segment::Reasoning(std::mem::take(&mut self.held)));
    }

    fn abandon(&mut self, out: &mut Vec<Segment>) {
        self.implicit_open = false;
        self.in_think_block = false;
        let held = std::mem::take(&mut self.held);
        if !is_js_blank(&held) {
            self.saw_text = true;
        }
        emit(out, Segment::Text(held));
    }

    fn add_reasoning(&mut self, out: &mut Vec<Segment>, text: &str) {
        let cleaned = text.replace(OPEN, "");
        if cleaned.is_empty() {
            return;
        }
        if !self.implicit_open {
            if self.explicit_block == Some(Block::Head) {
                self.head_thought.push_str(&cleaned);
            }
            emit(out, Segment::Reasoning(cleaned));
            return;
        }
        self.held.push_str(&cleaned);
        if utf16_len(&self.held) >= IMPLICIT_OPEN_BUDGET_CHARS {
            self.abandon(out);
        }
    }

    fn add_text(&mut self, out: &mut Vec<Segment>, text: &str) {
        if text.is_empty() {
            return;
        }
        if !is_js_blank(text) {
            self.saw_text = true;
        }
        emit(out, Segment::Text(text.to_string()));
    }
}

/// Appends a non-empty segment, merging into the tail segment of the same kind.
fn emit(out: &mut Vec<Segment>, segment: Segment) {
    match (out.last_mut(), segment) {
        (_, Segment::Text(text) | Segment::Reasoning(text)) if text.is_empty() => {}
        (Some(Segment::Text(tail)), Segment::Text(text))
        | (Some(Segment::Reasoning(tail)), Segment::Reasoning(text)) => tail.push_str(&text),
        (_, segment) => out.push(segment),
    }
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// ECMAScript `WhiteSpace` + `LineTerminator` (what JS `trim()` and `\s` use): Unicode
/// `White_Space` minus U+0085, plus U+FEFF.
fn is_js_whitespace(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{85}') || ch == '\u{FEFF}'
}

/// JS `!/\S/.test(text)`.
fn is_js_blank(text: &str) -> bool {
    text.chars().all(is_js_whitespace)
}

/// Length of the longest suffix that could start `<think>` or `</think>`; held for the next chunk.
fn partial_tag_suffix_length(buffer: &str) -> usize {
    let bytes = buffer.as_bytes();
    let max = bytes.len().min(CLOSE.len() - 1);
    (1..=max)
        .rev()
        .find(|&len| {
            let suffix = &bytes[bytes.len() - len..];
            OPEN.as_bytes().starts_with(suffix) || CLOSE.as_bytes().starts_with(suffix)
        })
        .unwrap_or(0)
}

/// Drops `<think>…</think>` pairs, lazily, left to right (`/<think>[\s\S]*?<\/think>/g`).
fn remove_paired_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find(OPEN) {
        let after_open = &rest[open + OPEN.len()..];
        let Some(close) = after_open.find(CLOSE) else {
            break;
        };
        out.push_str(&rest[..open]);
        rest = &after_open[close + CLOSE.len()..];
    }
    out.push_str(rest);
    out
}

/// Text with `<think>` scaffolding removed: paired blocks, an unclosed block to the end, orphan
/// closes. No trim.
pub fn strip_think_scaffolding(text: &str) -> String {
    let mut stripped = remove_paired_blocks(text);
    if let Some(open) = stripped.find(OPEN) {
        stripped.truncate(open);
    }
    stripped.replace(CLOSE, "")
}

/// True when an earlier assistant answer leaked a bare `</think>` near its head: the chat
/// template opens `<think>` itself, so the next stream starts inside a think block.
/// Pass assistant answer text only (never user text or reasoning).
pub fn history_leaks_think_tags<'a>(assistant_texts: impl IntoIterator<Item = &'a str>) -> bool {
    assistant_texts.into_iter().any(|text| {
        if !text.contains(CLOSE) {
            return false;
        }
        let head = utf16_prefix(text, IMPLICIT_OPEN_BUDGET_CHARS + CLOSE.len());
        head.contains(CLOSE) && remove_paired_blocks(head).contains(CLOSE)
    })
}

/// Longest prefix of at most `units` UTF-16 code units, cut on a char boundary.
use crate::text::clip_utf16 as utf16_prefix;

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds the deltas one at a time, then flushes. Segments merge within one push, not across.
    fn run(deltas: &[&str], implicit_open: bool, step_completed: bool) -> Vec<Segment> {
        let mut stream = ThinkTagStream::new(implicit_open);
        let mut all = Vec::new();
        for delta in deltas {
            all.extend(stream.push(delta));
        }
        all.extend(stream.flush(step_completed));
        all
    }

    /// (text, reasoning) joined across all segments.
    fn joined(segments: &[Segment]) -> (String, String) {
        let (mut text, mut reasoning) = (String::new(), String::new());
        for segment in segments {
            match segment {
                Segment::Text(t) => text.push_str(t),
                Segment::Reasoning(r) => reasoning.push_str(r),
            }
        }
        (text, reasoning)
    }

    fn chars(text: &str) -> Vec<String> {
        text.chars().map(String::from).collect()
    }

    fn t(text: &str) -> Segment {
        Segment::Text(text.to_string())
    }

    fn r(text: &str) -> Segment {
        Segment::Reasoning(text.to_string())
    }

    // describe('ThinkTagStream — paired tags')

    #[test]
    fn routes_a_paired_block_to_reasoning() {
        assert_eq!(
            run(&["<think>plan it</think>Here is the answer."], false, true),
            vec![r("plan it"), t("Here is the answer.")]
        );
    }

    #[test]
    fn handles_tags_split_one_character_at_a_time() {
        let deltas = chars("before<think>thought</think>after");
        let refs: Vec<&str> = deltas.iter().map(String::as_str).collect();
        let segments = run(&refs, false, true);
        assert_eq!(joined(&segments), ("beforeafter".into(), "thought".into()));
    }

    #[test]
    fn holds_a_partial_close_tag_until_the_next_chunk() {
        let mut stream = ThinkTagStream::new(false);
        assert_eq!(stream.push("answer</thi"), vec![t("answer")]);
        assert_eq!(stream.push("nk>tail"), vec![t("tail")]);
    }

    #[test]
    fn passes_a_lone_angle_bracket_through_as_text() {
        assert_eq!(joined(&run(&["a < b"], false, true)).0, "a < b");
        assert_eq!(joined(&run(&["ends with <"], false, true)).0, "ends with <");
    }

    #[test]
    fn keeps_an_unclosed_block_as_reasoning_when_the_step_did_not_complete() {
        let segments = run(&["<think>truncated thou", "ght"], false, false);
        assert_eq!(
            joined(&segments),
            (String::new(), "truncated thought".into())
        );
    }

    // describe('ThinkTagStream — explicit <think> open')

    #[test]
    fn streams_head_reasoning_live_then_the_answer() {
        let mut stream = ThinkTagStream::new(false);
        assert_eq!(stream.push("<think>Let me look"), vec![r("Let me look")]);
        assert_eq!(
            stream.push(" at the file.</think>\n\nThe bug is"),
            vec![r(" at the file."), t("\n\nThe bug is")]
        );
        assert_eq!(stream.push(" on line 4."), vec![t(" on line 4.")]);
        assert_eq!(stream.flush(true), vec![]);
    }

    #[test]
    fn treats_whitespace_before_think_as_head() {
        let segments = run(&["\n\n<think>plan</think>answer"], false, true);
        assert_eq!(joined(&segments), ("\n\nanswer".into(), "plan".into()));
    }

    #[test]
    fn surfaces_an_unclosed_head_block_as_the_answer_when_the_step_completed() {
        let mut stream = ThinkTagStream::new(false);
        assert_eq!(stream.push("<think>"), vec![]);
        assert_eq!(
            stream.push("Here is the answer you asked for."),
            vec![r("Here is the answer you asked for.")]
        );
        assert_eq!(
            stream.flush(true),
            vec![t("Here is the answer you asked for.")]
        );
        assert_eq!(stream.flush(true), vec![]);
    }

    #[test]
    fn keeps_a_mid_answer_think_mention_as_text() {
        let deltas = [
            "Wrap the output in a ",
            "<think>",
            " tag, then write the summary. Here is the rest of my answer.",
        ];
        let segments = run(&deltas, false, true);
        assert_eq!(
            joined(&segments),
            (
                "Wrap the output in a <think> tag, then write the summary. Here is the rest of my answer."
                    .into(),
                String::new()
            )
        );
    }

    #[test]
    fn keeps_an_unclosed_mid_prose_think_as_text_even_when_the_step_did_not_complete() {
        let segments = run(&["Use <think> here."], false, false);
        assert_eq!(joined(&segments).0, "Use <think> here.");
    }

    #[test]
    fn releases_mid_prose_think_as_text_past_the_budget() {
        let mut stream = ThinkTagStream::new(false);
        assert_eq!(stream.push("Docs: <think>"), vec![t("Docs: ")]);
        let long = "x".repeat(MID_PROSE_THINK_BUDGET_CHARS);
        assert_eq!(stream.push(&long), vec![t(&format!("<think>{long}"))]);
        assert_eq!(stream.push(" more"), vec![t(" more")]);
    }

    #[test]
    fn routes_a_closed_mid_prose_block_to_reasoning() {
        let deltas = chars("before<think>thought</think>after");
        let refs: Vec<&str> = deltas.iter().map(String::as_str).collect();
        let segments = run(&refs, false, true);
        assert_eq!(joined(&segments), ("beforeafter".into(), "thought".into()));
    }

    #[test]
    fn handles_a_close_tag_split_across_chunks() {
        assert_eq!(
            run(&["<think>plan it</thi", "nk>The answer."], false, true),
            vec![r("plan it"), t("The answer.")]
        );
        let segments = run(&["Answer. <think>aside</", "think> Done."], false, true);
        assert_eq!(joined(&segments), ("Answer.  Done.".into(), "aside".into()));
    }

    // describe('ThinkTagStream — orphan </think>, not armed')

    #[test]
    fn drops_an_orphan_close_when_not_armed() {
        assert_eq!(
            run(
                &["Saw the anchor.</think>Now find the splitter."],
                false,
                true
            ),
            vec![t("Saw the anchor.Now find the splitter.")]
        );
        assert_eq!(
            joined(&run(&["done", "</think>", " more"], false, true)),
            ("done more".into(), String::new())
        );
    }

    // JS `trim()` and `/\S/` treat U+FEFF as whitespace, Rust `trim` does not.
    #[test]
    fn treats_a_byte_order_mark_before_think_as_head() {
        let mut stream = ThinkTagStream::new(false);
        assert_eq!(
            stream.push("\u{FEFF}<think>Here is the answer"),
            vec![t("\u{FEFF}"), r("Here is the answer")]
        );
        assert_eq!(stream.flush(true), vec![t("Here is the answer")]);
    }

    #[test]
    fn js_whitespace_matches_the_ecmascript_set() {
        let js = "\t\n\u{0B}\u{0C}\r \u{A0}\u{1680}\u{2000}\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}";
        assert!(js.chars().all(is_js_whitespace));
        for ch in ['\u{85}', '\u{200B}', '\u{180E}', 'x'] {
            assert!(!is_js_whitespace(ch), "{ch:?}");
        }
    }

    // describe('ThinkTagStream — implicit open (armed)')

    #[test]
    fn routes_head_text_before_an_orphan_close_to_reasoning_when_armed() {
        assert_eq!(
            run(
                &[
                    "Ключевая зацепка: the bundle knows the type.",
                    "Do that.</think>Real answer."
                ],
                true,
                true
            ),
            vec![
                r("Ключевая зацепка: the bundle knows the type.Do that."),
                t("Real answer.")
            ]
        );
    }

    #[test]
    fn holds_armed_head_text_until_the_close_arrives() {
        let mut stream = ThinkTagStream::new(true);
        assert_eq!(stream.push("still thinking"), vec![]);
        assert_eq!(
            stream.push("</think>answer"),
            vec![r("still thinking"), t("answer")]
        );
    }

    #[test]
    fn treats_only_the_first_orphan_close_as_the_implicit_block_end() {
        assert_eq!(
            run(&["think</think>answer</think>tail"], true, true),
            vec![r("think"), t("answertail")]
        );
    }

    #[test]
    fn releases_a_plain_answer_as_text_when_no_close_arrives() {
        assert_eq!(
            run(&["A plain answer with no tags at all."], true, true),
            vec![t("A plain answer with no tags at all.")]
        );
    }

    #[test]
    fn abandons_the_implicit_open_past_the_budget() {
        let mut stream = ThinkTagStream::new(true);
        let long = "x".repeat(IMPLICIT_OPEN_BUDGET_CHARS);
        assert_eq!(stream.push(&long), vec![t(&long)]);
        assert_eq!(stream.push(" and more"), vec![t(" and more")]);
        assert_eq!(stream.push("</think>tail"), vec![t("tail")]);
    }

    #[test]
    fn disarm_releases_held_text_as_text() {
        let mut stream = ThinkTagStream::new(true);
        assert_eq!(stream.push("the answer begins"), vec![]);
        assert_eq!(stream.disarm_implicit_open(), vec![t("the answer begins")]);
        assert_eq!(stream.push(" and continues"), vec![t(" and continues")]);
    }

    #[test]
    fn routes_an_explicit_block_when_armed() {
        assert_eq!(
            run(&["<think>explicit</think>answer"], true, true),
            vec![r("explicit"), t("answer")]
        );
    }

    // describe('historyLeaksThinkTags')

    #[test]
    fn history_without_assistant_text_does_not_leak() {
        assert!(!history_leaks_think_tags([]));
        assert!(!history_leaks_think_tags(["A normal answer."]));
    }

    #[test]
    fn paired_blocks_do_not_leak() {
        assert!(!history_leaks_think_tags(["<think>x</think>answer"]));
    }

    #[test]
    fn an_orphan_close_near_the_head_leaks() {
        assert!(history_leaks_think_tags(["thought</think>answer"]));
    }

    #[test]
    fn an_orphan_close_deep_in_the_answer_does_not_leak() {
        let text = format!(
            "{} the model printed </think> as plain text",
            "x".repeat(4100)
        );
        assert!(!history_leaks_think_tags([text.as_str()]));
    }

    // describe('stripThinkScaffolding')

    #[test]
    fn strips_paired_unclosed_and_orphan_tags_without_trimming() {
        assert_eq!(strip_think_scaffolding("<think>x</think>answer"), "answer");
        assert_eq!(strip_think_scaffolding("answer<think>truncated"), "answer");
        assert_eq!(
            strip_think_scaffolding("thought</think>answer"),
            "thoughtanswer"
        );
        assert_eq!(strip_think_scaffolding("  spaced  "), "  spaced  ");
        assert_eq!(
            strip_think_scaffolding("a\n\n<think>x</think>\n\nb"),
            "a\n\n\n\nb"
        );
    }
}
