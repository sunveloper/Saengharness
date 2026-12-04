// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! glob (list_directory and tree dropped 2026-10-27: glob and `ls` cover them).
//! Includes the micromatch subset glob relies on. Rules: docs/harness.md#tools.

use std::path::{Path, PathBuf};

use common::llm::ToolDef;
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use super::file_tree;
use super::{Tool, ToolCtx, ToolError, expected, invalid, log};
use crate::log::Level;

/// The handler's `max_results` when the agent reads files in windows (every headless agent).
pub const WINDOWED_GLOB_RESULTS: usize = 100;

/// A JSON object with keys in the given order (serde_json sorts keys; the output must not).
fn obj(pairs: &[(&str, Value)]) -> String {
    let body: Vec<String> = pairs
        .iter()
        .map(|(k, v)| format!("{}:{v}", Value::from(*k)))
        .collect();
    format!("{{{}}}", body.join(","))
}

fn error_message(text: String) -> Result<String, ToolError> {
    Ok(obj(&[("errorMessage", Value::String(text))]))
}

// ---- validation (Zod v4 default messages) ----

type Issues = Vec<(String, String)>;

/// Optional string: absent passes, anything else but a string (null included) is an issue.
fn opt_string(input: &Value, key: &str, issues: &mut Issues) -> Option<String> {
    match input.get(key) {
        None => None,
        Some(Value::String(s)) => Some(s.clone()),
        got => {
            issues.push((key.into(), expected("string", got)));
            None
        }
    }
}

fn req_string(input: &Value, key: &str, issues: &mut Issues) -> Option<String> {
    match input.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        got => {
            issues.push((key.into(), expected("string", got)));
            None
        }
    }
}

/// Optional integer within `[min, max]`; `positive` reports `>0` instead of `>=min`. Only the
/// first failing check is reported.
fn opt_int(
    input: &Value,
    key: &str,
    min: i64,
    max: Option<i64>,
    positive: bool,
    issues: &mut Issues,
) -> Option<i64> {
    let got = input.get(key)?;
    let Some(n) = got.as_f64() else {
        issues.push((key.into(), expected("number", Some(got))));
        return None;
    };
    let message = if n.fract() != 0.0 || !n.is_finite() {
        "Invalid input: expected int, received number".to_string()
    } else if n < min as f64 {
        if positive {
            "Too small: expected number to be >0".to_string()
        } else {
            format!("Too small: expected number to be >={min}")
        }
    } else if let Some(max) = max.filter(|m| n > *m as f64) {
        format!("Too big: expected number to be <={max}")
    } else {
        return Some(n as i64);
    };
    issues.push((key.into(), message));
    None
}

fn check(tool: &str, issues: Issues) -> Result<(), ToolError> {
    if issues.is_empty() {
        Ok(())
    } else {
        Err(invalid(tool, &issues, None))
    }
}

// ---- micromatch subset ----

/// Expands the first top-level `{a,b}` group (nested groups recurse); a group without a top-level
/// comma stays literal. No numeric ranges.
/// Past [`MAX_BRACE_ALTERNATIVES`] the whole pattern stays literal (WARN): `{a,b}` x 32 would be
/// 4 billion strings.
fn expand_braces(pattern: &str) -> Vec<String> {
    let mut out = Vec::new();
    if expand_into(pattern, &mut out) {
        return out;
    }
    log(
        Level::Warn,
        "glob: brace expansion over the cap, pattern kept literal",
        json!({"cap": MAX_BRACE_ALTERNATIVES}),
    );
    vec![pattern.to_string()]
}

const MAX_BRACE_ALTERNATIVES: usize = 4096;

