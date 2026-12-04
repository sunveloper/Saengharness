//! Sloppy guard: scans the lines a backend turn added for
//! leftovers before the owner takes the turn as done — a TODO/FIXME/XXX marker, a debug
//! print/console.log/dbg! for that file's language, a Python bare `except:` + `pass`, and code
//! changed with no test file touched.
//!
//! Scoped: marker/debug/bare-except checks read source paths only (prose and data may quote a
//! marker); the missing-test check counts a narrower testable set; generated and vendored paths
//! are skipped. Attribution: lines dirty or untracked before the turn ([`capture_baseline`]) are
//! subtracted by content per file, so only this turn's lines count.
//!
//! Read-only git, no writes; any git failure reads as "no findings". The scan reports its
//! findings in the log ([`scan`], `sloppy-guard: diff scanned`); no owner notice is posted (owner
//! 2026-11-21). Doc: `docs/sloppy-guard.md`.

use common::process::GitOpts;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;

pub use common::codegraph::diff::iter_added_lines;

/// `{file: [(line, content)]}`, sorted by file.
pub type ByFile = BTreeMap<String, Vec<(usize, String)>>;
/// `{file: {line content: count}}` of the untracked source files.
pub type Untracked = BTreeMap<String, BTreeMap<String, usize>>;

const GIT_TIMEOUT: Duration = Duration::from_secs(20);
pub const MISSING_TESTS_MIN_ADDED_LINES: usize = 10;
/// The two files that must hold the strings the guard hunts for (it defines them, the tests feed
/// samples through). Exact names, never a convention: an opt-out is a reviewed code change.
pub const SELF_EXEMPT_BASENAMES: [&str; 2] = ["sloppy_guard.rs", "smoke_sloppy_guard.rs"];

const SOURCE_SUFFIXES: &[&str] = &[
    ".py", ".pyi", ".pyw", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".vue", ".svelte", ".go",
    ".rs", ".java", ".kt", ".kts", ".cs", ".rb", ".php", ".swift", ".c", ".h", ".cpp", ".hpp",
    ".cc", ".m", ".mm", ".sh", ".bash", ".zsh", ".ps1", ".psm1", ".sql", ".html", ".htm", ".css",
    ".scss", ".less",
];
const SOURCE_BASENAMES: &[&str] = &["makefile", "dockerfile", "rakefile", "justfile"];
const PYTHON: &[&str] = &[".py", ".pyi", ".pyw"];
const JS_HTML: &[&str] = &[
    ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".vue", ".svelte", ".html", ".htm",
];
const TESTABLE_SUFFIXES: &[&str] = &[
    ".py", ".ts", ".tsx", ".js", ".jsx", ".go", ".rs", ".java", ".cs",
];
const IGNORED_PATH_MARKS: &[&str] = &[
    "/node_modules/",
    "/vendor/",
    "/dist/",
    "/build/",
    "/out/",
    "/target/",
    "/.venv/",
    "/venv/",
    "/__pycache__/",
    "/site-packages/",
    "/migrations/",
    "/.next/",
    "/coverage/",
];
const IGNORED_NAME_SUFFIXES: &[&str] = &[
    ".min.js",
    ".min.css",
    ".bundle.js",
    ".js.map",
    ".css.map",
    "-lock.json",
    ".lock",
];
const TEST_DIR_MARKS: &[&str] = &["/tests/", "/test/", "/__tests__/", "/spec/"];
const TEST_NAME_INFIXES: &[&str] = &["_test.", ".test.", "_spec.", ".spec."];
const TEST_BASENAMES: &[&str] = &["conftest.py"];

static MARKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[#;]|//|/\*|<!--|\*)\s*(?:TODO|FIXME|XXX)\b|\b(?:TODO|FIXME|XXX):")
        .expect("marker regex")
});
static BARE_EXCEPT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^except(\s*:|\s+Exception\s*:)\s*$").expect("except regex"));
static DEBUG_PATTERNS: LazyLock<Vec<(Regex, &'static [&'static str])>> = LazyLock::new(|| {
    [
        (r"^\s*print\(", PYTHON),
        (r"^\s*console\.(?:log|debug|dir|trace)\(", JS_HTML),
        (r"^\s*debugger\b", JS_HTML),
        (r"^\s*dbg!\(", &[".rs"][..]),
        (r"^\s*fmt\.Print(?:ln|f)?\(", &[".go"][..]),
        (r"^\s*System\.out\.print", &[".java"][..]),
        (r"^\s*Console\.WriteLine\(", &[".cs"][..]),
        (r"^\s*(?:var_dump|dd)\(", &[".php"][..]),
    ]
    .into_iter()
    .map(|(re, suffixes)| (Regex::new(re).expect("debug regex"), suffixes))
    .collect()
});

/// Untracked-file read ceilings: files read per scan, bytes per file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_files: usize,
    pub max_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_files: 200,
            max_bytes: 512_000,
        }
    }
}

/// Repo state right before a backend runs: HEAD (None = no commit / not a repo), the working
/// diff already dirty, and the untracked source lines already present. An empty `untracked` is
/// the older 2-tuple form: "nothing untracked was known beforehand".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Baseline {
    pub head: Option<String>,
    pub working_diff: String,
    pub untracked: Untracked,
}

/// Read-only `git <args>` in `repo`: stdout as UTF-8 (lossy, untrimmed) whatever the exit code,
/// "" on spawn failure or after the 20 s timeout. Hidden window on Windows.
pub fn run_git(repo: &Path, args: &[&str]) -> String {
    let opts = GitOpts {
        timeout: Some(GIT_TIMEOUT),
        ..GitOpts::default()
    };
    match common::process::git(repo, args, &opts) {
        Ok(run) if run.exit_code.is_none() => {
            tracing::warn!(path = %repo.display(), args = ?args, reason = "git timed out", "sloppy-guard: git skipped");
            String::new()
        }
        Ok(run) => run.stdout,
        Err(e) => {
            tracing::warn!(path = %repo.display(), args = ?args, error = %e, reason = "git did not start", "sloppy-guard: git skipped");
            String::new()
        }
    }
}

fn head(repo: &Path) -> Option<String> {
    Some(run_git(repo, &["rev-parse", "HEAD"]).trim().to_owned()).filter(|h| !h.is_empty())
}

