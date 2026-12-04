//! `pytest`: header and passing noise go; the `collected` line, every FAILURES / ERRORS section, the
//! short summary and the result line stay.

use super::plain;

type Out = Option<(Vec<String>, String)>;

const HEADER: [&str; 6] = [
    "platform ",
    "rootdir:",
    "plugins:",
    "cachedir:",
    "configfile:",
    "testpaths:",
];

/// `=== name ===` section banner (at least 3 `=` on each side).
fn banner(line: &str) -> Option<&str> {
    let t = line.strip_prefix("===")?.trim_start_matches('=');
    let t = t.strip_suffix("===")?.trim_end_matches('=');
    Some(t.trim())
}

/// Progress line: `tests/test_a.py ..F.  [ 50%]`, dots / `s` / `x` / `F` / `E` after a path.
fn progress(line: &str) -> Option<&str> {
    let mut words = line.split_whitespace();
    let path = words.next()?;
    let marks = words.next()?;
    let ok_marks = marks
        .bytes()
        .all(|b| matches!(b, b'.' | b'F' | b'E' | b's' | b'x' | b'X'));
    (path.contains(".py") && !path.contains("::") && ok_marks).then_some(marks)
}

/// A `-v` line `path::test PASSED  [ 10%]`.
fn is_passed(line: &str) -> bool {
    line.contains("::") && line.contains(" PASSED")
}

/// A pytest run is recognised by its session banner or its result line; anything else stays whole.
pub fn run(lines: &[&str]) -> Out {
    let session = lines
        .iter()
        .any(|l| banner(l).is_some_and(|b| b == "test session starts"));
    let result = lines.iter().any(|l| {
        banner(l).is_some_and(|b| {
            b.contains(" passed")
                || b.contains(" failed")
                || b.contains(" error")
                || b == "no tests ran"
        })
    });
    if !session && !result {
        return None;
    }
    let mut out = Vec::with_capacity(lines.len());
    // Inside FAILURES / ERRORS / warnings / short summary nothing is dropped; the section ends at
    // the next banner that opens another kind of section.
    let mut verbatim = false;
    for l in lines {
        if let Some(name) = banner(l) {
            verbatim = !(name == "test session starts");
        }
        if !verbatim {
            if HEADER.iter().any(|h| l.starts_with(h)) || is_passed(l) {
                continue;
            }
            if progress(l).is_some_and(|m| m.bytes().all(|b| matches!(b, b'.' | b's' | b'x'))) {
                continue;
            }
            if l.trim().is_empty() && out.last().is_none_or(|p: &String| p.is_empty()) {
                continue;
            }
        }
        out.push((*l).to_owned());
    }
    plain(out)
}
