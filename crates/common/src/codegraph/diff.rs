//! Job-diff wrapper over [`super::changed_symbol_callers`]: which lines did THIS job add since a
//! pre-run baseline, and which callers did a changed signature leave behind.
//!
//! Tracked files only: untracked files are not read (a new file has no "before" anyway).

use std::collections::HashMap;
use std::path::Path;

use crate::repo_identity::{Git, SystemGit};

use super::{Settings, changed_symbol_callers, has_indexable_suffix, index_repo, rel};

/// Repo state right before a backend runs: HEAD (None = no commit / not a repo) and the
/// working-tree diff already dirty at that point.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Baseline {
    pub head: Option<String>,
    pub working_diff: String,
}

fn git(repo: &Path, args: &[&str]) -> String {
    SystemGit::default()
        .run(&repo.to_string_lossy(), args)
        .unwrap_or_default() // silent-ok: Git::run returns Option (missing git, non-repo are normal; SystemGit logs timeouts); empty output is the fallback
}

fn head(repo: &Path) -> Option<String> {
    Some(git(repo, &["rev-parse", "HEAD"]).trim().to_string()).filter(|h| !h.is_empty())
}

/// Snapshot taken before the run; pass it to [`caller_findings`] / [`scan_job_diff`] after.
pub fn capture_baseline(repo: &Path) -> Baseline {
    Baseline {
        head: head(repo),
        working_diff: git(repo, &["diff"]),
    }
}

/// `(file, new_lineno, content)` for every `+` line of a unified diff. Line numbers follow the
/// `@@ -a,b +c,d @@` hunk headers; file headers and `diff --git` / `index` lines are skipped.
pub fn iter_added_lines(diff: &str) -> Vec<(String, usize, String)> {
    let mut out = Vec::new();
    let mut file = String::new();
    let mut line_no: Option<usize> = None;
    for line in diff.lines() {
        if let Some(path) = line.strip_prefix("+++ ") {
            let path = path.trim();
            file = path.strip_prefix("b/").unwrap_or(path).to_string();
            continue;
        }
        if line.starts_with("--- ") || line.starts_with("diff --git") || line.starts_with("index ")
        {
            continue;
        }
        if let Some(start) = hunk_start(line) {
            line_no = Some(start);
            continue;
        }
        let Some(n) = line_no.as_mut() else {
            continue;
        };
        if let Some(content) = line.strip_prefix('+') {
            out.push((file.clone(), *n, content.to_string()));
            *n += 1;
        } else if !line.starts_with('-') {
            *n += 1;
        }
    }
    out
}

/// New-side start line of a `@@ -a,b +c,d @@` header.
fn hunk_start(line: &str) -> Option<usize> {
    let rest = line.strip_prefix("@@ -")?;
    let plus = rest.split_once(" +")?.1;
    let digits: String = plus.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// `{file: [(lineno, content)]}` for lines this job added since `baseline`. A job that
/// committed is diffed against the pre-run HEAD; lines already dirty at baseline are subtracted
/// by content per file (line numbers shift, content usually does not).
pub fn added_lines_since(repo: &Path, baseline: &Baseline) -> Vec<(String, Vec<(usize, String)>)> {
    let post = head(repo);
    let diff = match (&baseline.head, &post) {
        (Some(pre), Some(post)) if pre != post => git(repo, &["diff", pre]),
        _ => git(repo, &["diff"]),
    };
    let mut seen: HashMap<(String, String), usize> = HashMap::new();
    for (file, _, content) in iter_added_lines(&baseline.working_diff) {
        *seen.entry((file, content)).or_default() += 1;
    }
    let mut by_file: Vec<(String, Vec<(usize, String)>)> = Vec::new();
    for (file, line_no, content) in iter_added_lines(&diff) {
        if let Some(n) = seen.get_mut(&(file.clone(), content.clone()))
            && *n > 0
        {
            *n -= 1;
            continue;
        }
        match by_file.iter_mut().find(|(f, _)| *f == file) {
            Some((_, hits)) => hits.push((line_no, content)),
            None => by_file.push((file, vec![(line_no, content)])),
        }
    }
    by_file
}

/// Signature-change findings for what this job changed since `baseline`. Empty without a
/// pre-run commit (no "before" to compare), without indexable changes, or when the index is
/// incomplete. Blocking: git plus a re-index.
pub fn caller_findings(repo: &Path, baseline: &Baseline, settings: &Settings) -> Vec<String> {
    let Some(pre) = baseline.head.as_deref() else {
        return Vec::new();
    };
    let by_file: Vec<_> = added_lines_since(repo, baseline)
        .into_iter()
        .filter(|(path, _)| !path.is_empty() && has_indexable_suffix(&rel(path)))
        .collect();
    if by_file.is_empty() || !index_repo(repo, settings.timeout_s, settings.max_files).complete {
        return Vec::new();
    }
    let before: HashMap<String, String> = by_file
        .iter()
        .filter_map(|(path, _)| {
            let rel = rel(path);
            let source = git(repo, &["show", &format!("{pre}:{rel}")]);
            (!source.is_empty()).then_some((rel, source))
        })
        .collect();
    changed_symbol_callers(repo, &by_file, Some(&before))
}

/// The job-end diff scan: [`caller_findings`] when the code graph is on, else nothing.
pub fn scan_job_diff(repo: &Path, baseline: &Baseline, settings: &Settings) -> Vec<String> {
    if !settings.enabled {
        return Vec::new();
    }
    let findings = caller_findings(repo, baseline, settings);
    tracing::info!(path = %repo.display(), findings = findings.len(), "codegraph: diff scanned");
    findings
}
