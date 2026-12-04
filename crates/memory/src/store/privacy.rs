// From claude-mem (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Privacy strip: removes `<private>` and injected-context blocks before anything is stored.
//! Balanced tag scan; see docs/memory-store.md#privacy.

use std::sync::OnceLock;

use regex::Regex;

/// Tag names whose whole block (opener to matching close) is removed.
const TAGS: &[&str] = &[
    "private",
    "memory-context",
    "system_instruction",
    "system-instruction",
    "persisted-output",
    "system-reminder",
];

fn stripped(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    TAGS.contains(&name.as_str()) || name.ends_with("-mem-context")
}

/// Byte index just past the `>` ending an opener whose attributes start at `from`; a `>` inside
/// a quoted attribute value does not count. None: the opener never ends.
fn opener_end(text: &str, from: usize) -> Option<usize> {
    let mut quote = None;
    for (i, c) in text[from..].char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(from + i + 1),
            (None, '<') => return None,
            _ => {}
        }
    }
    None
}

/// Removes every closed block of a stripped tag. An unclosed opener stays; a close inside an
/// opener's own attribute span does not close it; a close pairs with the earliest still-open
/// opener of its name; overlapping removals merge. No trim, no redaction (callers do both).
pub fn strip_tags(text: &str) -> String {
    static TAG: OnceLock<Regex> = OnceLock::new();
    let tag = TAG.get_or_init(|| Regex::new(r"<(/?)([A-Za-z_][A-Za-z0-9_-]*)(\s*>)?").unwrap());

    // (start, opener_end, name) still open.
    let mut open: Vec<(usize, usize, String)> = Vec::new();
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for caps in tag.captures_iter(text) {
        let whole = caps.get(0).unwrap();
        let name = &caps[2];
        if !stripped(name) {
            continue;
        }
        if caps[1].is_empty() {
            let end = if caps.get(3).is_some() {
                Some(whole.end())
            } else {
                opener_end(text, whole.end())
            };
            if let Some(end) = end {
                open.push((whole.start(), end, name.to_ascii_lowercase()));
            }
            continue;
        }
        if caps.get(3).is_none() {
            continue; // `</name` without `>`: not a close tag
        }
        let lname = name.to_ascii_lowercase();
        if let Some(pos) = open
            .iter()
            .position(|(_, opener_end, n)| *n == lname && *opener_end <= whole.start())
        {
            let (start, _, _) = open.remove(pos);
            ranges.push((start, whole.end()));
        }
    }
    if ranges.is_empty() {
        return text.to_string();
    }
    ranges.sort_unstable();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end) in ranges {
        if start > at {
            out.push_str(&text[at..start]);
        }
        at = at.max(end);
    }
    out.push_str(&text[at..]);
    out
}
