//! docs/designs/work-wrapper-commit.md D1: which wrapper-repo files a card wrote. Pure over the
//! harness write ledger text (`write_ledger.jsonl`, one `{root, path, agent, stamp}` per line) and
//! `git status --porcelain` output; the git calls live in `git.rs`.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Unix nanoseconds now: the ledger's stamp clock.
pub fn now_nanos() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64) // silent-ok: a clock before 1970 = 0, every stamp counts
}

/// Slash-normalized, lower-cased, no trailing slash: how two roots are compared.
pub fn norm_root(root: &str) -> String {
    root.trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}

/// Paths the ledger lists for `root` with `stamp >= since`, in first-seen order, deduplicated.
/// A torn or foreign line is skipped.
pub fn ledger_paths(text: &str, root: &str, since: u64) -> Vec<String> {
    let want = norm_root(root);
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue; // silent-ok: a torn line must not hide the rest
        };
        let same_root = v["root"].as_str().is_some_and(|r| norm_root(r) == want);
        let fresh = v["stamp"].as_u64().is_some_and(|s| s >= since);
        if let (true, true, Some(p)) = (same_root, fresh, v["path"].as_str()) {
            let p = p.replace('\\', "/");
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// The paths of `git status --porcelain` output (a rename lists its new name; quotes stripped).
/// A directory entry (`dir/`: an untracked nested repo) is dropped.
pub fn porcelain_paths(status: &str) -> Vec<String> {
    status
        .lines()
        .filter(|l| l.len() > 3)
        .map(|l| {
            let rest = &l[3..];
            let name = rest.rsplit_once(" -> ").map_or(rest, |(_, new)| new);
            name.trim().trim_matches('"').to_owned()
        })
        .filter(|p| !p.ends_with('/'))
        .collect()
}

/// `(ours, foreign)`: the changed paths the card wrote, and the changed paths it did not.
pub fn split_changed(ledger: &[String], changed: &[String]) -> (Vec<String>, Vec<String>) {
    changed.iter().cloned().partition(|p| ledger.contains(p))
}

/// D1 over the session's ledger file: unreadable ledger = nothing is the card's (all foreign).
pub fn wrapper_files(
    session_dir: &Path,
    wrapper_root: &str,
    since: u64,
    status: &str,
) -> (Vec<String>, Vec<String>) {
    let file = session_dir.join("write_ledger.jsonl");
    let text = std::fs::read_to_string(&file).unwrap_or_else(|e| {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::error!(file = %file.display(), error = %e, next = "no wrapper file is the card's", "work: write ledger unreadable");
        }
        String::new()
    });
    split_changed(
        &ledger_paths(&text, wrapper_root, since),
        &porcelain_paths(status),
    )
}
