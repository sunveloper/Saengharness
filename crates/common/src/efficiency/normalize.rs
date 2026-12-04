//! Cosmetic, lossless-for-the-model cleanup: terminal escapes, CR redraws, trailing whitespace,
//! blank runs. What runs depends on the class (docs/efficiency.md#normalize).

use super::ToolClass;

pub fn normalize(class: ToolClass, text: &str) -> String {
    match class {
        ToolClass::Exact => text.to_owned(),
        ToolClass::Search | ToolClass::Other => strip_ansi(text),
        ToolClass::Exec => tidy(&last_frames(&strip_ansi(text).replace("\r\n", "\n"))),
        ToolClass::Mcp | ToolClass::Web => tidy(&strip_ansi(text).replace("\r\n", "\n")),
    }
}

/// Remove CSI (`ESC [ params intermediates final`), OSC (`ESC ] .. BEL|ESC \`) and other
/// `ESC intermediates final` sequences. An incomplete sequence stays as is.
fn strip_ansi(text: &str) -> String {
    if !text.contains('\x1b') {
        return text.to_owned();
    }
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut start = 0;
    while i < b.len() {
        if b[i] != 0x1b {
            i += 1;
            continue;
        }
        match escape_len(&b[i..]) {
            Some(n) => {
                out.push_str(&text[start..i]);
                i += n;
                start = i;
            }
            None => i += 1,
        }
    }
    out.push_str(&text[start..]);
    out
}

/// Byte length of the escape sequence at the start of `b` (`b[0]` is ESC), `None` if not one.
fn escape_len(b: &[u8]) -> Option<usize> {
    let mut i = 1;
    match *b.get(1)? {
        b'[' => {
            i = 2;
            while matches!(b.get(i), Some(0x30..=0x3f)) {
                i += 1;
            }
            while matches!(b.get(i), Some(0x20..=0x2f)) {
                i += 1;
            }
            matches!(b.get(i), Some(0x40..=0x7e)).then_some(i + 1)
        }
        b']' => {
            i = 2;
            while let Some(&c) = b.get(i) {
                if c == 0x07 {
                    return Some(i + 1);
                }
                if c == 0x1b && b.get(i + 1) == Some(&b'\\') {
                    return Some(i + 2);
                }
                i += 1;
            }
            None
        }
        _ => {
            while matches!(b.get(i), Some(0x20..=0x2f)) {
                i += 1;
            }
            matches!(b.get(i), Some(0x30..=0x7e)).then_some(i + 1)
        }
    }
}

/// A line holding bare CR redraws keeps only its last non-empty segment.
fn last_frames(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_owned();
    }
    let lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.rsplit('\r').find(|s| !s.is_empty()).unwrap_or(""))
        .collect();
    lines.join("\n")
}

/// Trim trailing whitespace per line; a run of 3+ blank lines becomes one.
fn tidy(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut blanks = 0;
    for line in text.split('\n').map(str::trim_end) {
        if line.is_empty() {
            blanks += 1;
            continue;
        }
        flush_blanks(&mut out, blanks);
        blanks = 0;
        out.push(line);
    }
    flush_blanks(&mut out, blanks);
    out.join("\n")
}

fn flush_blanks(out: &mut Vec<&str>, blanks: usize) {
    out.extend(std::iter::repeat_n(
        "",
        if blanks >= 3 { 1 } else { blanks },
    ));
}
