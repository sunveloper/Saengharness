//! `git status` (long format), `git diff` (patch) and `git log` (default format).

use super::plain;

type Out = Option<(Vec<String>, String)>;

/// `warning: in the working copy of '<path>', LF will be replaced by CRLF the next time Git touches it`
/// (and the CRLF-by-LF variant).
fn is_eol_warning(line: &str) -> bool {
    line.starts_with("warning: in the working copy of '")
        && line.contains("will be replaced by")
        && line.trim_end().ends_with("the next time Git touches it")
}

/// Runs `f` without the line-ending warnings and puts one `[N CRLF warnings dropped]` line first.
fn fold_eol(lines: &[&str], f: fn(&[&str]) -> Out) -> Out {
    let kept: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| !is_eol_warning(l))
        .collect();
    let n = lines.len() - kept.len();
    let (mut out, note) = f(&kept)?;
    if n > 0 {
        out.insert(0, format!("[{n} CRLF warnings dropped]"));
    }
    Some((out, note))
}

pub fn status(lines: &[&str]) -> Out {
    fold_eol(lines, status_)
}

/// `git add|commit|checkout|stash`: only the line-ending warnings fold; no warning leaves the text whole.
pub fn eol_only(lines: &[&str]) -> Out {
    if !lines.iter().any(|l| is_eol_warning(l)) {
        return None;
    }
    fold_eol(lines, |l| {
        plain(l.iter().map(|s| (*s).to_owned()).collect())
    })
}

pub fn diff(lines: &[&str]) -> Out {
    fold_eol(lines, diff_)
}

pub fn log(lines: &[&str]) -> Out {
    fold_eol(lines, log_)
}

/// Branch / file lines stay; the `(use "git ...")` hints and blank lines go. A text that does not
/// open with a branch line is not a long-format status (`--short`, an error) and stays whole.
fn status_(lines: &[&str]) -> Out {
    let opens = lines.iter().take(3).any(|l| {
        l.starts_with("On branch ")
            || l.starts_with("HEAD detached ")
            || l.starts_with("Not currently on any branch")
            || l.contains("rebase in progress")
    });
    if !opens {
        return None;
    }
    plain(
        lines
            .iter()
            .filter(|l| {
                !(l.trim().is_empty()
                    || l.starts_with("  (use \"git ")
                    || l.starts_with("  (create/copy files "))
            })
            .map(|l| (*l).to_owned())
            .collect(),
    )
}

/// `<p> b/<p>` (the rest of `diff --git a/<p> b/<p>`): the path when both sides are the same file.
fn same_path(rest: &str) -> Option<&str> {
    let rest = rest.strip_prefix("a/")?;
    let n = rest.len().checked_sub(3)? / 2;
    let (path, tail) = (rest.get(..n)?, rest.get(n..)?);
    (rest.len() == 2 * n + 3 && tail.strip_prefix(" b/") == Some(path)).then_some(path)
}

/// Drops the `index <a>..<b>` line and the `--- a/<p>` / `+++ b/<p>` pair of a file diffed against
/// itself; every other line (hunks included) stays. Only lines between `diff --git` and the first
/// `@@` are looked at, so a hunk body line `-- a/x` is never mistaken for a header.
fn diff_(lines: &[&str]) -> Out {
    if !lines.first()?.starts_with("diff --git ") {
        return None;
    }
    let mut out = Vec::with_capacity(lines.len());
    let (mut header, mut path) = (false, None);
    for l in lines {
        if let Some(rest) = l.strip_prefix("diff --git ") {
            (header, path) = (true, same_path(rest));
        } else if header {
            if l.starts_with("@@") {
                header = false;
            } else if l.starts_with("index ") && l.contains("..") {
                continue;
            } else if let Some(p) = path
                && (l.strip_prefix("--- a/") == Some(p) || l.strip_prefix("+++ b/") == Some(p))
            {
                continue;
            }
        }
        out.push((*l).to_owned());
    }
    plain(out)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// `Sun Nov 29 08:40:08 2026 +0700` -> `2026-11-29`.
fn day(date: &str) -> Option<String> {
    let w: Vec<&str> = date.split_whitespace().collect();
    let [_, month, d, _, year, _] = w[..] else {
        return None;
    };
    let m = MONTHS.iter().position(|m| *m == month)? + 1;
    // silent-ok: a day that is not a number is another date format; the log filter leaves the text whole
    Some(format!("{year}-{m:02}-{:02}", d.parse::<u32>().ok()?))
}

fn is_trailer(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("Signed-off-by:") || t.starts_with("Co-authored-by:")
}

/// One line per commit: `<hash12> <YYYY-MM-DD> <author name>: <subject>`, then the body lines (still
/// indented) and a `Merge:` line. Author email, time of day, zone, the hash tail, blank lines and
/// sign-off trailers go. Any header other than `Merge` / `Author` / `Date` (`--format=fuller`) or a
/// date in another format leaves the text whole.
fn log_(lines: &[&str]) -> Out {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let rest = lines[i].strip_prefix("commit ")?;
        let (hash, deco) = rest.split_once(' ').unwrap_or((rest, ""));
        if hash.len() < 12 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        i += 1;
        let (mut merge, mut author, mut date) = (None, None, None);
        while let Some(h) = lines.get(i).filter(|l| !l.is_empty()) {
            if h.starts_with("Merge:") {
                merge = Some(*h);
            } else if let Some(a) = h.strip_prefix("Author:") {
                let a = a.trim();
                author = Some(a.rsplit_once(" <").map_or(a, |(name, _)| name).to_owned());
            } else {
                date = Some(day(h.strip_prefix("Date:")?)?);
            }
            i += 1;
        }
        let mut body = Vec::new();
        while let Some(l) = lines.get(i).filter(|l| !l.starts_with("commit ")) {
            if !l.trim().is_empty() && !is_trailer(l) {
                body.push(l.trim_end());
            }
            i += 1;
        }
        let mut body = body.into_iter();
        let subject = body.next().unwrap_or("").trim();
        let deco = if deco.is_empty() {
            String::new()
        } else {
            format!(" {deco}")
        };
        out.push(
            format!(
                "{}{deco} {} {}: {subject}",
                &hash[..12],
                date?,
                author?.trim()
            )
            .trim_end()
            .to_owned(),
        );
        out.extend(merge.map(str::to_owned));
        out.extend(body.map(str::to_owned));
    }
    plain(out)
}
