//! English-only LLM<->LLM text (ROADMAP D11/D12, owner gate A 2026-11-25): a brief, a
//! `send_message` and a child's final answer are English. A non-English string a task needs
//! (i18n) passes only inside backticks or a code fence, at most [`MAX_QUOTED_NON_ENGLISH`] letters
//! per message. Pure; the harness applies it (`tools/agents.rs`, `run.rs`).
//! docs/orchestrator.md#language-guard.

/// Most non-English letters one message may quote inside code spans and fences (D11).
pub const MAX_QUOTED_NON_ENGLISH: usize = 200;

/// Chars of model text around the first offending letter kept in [`NotEnglish::sample`].
const SAMPLE_CHARS: usize = 40;
/// Chars of the sample before the first offending letter.
const SAMPLE_LEAD: usize = 10;

/// A refused text: letters outside code spans, quoted letters (refused only over the cap) and a
/// one-line sample around the first outside letter (empty when `outside == 0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotEnglish {
    pub outside: usize,
    pub inside: usize,
    pub sample: String,
}

impl NotEnglish {
    /// One English line for a tool result, a rewrite note or the `[NOT_ENGLISH]` flag.
    pub fn reason(&self) -> String {
        let mut parts = Vec::new();
        if self.outside > 0 {
            parts.push(format!(
                "{} non-English letters outside code spans near \"{}\"",
                self.outside, self.sample
            ));
        }
        if self.inside > MAX_QUOTED_NON_ENGLISH {
            parts.push(format!(
                "{} quoted non-English letters (max {MAX_QUOTED_NON_ENGLISH} per message)",
                self.inside
            ));
        }
        format!(
            "{}; text between agents is English only: write it in English and quote a non-English string the task needs in backticks or a code fence (at most {MAX_QUOTED_NON_ENGLISH} non-English letters per message)",
            parts.join("; ")
        )
    }
}

/// A letter that is not English: alphabetic and not ASCII (Thai, CJK, Cyrillic, `é`). Symbols
/// such as `—`, `→`, `≤`, emoji and box drawing are not letters and pass.
fn non_english(c: char) -> bool {
    c.is_alphabetic() && !c.is_ascii()
}

/// `Ok` = English (quoted non-English within the cap); `Err` names what failed.
pub fn check_english(text: &str) -> Result<(), NotEnglish> {
    let chars: Vec<char> = text.chars().collect();
    let quoted = quoted_mask(&chars);
    let (mut outside, mut inside, mut first) = (0, 0, None);
    for (i, &c) in chars.iter().enumerate() {
        if !non_english(c) {
            continue;
        }
        if quoted[i] {
            inside += 1;
        } else {
            outside += 1;
            first.get_or_insert(i);
        }
    }
    if outside == 0 && inside <= MAX_QUOTED_NON_ENGLISH {
        return Ok(());
    }
    let sample = first
        .map(|at| {
            chars[at.saturating_sub(SAMPLE_LEAD)..]
                .iter()
                .take(SAMPLE_CHARS)
                .map(|&c| if c.is_control() { ' ' } else { c })
                .collect()
        })
        .unwrap_or_default(); // silent-ok: no outside letter (only the quote cap) = no sample
    Err(NotEnglish {
        outside,
        inside,
        sample,
    })
}

/// Length of the run of `c` starting at `at`.
fn run_len(chars: &[char], at: usize, c: char) -> usize {
    chars[at..].iter().take_while(|&&x| x == c).count()
}

/// Index of the first char after the line holding `at` (or `chars.len()`).
fn next_line(chars: &[char], at: usize) -> usize {
    chars[at..]
        .iter()
        .position(|&c| c == '\n')
        .map_or(chars.len(), |p| at + p + 1)
}

/// `at` past up to 3 leading spaces (a fence may be indented that much).
fn skip_indent(chars: &[char], at: usize) -> usize {
    at + chars[at..]
        .iter()
        .take(3)
        .take_while(|&&c| c == ' ')
        .count()
}

/// Per char: inside an inline backtick span or a fenced block. A fence (3+ '`' or '~' at a line
/// start) closes on a line holding only a run of the same char at least as long; unterminated, it
/// runs to the end. An inline span closes on the next backtick run of exactly the same length;
/// an unmatched run is plain text.
fn quoted_mask(chars: &[char]) -> Vec<bool> {
    let n = chars.len();
    let mut mask = vec![false; n];
    let mut i = 0;
    let mut line_start = true;
    while i < n {
        if line_start {
            line_start = false;
            let j = skip_indent(chars, i);
            if let Some(&f) = chars.get(j).filter(|&&c| c == '`' || c == '~') {
                let len = run_len(chars, j, f);
                if len >= 3 {
                    let mut end = n;
                    let mut line = next_line(chars, j);
                    while line < n {
                        let k = skip_indent(chars, line);
                        let close = k < n && chars[k] == f && run_len(chars, k, f) >= len && {
                            let after = k + run_len(chars, k, f);
                            chars[after..next_line(chars, k)]
                                .iter()
                                .all(|c| c.is_whitespace())
                        };
                        if close {
                            end = next_line(chars, line);
                            break;
                        }
                        line = next_line(chars, line);
                    }
                    mask[i..end].iter_mut().for_each(|m| *m = true);
                    i = end;
                    line_start = true;
                    continue;
                }
            }
        }
        match chars[i] {
            '\n' => {
                line_start = true;
                i += 1;
            }
            '`' => {
                let len = run_len(chars, i, '`');
                let mut j = i + len;
                let close = loop {
                    match chars[j..].iter().position(|&c| c == '`') {
                        None => break None,
                        Some(p) => {
                            let at = j + p;
                            let run = run_len(chars, at, '`');
                            if run == len {
                                break Some(at);
                            }
                            j = at + run;
                        }
                    }
                };
                match close {
                    Some(at) => {
                        mask[i..at + len].iter_mut().for_each(|m| *m = true);
                        i = at + len;
                    }
                    None => i += len,
                }
            }
            _ => i += 1,
        }
    }
    mask
}
