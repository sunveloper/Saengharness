//! Lossy cut with a recovery handle: keep head + tail + error lines from the middle (or a plain
//! prefix for `path:line:` hit lists) and point at the stash file holding the full text.

use std::sync::LazyLock;

use regex::Regex;

use super::{Config, ToolClass};

/// Error-shaped lines. Word-boundary anchored so `thiserror` and `error_handler.rs` do not count.
static NEEDLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\b[Ee]rror(?:\[\w+\]|:(?:[^:]|$))",
        r"|\bERROR\b|\bFAILED\b|\bpanicked at\b|\bTraceback\b|\w*Exception\b|\bfatal:",
        r"|\b[A-Z][A-Za-z0-9]*Error:|^FAIL(?:\s|$)",
        r"|\bnpm ERR!|\bassertion\b.*\bfailed\b",
    ))
    .expect("needle pattern compiles")
});

/// `path:line:` at the start of a line (path without spaces; a Windows drive letter is fine).
static SEARCH_HIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[^\s:]+(?::[^\s:]*)?:\d+:").expect("search pattern compiles"));

const MARKER_START: &str = "[elided ";
/// Added to the marker of a long `git diff` / `git show`.
const PAGE_HINT: &str = "; page: git diff --stat, then git diff <range> -- <path>";
const MORE_SUFFIX: &str = " more error lines in the stash]";
/// Shortest text that counts as a hit list.
const SEARCH_MIN_LINES: usize = 20;

/// True when `text` already holds an elide marker line (a second pass must not cut or collapse).
pub fn has_marker(text: &str) -> bool {
    text.lines().any(|l| l.starts_with(MARKER_START))
}

pub fn is_needle(line: &str) -> bool {
    NEEDLE.is_match(line)
}

/// `K` of a marker's `; K more error lines in the stash`, 0 when no marker says so.
pub fn marker_more_errors(text: &str) -> usize {
    text.lines()
        .filter(|l| l.starts_with(MARKER_START))
        .filter_map(|l| {
            l.strip_suffix(MORE_SUFFIX)?
                .rsplit("; ")
                .next()?
                .parse::<usize>()
                .ok()
        })
        .sum()
}

fn is_search_shaped(lines: &[&str]) -> bool {
    lines.len() >= SEARCH_MIN_LINES
        && lines.iter().filter(|l| SEARCH_HIT.is_match(l)).count() * 10 >= lines.len() * 9
}

fn marker(
    removed: &[&str],
    dir: &str,
    hash12: &str,
    more: usize,
    paged: bool,
    tokens: &dyn Fn(&str) -> usize,
) -> String {
    let more = if more > 0 {
        format!("; {more} more error lines in the stash")
    } else {
        String::new()
    };
    let page = if paged { PAGE_HINT } else { "" };
    format!(
        "{MARKER_START}{} lines, {} tokens; full output: {}/{hash12}.log; read it with read_files offset/limit or code_search{page}{more}]",
        removed.len(),
        tokens(&removed.join("\n")),
        dir.trim_end_matches(['/', '\\']),
    )
}

/// The elided text, or `None` when nothing would be removed or `text` already holds a marker
/// (a second pass must not cut again). `vcs` = output of a VCS command: a contiguous prefix like
/// Search, no needle rescue, no error count (a subject `fix: error in parser` is not an error
/// line). Guards are the caller's.
pub fn elide(
    text: &str,
    class: ToolClass,
    vcs: bool,
    paged: bool,
    cfg: &Config,
    dir: &str,
    hash12: &str,
    tokens: &dyn Fn(&str) -> usize,
) -> Option<String> {
    let trailing = if text.ends_with('\n') { "\n" } else { "" };
    let lines: Vec<&str> = text
        .strip_suffix('\n')
        .unwrap_or(text)
        .split('\n')
        .collect();
    if has_marker(text) {
        return None;
    }
    let (head, tail) = (cfg.head_lines, cfg.tail_lines);
    let mut out: Vec<&str> = Vec::new();
    let note;
    // Search output is never middle-sampled: a contiguous prefix plus one count line, whatever
    // the line shape. Other classes get the prefix only for raw `path:line:` hit lists.
    if class == ToolClass::Search || vcs || is_search_shaped(&lines) {
        let keep = head + tail;
        if lines.len() <= keep {
            return None;
        }
        let dropped = &lines[keep..];
        let more = if vcs {
            0
        } else {
            dropped.iter().filter(|l| is_needle(l)).count()
        };
        note = marker(dropped, dir, hash12, more, paged, tokens);
        out.extend(&lines[..keep]);
        out.push(&note);
    } else {
        if lines.len() <= head + tail {
            return None;
        }
        let middle = &lines[head..lines.len() - tail];
        let needles: Vec<&str> = middle.iter().copied().filter(|l| is_needle(l)).collect();
        let kept = needles.len().min(cfg.needle_lines);
        let mut seen = 0;
        let removed: Vec<&str> = middle
            .iter()
            .copied()
            .filter(|l| {
                let needle = is_needle(l);
                seen += usize::from(needle);
                !needle || seen > kept
            })
            .collect();
        note = marker(&removed, dir, hash12, needles.len() - kept, paged, tokens);
        out.extend(&lines[..head]);
        out.push(&note);
        out.extend(&needles[..kept]);
        out.extend(&lines[lines.len() - tail..]);
    }
    Some(out.join("\n") + trailing)
}
