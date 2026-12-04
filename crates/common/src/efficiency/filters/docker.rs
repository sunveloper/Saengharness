//! `docker build` / `docker buildx build` (BuildKit plain progress): step headers and the failing
//! step stay whole; output of steps that finished `DONE`, `[internal] load` steps and layer
//! transfer progress go.

use std::collections::HashSet;

type Out = Option<(Vec<String>, String)>;

/// The step number of `#12 ...`.
fn step_of(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('#')?;
    let (n, tail) = rest.split_once(' ')?;
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && !tail.is_empty()).then_some(n)
}

/// The text after `#N `, and after a leading `<seconds> ` timer when the line has one.
fn body(line: &str) -> &str {
    let rest = line.split_once(' ').map_or("", |(_, r)| r);
    match rest.split_once(' ') {
        Some((t, tail)) if t.parse::<f64>().is_ok() => tail,
        _ => rest,
    }
}

pub fn build(lines: &[&str]) -> Out {
    let steps: Vec<Option<&str>> = lines.iter().map(|l| step_of(l)).collect();
    if steps.iter().all(Option::is_none) {
        return None;
    }
    // A step is plain when it ended `DONE` / `CACHED` and never reported an `ERROR`: its output
    // lines and chatter go, its header stays.
    let mut done: HashSet<&str> = HashSet::new();
    let mut failed: HashSet<&str> = HashSet::new();
    let mut internal: HashSet<&str> = HashSet::new();
    for (l, step) in lines.iter().zip(&steps) {
        let Some(n) = step else { continue };
        let b = body(l);
        if b.starts_with("DONE") || b.starts_with("CACHED") {
            done.insert(n);
        }
        if b.starts_with("ERROR") {
            failed.insert(n);
        }
        if b.starts_with("[internal] load") {
            internal.insert(n);
        }
    }
    let mut out = Vec::with_capacity(lines.len());
    // Header lines (`#N [i/n] ..`, `#N CACHED`, `#N DONE`) per step stay; the step's other lines
    // go once it is `DONE`. A step with `ERROR` keeps everything.
    let mut seen_header: HashSet<&str> = HashSet::new();
    // A blank line separates step blocks: it stays only right after a kept line, never twice in a
    // row, so dropping a block leaves no gap (and a second pass changes nothing).
    let mut prev_kept = false;
    for (l, step) in lines.iter().zip(&steps) {
        let keep = match step {
            None if l.is_empty() => prev_kept && out.last().is_some_and(|p: &String| !p.is_empty()),
            None => !l.starts_with("sha256:"),
            Some(n) if failed.contains(n) => true,
            Some(n) => {
                let b = body(l);
                let header = b.starts_with('[') && !seen_header.contains(n);
                if header {
                    seen_header.insert(n);
                }
                let plain = b.starts_with("DONE") || b.starts_with("CACHED");
                let chatter = b.starts_with("transferring ")
                    || b.starts_with("sha256:")
                    || b.starts_with("resolve ")
                    || b.starts_with("extracting ");
                if internal.contains(n) {
                    false
                } else if done.contains(n) {
                    header || plain
                } else {
                    !chatter
                }
            }
        };
        prev_kept = keep;
        if keep {
            out.push((*l).to_owned());
        }
    }
    Some((out, String::new()))
}
