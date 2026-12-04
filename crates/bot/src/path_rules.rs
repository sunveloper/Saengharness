//! Path-scoped rules for fix rounds (M6.5). Doc:
//! `docs/preferences.md` ("Path rules").
//!
//! A markdown file in the target repo under `docs/**/*.md` or `.claude/rules/*.md` may declare
//! the files it governs in front matter (`paths:` block or inline list). When a job's diff
//! touches a matching file and the bot sends a fix-round prompt, the matching rules are appended
//! to that prompt ([`touched_rules`]). No YAML library: a line parser; globs go through a regex
//! because `*` must not cross `/`. Blocking (filesystem).

use std::fs;
use std::path::Path;

use regex::Regex;

/// Rule files larger than this are skipped: the block is capped anyway.
const MAX_RULE_FILE_BYTES: u64 = 200_000;
/// [`rules_block`]'s cap in [`rules_for_job`].
pub const BLOCK_MAX_CHARS: usize = 3000;
const HEADER: &str = "## Rules for the files you touched\n\nThese repo rules apply to the files this job changed. Follow them while fixing.";

/// Forward slashes, no leading `./`.
fn norm(path: &str) -> String {
    let mut p = path.replace('\\', "/");
    while let Some(rest) = p.strip_prefix("./") {
        p = rest.to_owned();
    }
    p
}

/// One path glob as an anchored regex: `**/` spans whole directories, `**` everything after,
/// `*` and `?` stay inside one segment.
fn glob_regex(glob: &str) -> Option<Regex> {
    let mut out = String::from("^");
    let mut rest = glob;
    while let Some(c) = rest.chars().next() {
        let step = if rest.starts_with("**/") {
            out.push_str("(?:[^/]+/)*");
            3
        } else if rest.starts_with("**") {
            out.push_str(".*");
            2
        } else if c == '*' {
            out.push_str("[^/]*");
            1
        } else if c == '?' {
            out.push_str("[^/]");
            1
        } else {
            out.push_str(&regex::escape(&c.to_string()));
            c.len_utf8()
        };
        rest = &rest[step..];
    }
    out.push('$');
    Regex::new(&out).ok()
}

fn unquote(s: &str) -> &str {
    s.trim().trim_matches(|c| c == '"' || c == '\'')
}

/// The `paths:` globs and the body of a rule file; `(vec![], text)` unchanged when there is no
/// closed front matter (first line `---`, a later `---` line) or no non-empty `paths:` key. A
/// leading UTF-8 BOM is skipped (Windows editors write one).
pub fn parse_front_matter(text: &str) -> (Vec<String>, String) {
    let unchanged = || (Vec::new(), text.to_owned());
    let lines: Vec<&str> = text
        .strip_prefix('\u{FEFF}')
        .unwrap_or(text)
        .lines()
        .collect();
    if lines.first().is_none_or(|l| l.trim() != "---") {
        return unchanged();
    }
    let Some(close) = (1..lines.len()).find(|&i| lines[i].trim() == "---") else {
        return unchanged();
    };
    let mut globs = Vec::new();
    let mut in_block = false;
    for line in &lines[1..close] {
        let stripped = line.trim();
        if let Some(inline) = stripped.strip_prefix("paths:") {
            let inline = inline.trim();
            in_block = inline.is_empty();
            let inline = inline
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(inline);
            globs.extend(
                inline
                    .split(',')
                    .map(unquote)
                    .filter(|g| !g.is_empty())
                    .map(str::to_owned),
            );
            continue;
        }
        match stripped.strip_prefix("- ") {
            Some(item) if in_block => {
                let glob = unquote(item);
                if !glob.is_empty() {
                    globs.push(glob.to_owned());
                }
            }
            // A different key ends an open block list.
            _ if !stripped.is_empty() => in_block = false,
            _ => {}
        }
    }
    if globs.is_empty() {
        return unchanged();
    }
    (globs, lines[close + 1..].join("\n").trim().to_owned())
}

/// `path` matches `glob`, both normalised (forward slashes, no leading `./`); an empty side never
/// matches.
pub fn path_matches(path: &str, glob: &str) -> bool {
    let (p, g) = (norm(path), norm(glob));
    !p.is_empty() && !g.is_empty() && glob_regex(&g).is_some_and(|re| re.is_match(&p))
}

