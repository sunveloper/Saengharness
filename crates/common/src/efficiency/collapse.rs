//! Lossless repeat collapse: a run of >= 3 identical consecutive lines becomes the line once plus
//! `[x{N} identical lines]`. `expand` is the exact inverse (used by tests).

const MIN_RUN: usize = 3;

fn marker(n: usize) -> String {
    format!("[x{n} identical lines]")
}

/// `Some(N)` when `line` has the marker shape.
fn marker_count(line: &str) -> Option<usize> {
    let digits = line.strip_prefix("[x")?.strip_suffix(" identical lines]")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Input unchanged when it has no run or already holds a marker-shaped line (the inverse would
/// be ambiguous).
pub fn collapse(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    if lines.iter().any(|l| marker_count(l).is_some()) {
        return text.to_owned();
    }
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let run = lines[i..].iter().take_while(|l| **l == lines[i]).count();
        out.push(lines[i].to_owned());
        if run >= MIN_RUN {
            out.push(marker(run));
        } else {
            out.extend(std::iter::repeat_n(lines[i].to_owned(), run - 1));
        }
        i += run;
    }
    out.join("\n")
}

/// Inverse of [`collapse`].
pub fn expand(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for line in text.split('\n') {
        // collapse only writes N >= 3; a smaller N is literal text, not a marker.
        match (marker_count(line), out.last().copied()) {
            (Some(n @ MIN_RUN..), Some(prev)) => out.extend(std::iter::repeat_n(prev, n - 1)),
            _ => out.push(line),
        }
    }
    out.join("\n")
}
