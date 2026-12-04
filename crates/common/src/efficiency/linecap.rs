//! Per-line length cap for Exec / Search output (docs/efficiency.md#linecap).

/// Longest tail a cut line gets; the marker is `… [N chars cut]`.
fn marker(cut: usize) -> String {
    format!("… [{cut} chars cut]")
}

/// Each line longer than `max` chars keeps its first `max` chars (a char boundary, never a split
/// UTF-8 sequence) plus the marker; a line stays whole when the cut would not make it shorter.
pub fn cap_lines(text: &str, max: usize) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if is_capped(line, max) {
            out.push_str(line);
            continue;
        }
        // Byte length is an upper bound of the char count: skip the char walk for short lines.
        let cut = match line.char_indices().nth(max) {
            Some((at, _)) if line.len() > max => Some(at),
            _ => None,
        };
        match cut {
            Some(at) => {
                let removed = line[at..].chars().count();
                let note = marker(removed);
                if removed > note.chars().count() {
                    out.push_str(&line[..at]);
                    out.push_str(&note);
                } else {
                    out.push_str(line);
                }
            }
            None => out.push_str(line),
        }
    }
    out
}

/// A line this cap already cut: `max` chars then the marker (a second pass must not cut again).
fn is_capped(line: &str, max: usize) -> bool {
    let Some(at) = line.char_indices().nth(max).map(|(at, _)| at) else {
        return false;
    };
    line[at..]
        .strip_prefix("… [")
        .and_then(|r| r.strip_suffix(" chars cut]"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}