fn is_md(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

fn walk_md(dir: &Path, repo: &Path, recursive: bool, found: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if recursive {
                walk_md(&path, repo, true, found);
            }
        } else if is_md(&path)
            && let Ok(rel) = path.strip_prefix(repo)
        {
            found.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// Repo-relative forward-slash paths of every rule file, sorted: `docs/**/*.md` and
/// `.claude/rules/*.md` (not deeper). Missing or unreadable directories are skipped.
pub fn find_rule_files(repo: &Path) -> Vec<String> {
    let mut found = Vec::new();
    walk_md(&repo.join("docs"), repo, true, &mut found);
    walk_md(&repo.join(".claude").join("rules"), repo, false, &mut found);
    found.sort();
    found.dedup();
    found
}

/// `(rule file, body)` for every rule whose globs match any touched path. Files over 200,000
/// bytes, unreadable ones (read lossily) and ones without `paths:` never match.
pub fn matching_rules(repo: &Path, touched: &[String]) -> Vec<(String, String)> {
    let mut rules = Vec::new();
    for rel in find_rule_files(repo) {
        let full = repo.join(&rel);
        if fs::metadata(&full).map_or(true, |m| m.len() > MAX_RULE_FILE_BYTES) {
            continue;
        }
        let Ok(bytes) = fs::read(&full) else {
            continue;
        };
        let (globs, body) = parse_front_matter(&String::from_utf8_lossy(&bytes));
        if touched
            .iter()
            .any(|t| globs.iter().any(|g| path_matches(t, g)))
        {
            rules.push((rel, body));
        }
    }
    rules
}

/// The fix-round block, at most `max_chars` characters; `""` for no rules. The first rule that
/// does not fit whole is cut with `…` and ends the block.
pub fn rules_block(rules: &[(String, String)], max_chars: usize) -> String {
    if rules.is_empty() {
        return String::new();
    }
    let mut block = HEADER.to_owned();
    for (rel, body) in rules {
        let body = body.trim();
        let header = format!("\n\n### {rel}\n");
        let used = block.chars().count() + header.chars().count();
        if used + body.chars().count() <= max_chars {
            block.push_str(&header);
            block.push_str(body);
            continue;
        }
        // 1 for the `…`.
        if let Some(budget) = max_chars.checked_sub(used + 1).filter(|b| *b > 0) {
            block.push_str(&header);
            block.extend(body.chars().take(budget));
            block.push('…');
        }
        break;
    }
    block
}

/// The rules block for one job's fix-round prompt; `""` with no repo or no touched files.
pub fn rules_for_job(repo: Option<&Path>, touched: &[String]) -> String {
    let Some(repo) = repo.filter(|r| !r.as_os_str().is_empty()) else {
        return String::new();
    };
    if touched.is_empty() {
        return String::new();
    }
    let rules = matching_rules(repo, touched);
    if !rules.is_empty() {
        tracing::info!(
            repo = %repo.display(),
            touched = touched.len(),
            count = rules.len(),
            "path-rules: matched"
        );
    }
    rules_block(&rules, BLOCK_MAX_CHARS)
}

/// The fix-round wiring: the rules for the files changed
/// since `baseline`. `added` lists those files (the sloppy guard's added-lines scan, M6.7); it
/// is never called without a repo and a baseline, and its error gives `""`.
pub fn touched_rules<B, E: std::fmt::Display>(
    repo: Option<&Path>,
    baseline: Option<&B>,
    added: impl FnOnce(&Path, &B) -> Result<Vec<String>, E>,
) -> String {
    let (Some(repo), Some(baseline)) = (repo, baseline) else {
        return String::new();
    };
    match added(repo, baseline) {
        Ok(mut touched) => {
            touched.sort();
            touched.dedup();
            rules_for_job(Some(repo), &touched)
        }
        Err(error) => {
            tracing::warn!(repo = %repo.display(), %error, "path-rules: touched files unknown; no rules");
            String::new()
        }
    }
}