/// `false` = the cap was hit; `out` is then partial.
fn expand_into(pattern: &str, out: &mut Vec<String>) -> bool {
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            '{' => {
                let (mut depth, mut commas, mut j) = (0, Vec::new(), i);
                while j < chars.len() {
                    match chars[j] {
                        '\\' => j += 1,
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        ',' if depth == 1 => commas.push(j),
                        _ => {}
                    }
                    j += 1;
                }
                if j < chars.len() && !commas.is_empty() {
                    let head: String = chars[..i].iter().collect();
                    let tail: String = chars[j + 1..].iter().collect();
                    let mut bounds = vec![i];
                    bounds.extend(&commas);
                    bounds.push(j);
                    return bounds.windows(2).all(|w| {
                        let alt: String = chars[w[0] + 1..w[1]].iter().collect();
                        expand_into(&format!("{head}{alt}{tail}"), out)
                    });
                }
            }
            _ => {}
        }
        i += 1;
    }
    if out.len() >= MAX_BRACE_ALTERNATIVES {
        return false;
    }
    out.push(pattern.to_string());
    true
}

/// `[...]` at `p[0]`: `(length, matches c)`, or `None` when unclosed (then `[` is literal).
fn class(p: &[char], c: char) -> Option<(usize, bool)> {
    let mut i = 1;
    let negate = matches!(p.get(1), Some('!' | '^'));
    if negate {
        i += 1;
    }
    let start = i;
    let mut hit = false;
    while i < p.len() {
        if p[i] == ']' && i > start {
            return Some((i + 1, hit != negate));
        }
        let lo = if p[i] == '\\' && i + 1 < p.len() {
            i += 1;
            p[i]
        } else {
            p[i]
        };
        if p.get(i + 1) == Some(&'-') && p.get(i + 2).is_some_and(|&h| h != ']') {
            hit |= (lo..=p[i + 2]).contains(&c);
            i += 3;
        } else {
            hit |= lo == c;
            i += 1;
        }
    }
    None
}

/// Memoised over (pattern index, name index): polynomial, never exponential backtracking.
fn match_segment(p: &[char], n: &[char]) -> bool {
    let mut memo = vec![None; (p.len() + 1) * (n.len() + 1)];
    segment_at(p, n, 0, 0, &mut memo)
}

fn segment_at(p: &[char], n: &[char], i: usize, j: usize, memo: &mut [Option<bool>]) -> bool {
    let key = i * (n.len() + 1) + j;
    if let Some(known) = memo[key] {
        return known;
    }
    let hit = match p.get(i) {
        None => j == n.len(),
        Some('*') => (j..=n.len()).any(|t| segment_at(p, n, i + 1, t, memo)),
        Some('?') => j < n.len() && segment_at(p, n, i + 1, j + 1, memo),
        Some('[') => match n.get(j).and_then(|&c| class(&p[i..], c)) {
            Some((len, hit)) => hit && segment_at(p, n, i + len, j + 1, memo),
            None if j == n.len() => false,
            None if class(&p[i..], n[j]).is_none() => {
                n[j] == '[' && segment_at(p, n, i + 1, j + 1, memo)
            }
            None => false,
        },
        Some('\\') if i + 1 < p.len() => {
            n.get(j) == Some(&p[i + 1]) && segment_at(p, n, i + 2, j + 1, memo)
        }
        Some(c) => n.get(j) == Some(c) && segment_at(p, n, i + 1, j + 1, memo),
    };
    memo[key] = Some(hit);
    hit
}

/// A name starting with `.` matches only a pattern segment starting with a literal `.`.
fn segment_matches(pattern: &str, name: &str) -> bool {
    if name.starts_with('.') && !pattern.starts_with('.') {
        return false;
    }
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    match_segment(&p, &n)
}

/// `**` spans zero or more segments, none of them dot-named. Memoised like [`match_segment`].
fn segments_match(p: &[&str], s: &[&str]) -> bool {
    let mut memo = vec![None; (p.len() + 1) * (s.len() + 1)];
    segments_at(p, s, 0, 0, &mut memo)
}