/// `(file, line, content)` for every line of every untracked source file (`git ls-files
/// --others --exclude-standard`): a new file is all added lines, and `git diff` never shows it.
pub fn untracked_added_lines(repo: &Path, limits: Limits) -> Vec<(String, usize, String)> {
    let listing = run_git(repo, &["ls-files", "--others", "--exclude-standard"]);
    let mut added = Vec::new();
    let mut files = 0;
    for rel in listing.lines().map(str::trim) {
        if rel.is_empty() || !is_source_path(rel) {
            continue;
        }
        if files >= limits.max_files {
            tracing::debug!(path = %repo.display(), max = limits.max_files, "sloppy-guard: untracked scan stopped");
            break;
        }
        let path = repo.join(rel);
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.len() > limits.max_bytes {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        files += 1;
        for (i, line) in String::from_utf8_lossy(&bytes).lines().enumerate() {
            added.push((rel.to_owned(), i + 1, line.to_owned()));
        }
    }
    added
}

fn untracked_signature(repo: &Path) -> Untracked {
    let mut counts = Untracked::new();
    for (file, _, content) in untracked_added_lines(repo, Limits::default()) {
        *counts.entry(file).or_default().entry(content).or_default() += 1;
    }
    counts
}

/// Snapshot right before the backend runs; pass it to [`scan`] / [`repo_changed_since`] after.
pub fn capture_baseline(repo: &Path) -> Baseline {
    Baseline {
        head: head(repo),
        working_diff: run_git(repo, &["diff"]),
        untracked: untracked_signature(repo),
    }
}

/// True unless the repo is provably untouched since `baseline`: same HEAD, nothing staged, same
/// working diff, same untracked files. No baseline or no HEAD = unknown = changed. For the
/// verify gate's skip (`verify_gate::SystemDeps::for_turn`).
pub fn repo_changed_since(repo: &Path, baseline: Option<&Baseline>) -> bool {
    let Some(baseline) = baseline else {
        return true;
    };
    if baseline.head.is_none() {
        return true;
    }
    head(repo) != baseline.head
        || !run_git(repo, &["diff", "--cached", "--name-only"])
            .trim()
            .is_empty()
        || run_git(repo, &["diff"]) != baseline.working_diff
        || untracked_signature(repo) != baseline.untracked
}

fn take(counts: &mut Untracked, file: &str, content: &str) -> bool {
    match counts.get_mut(file).and_then(|c| c.get_mut(content)) {
        Some(n) if *n > 0 => {
            *n -= 1;
            true
        }
        _ => false,
    }
}

/// `{file: [(line, content)]}` this turn added since `baseline`. A turn that committed is diffed
/// against the pre-run HEAD; lines dirty or untracked at baseline are subtracted by content per
/// file (line numbers shift, content usually does not).
pub fn added_lines_since(repo: &Path, baseline: &Baseline) -> ByFile {
    let post = head(repo);
    let diff = match (&baseline.head, &post) {
        (Some(pre), Some(post)) if pre != post => run_git(repo, &["diff", pre]),
        _ => run_git(repo, &["diff"]),
    };
    let mut dirty = Untracked::new();
    for (file, _, content) in iter_added_lines(&baseline.working_diff) {
        *dirty.entry(file).or_default().entry(content).or_default() += 1;
    }
    let tracked: Vec<_> = iter_added_lines(&diff)
        .into_iter()
        .filter(|(file, _, content)| !take(&mut dirty, file, content))
        .collect();
    let mut remaining = baseline.untracked.clone();
    let mut by_file = ByFile::new();
    for (file, line, content) in tracked
        .into_iter()
        .chain(untracked_added_lines(repo, Limits::default()))
    {
        if !take(&mut remaining, &file, &content) {
            by_file.entry(file).or_default().push((line, content));
        }
    }
    by_file
}

/// The job-end scan: every finding for what this turn added since `baseline`.
/// The path rules for the files this turn touched ; appended
/// to a sloppy-guard or verify-gate repair prompt.
pub fn touched_rules(repo: &Path, baseline: &Baseline) -> String {
    crate::path_rules::touched_rules(Some(repo), Some(baseline), |r, b| {
        Ok::<_, std::convert::Infallible>(added_lines_since(r, b).into_keys().collect())
    })
}

pub fn scan(repo: &Path, baseline: &Baseline) -> Vec<String> {
    let findings = findings_for_added_lines(&added_lines_since(repo, baseline));
    tracing::info!(path = %repo.display(), findings = findings.len(), "sloppy-guard: diff scanned");
    findings
}

fn clip(content: &str) -> String {
    common::text::clip_chars(content.trim(), 120).to_owned()
}

/// Every finding for a parsed `{file: [(line, content)]}` map; pure.
pub fn findings_for_added_lines(by_file: &ByFile) -> Vec<String> {
    let mut findings = Vec::new();
    for (file, entries) in by_file {
        if !is_source_path(file) {
            continue;
        }
        for (line, content) in entries {
            if MARKER.is_match(content) {
                findings.push(format!("{file}:{line}: {}", clip(content)));
            } else if debug_leftover_match(file, content) {
                findings.push(format!("{file}:{line}: debug leftover — {}", clip(content)));
            }
        }
        if ends_with_any(&file.to_lowercase(), PYTHON) {
            let by_line: BTreeMap<usize, &str> =
                entries.iter().map(|(n, c)| (*n, c.as_str())).collect();
            for (line, content) in entries {
                if BARE_EXCEPT.is_match(content.trim())
                    && by_line.get(&(line + 1)).is_some_and(|n| n.trim() == "pass")
                {
                    findings.push(format!(
                        "{file}:{line}-{}: bare except swallowed with pass",
                        line + 1
                    ));
                }
            }
        }
    }
    findings.extend(missing_tests_finding(by_file));
    findings
}

fn ends_with_any(s: &str, suffixes: &[&str]) -> bool {
    suffixes.iter().any(|x| s.ends_with(x))
}

/// `("/" + forward-slash path, lowercased basename)`: `a\b.rs` and `a/b.rs` classify the same,
/// and `/tests/` matches a top-level `tests/` too.
fn normalized(path: &str) -> (String, String) {
    let path = format!("/{}", path.replace('\\', "/").trim_start_matches('/'));
    let base = path.rsplit('/').next().unwrap_or("").to_lowercase();
    (path, base)
}

/// Generated, vendored or machine-written: every check skips it.
pub fn is_ignored_path(path: &str) -> bool {
    let (normalized, base) = normalized(path);
    let lower = normalized.to_lowercase();
    IGNORED_PATH_MARKS.iter().any(|m| lower.contains(m))
        || ends_with_any(&base, IGNORED_NAME_SUFFIXES)
}

/// Source only: `.md`, `.json`, `.txt`, `.toml` are prose or data, where a marker is content.
pub fn is_source_path(path: &str) -> bool {
    if is_ignored_path(path) {
        return false;
    }
    let (_, base) = normalized(path);
    if SELF_EXEMPT_BASENAMES.contains(&base.as_str()) {
        return false;
    }
    ends_with_any(&base, SOURCE_SUFFIXES)
        || SOURCE_BASENAMES
            .iter()
            .any(|name| base == *name || base.starts_with(&format!("{name}.")))
}

/// Whether `content` is a debug call left in, for this file's language.
pub fn debug_leftover_match(path: &str, content: &str) -> bool {
    let (_, base) = normalized(path);
    DEBUG_PATTERNS
        .iter()
        .any(|(re, suffixes)| ends_with_any(&base, suffixes) && re.is_match(content))
}

/// A test file, by directory or by filename shape.
pub fn is_test_path(path: &str) -> bool {
    let (normalized, base) = normalized(path);
    let lower = normalized.to_lowercase();
    TEST_DIR_MARKS.iter().any(|m| lower.contains(m))
        || TEST_BASENAMES.contains(&base.as_str())
        || base.starts_with("test_")
        || base.starts_with("test.")
        || TEST_NAME_INFIXES.iter().any(|i| base.contains(i))
}

/// "Code changed, no test touched": at least [`MISSING_TESTS_MIN_ADDED_LINES`] added lines in
/// testable, non-test, non-generated files and no test path touched at all.
pub fn missing_tests_finding(by_file: &ByFile) -> Option<String> {
    if by_file.keys().any(|p| is_test_path(p)) {
        return None;
    }
    let code: Vec<&String> = by_file
        .keys()
        .filter(|p| {
            ends_with_any(&p.to_lowercase(), TESTABLE_SUFFIXES)
                && !is_test_path(p)
                && !is_ignored_path(p)
        })
        .collect();
    let added: usize = code.iter().map(|p| by_file[*p].len()).sum();
    if code.is_empty() || added < MISSING_TESTS_MIN_ADDED_LINES {
        return None;
    }
    let listed: Vec<&str> = code.iter().take(5).map(|p| p.as_str()).collect();
    let more = if code.len() > 5 {
        format!(" (+{} more)", code.len() - 5)
    } else {
        String::new()
    };
    Some(format!(
        "no test file was added or updated for {added} new code lines in: {}{more}",
        listed.join(", ")
    ))
}