fn segments_at(p: &[&str], s: &[&str], i: usize, j: usize, memo: &mut [Option<bool>]) -> bool {
    let key = i * (s.len() + 1) + j;
    if let Some(known) = memo[key] {
        return known;
    }
    let hit = match p.get(i) {
        None => j == s.len(),
        Some(&"**") => {
            let mut hit = false;
            for t in j..=s.len() {
                if segments_at(p, s, i + 1, t, memo) {
                    hit = true;
                    break;
                }
                if s.get(t).is_some_and(|seg| seg.starts_with('.')) {
                    break;
                }
            }
            hit
        }
        Some(seg) => {
            j < s.len() && segment_matches(seg, s[j]) && segments_at(p, s, i + 1, j + 1, memo)
        }
    };
    memo[key] = Some(hit);
    hit
}

/// micromatch(list, pattern) with default options: case-sensitive, no basename matching, dotfiles
/// only by a literal `.`, a leading `!` negates, `./` stripped. Input order kept.
pub fn micromatch(list: &[String], pattern: &str) -> Vec<String> {
    let (negate, pattern) = match pattern.strip_prefix('!') {
        Some(rest) => (true, rest),
        None => (false, pattern),
    };
    let pattern = pattern.strip_prefix("./").unwrap_or(pattern);
    let alternatives: Vec<Vec<String>> = expand_braces(pattern)
        .iter()
        .map(|p| p.split('/').map(str::to_string).collect())
        .collect();
    list.iter()
        .filter(|path| {
            let segs: Vec<&str> = path.split('/').collect();
            let hit = alternatives.iter().any(|alt| {
                let alt: Vec<&str> = alt.iter().map(String::as_str).collect();
                segments_match(&alt, &segs)
            });
            hit != negate
        })
        .cloned()
        .collect()
}

// ---- glob ----

/// `glob`: files under `root` matching `pattern` (project-relative posix paths),
/// optionally under `cwd`, the list capped at `max_results`; `all_files` =
/// `ToolCtx::read_allow_all` (ignore files skipped, [`file_tree::project_file_tree_with`]).
/// Returns the result JSON.
pub fn glob_files(
    root: &Path,
    home: Option<&Path>,
    pattern: &str,
    cwd: Option<&str>,
    max_results: Option<usize>,
    all_files: bool,
) -> String {
    let all = file_tree::flatten(&file_tree::project_file_tree_with(
        root,
        home,
        file_tree::DEFAULT_MAX_FILES,
        all_files,
    ));
    let truncated = all.len() >= file_tree::DEFAULT_MAX_FILES;
    let cwd = cwd.filter(|c| !c.is_empty());
    let scoped: Vec<String> = match cwd {
        Some(c) => {
            let prefix = if c.ends_with('/') {
                c.to_string()
            } else {
                format!("{c}/")
            };
            all.into_iter()
                .filter(|f| f == c || f.starts_with(&prefix) || f == c.trim_end_matches('/'))
                .collect()
        }
        None => all,
    };
    let mut matches = micromatch(&scoped, pattern);
    let count = matches.len();
    let capped = max_results.filter(|&k| count > k);
    if capped.is_some() || truncated {
        log(
            Level::Info,
            "glob: result partial",
            json!({"pattern": pattern, "count": count, "cappedAt": capped, "scanTruncated": truncated}),
        );
    }
    if let Some(k) = capped {
        matches.truncate(k);
    }
    let mut message = format!("Found {count} file(s) matching pattern \"{pattern}\"");
    if let Some(c) = cwd {
        message.push_str(&format!(" in directory \"{c}\""));
    }
    if let Some(k) = capped {
        message.push_str(&format!(
            ". Showing the first {k}; narrow the pattern or set cwd to see the rest."
        ));
    }
    if truncated {
        message.push_str(&format!(
            ". Warning: the project scan hit its {}-file limit, so the deepest directories were not searched and this result may be incomplete. Narrow the search with cwd, or use run_terminal_command (find/dir) to check.",
            file_tree::DEFAULT_MAX_FILES
        ));
    }
    obj(&[
        ("files", Value::from(matches)),
        ("count", Value::from(count)),
        ("message", Value::String(message)),
    ])
}

pub struct Glob {
    pub home: Option<PathBuf>,
}

const GLOB_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

impl Tool for Glob {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "glob".into(),
            description: Some(
                "Example:\n<glob_params_example>\n{\n  \"pattern\": \"**/*.test.ts\"\n}\n</glob_params_example>\n\nPurpose: Search for files matching a glob pattern to discover files by name patterns rather than content.\nUse cases:\n- Find all files with a specific extension (e.g., \"*.js\", \"*.test.ts\")\n- Locate files in specific directories (e.g., \"src/**/*.ts\")\n- Find files with specific naming patterns (e.g., \"**/test_*.go\", \"**/*-config.json\")\n- Discover test files, configuration files, or other files with predictable naming\n\nGlob patterns support:\n- * matches any characters except /\n- ** matches any characters including /\n- ? matches a single character\n- [abc] matches one of the characters in brackets\n- {a,b} matches one of the comma-separated patterns\n\nThis tool is fast and works well for discovering files by name patterns.".into(),
            ),
            parameters: json!({
                "type": "object",
                "description": "Search for files matching a glob pattern. Returns matching file paths sorted by modification time.",
                "properties": {
                    "pattern": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Glob pattern to match files against (e.g., *.js, src/glob/*.ts, glob/test/glob/*.go)."
                    },
                    "cwd": {
                        "type": "string",
                        "description": "Optional working directory to search within, relative to project root. If not provided, searches from project root."
                    },
                    "max_results": {
                        "type": "integer",
                        "exclusiveMinimum": 0,
                        "description": "Maximum number of matching paths to return."
                    }
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            let mut issues = Vec::new();
            let pattern = req_string(&input, "pattern", &mut issues);
            if pattern.as_deref() == Some("") {
                issues.push(("pattern".into(), "Pattern cannot be empty".into()));
            }
            let cwd = opt_string(&input, "cwd", &mut issues);
            let max = opt_int(&input, "max_results", 1, None, true, &mut issues);
            check("glob", issues)?;
            let max = max.map_or(WINDOWED_GLOB_RESULTS, |n| n as usize);
            log(
                Level::Info,
                "glob",
                json!({"pattern": pattern, "cwd": cwd, "maxResults": max}),
            );
            // Walk + match are blocking work: off the runtime thread, bounded in time. On timeout
            // the blocking thread finishes in the background (scan capped at DEFAULT_MAX_FILES).
            let (root, home, all_files) = (ctx.cwd.clone(), self.home.clone(), ctx.read_allow_all);
            let job = tokio::task::spawn_blocking(move || {
                glob_files(
                    &root,
                    home.as_deref(),
                    &pattern.unwrap_or_default(), // silent-ok: pattern is required, check() above rejects a missing one
                    cwd.as_deref(),
                    Some(max),
                    all_files,
                )
            });
            match tokio::time::timeout(GLOB_TIMEOUT, job).await {
                Ok(Ok(result)) => Ok(result),
                Ok(Err(e)) => {
                    log(
                        Level::Error,
                        "glob: worker failed",
                        json!({"error": e.to_string()}),
                    );
                    error_message(format!("glob failed: {e}"))
                }
                // silent-ok: Elapsed carries nothing; the timeout is logged right below
                Err(_) => {
                    log(
                        Level::Warn,
                        "glob: timed out",
                        json!({"seconds": GLOB_TIMEOUT.as_secs()}),
                    );
                    error_message(format!(
                        "glob timed out after {} seconds; narrow the pattern or set cwd",
                        GLOB_TIMEOUT.as_secs()
                    ))
                }
            }
        })
    }
}
