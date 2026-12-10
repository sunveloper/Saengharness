// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! `code_search`: ripgrep-style search over the project, in-process via the ripgrep crates
//! (`grep-regex`, `grep-searcher`, `ignore`) instead of a vendored `rg` binary.
//! Rules: docs/harness.md#tools.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::llm::ToolDef;
use futures_util::future::BoxFuture;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkMatch};
use ignore::WalkBuilder;
use ignore::overrides::OverrideBuilder;
use ignore::types::TypesBuilder;
use serde_json::{Value, json};

use super::files::is_read_allowed;
use super::ignore::{IgnoreCache, is_env_template, is_sensitive_env};
use super::terminal::{char_len, head_chars, obj};
use super::{Tool, ToolCtx, ToolError, expected, invalid, log, paths};
use crate::log::Level;

const TOOL: &str = "code_search";
/// Hidden dirs searched even though rg skips hidden files by default.
pub const INCLUDED_HIDDEN_DIRS: [&str; 6] = [
    ".agents",
    ".claude",
    ".github",
    ".gitlab",
    ".circleci",
    ".husky",
];

/// Walked files over this size are not searched (= `read_files`' 10 MB cap,
/// `files::MAX_FILE_BYTES`); the file a `cwd` names is exempt.
pub const MAX_WALKED_FILE_BYTES: u64 = 10 * 1024 * 1024;

/// Defaults: 250 matches overall, 20 000 output chars, 10 s.
#[derive(Debug, Clone, Copy)]
pub struct SearchLimits {
    pub global_max_results: usize,
    pub max_output_len: usize,
    pub timeout: Duration,
}

impl Default for SearchLimits {
    fn default() -> Self {
        Self {
            global_max_results: 250,
            max_output_len: 20_000,
            timeout: Duration::from_secs(10),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchArgs {
    pub pattern: String,
    pub flags: Option<String>,
    pub cwd: Option<String>,
    pub max_results: usize,
}

/// Zod-equivalent validation of the tool input.
pub fn parse_args(input: &Value) -> Result<SearchArgs, ToolError> {
    let mut issues: Vec<(String, String)> = Vec::new();
    let pattern = match input.get("pattern") {
        Some(Value::String(s)) if s.is_empty() => {
            issues.push(("pattern".into(), "Pattern cannot be empty".into()));
            String::new()
        }
        Some(Value::String(s)) => s.clone(),
        other => {
            issues.push(("pattern".into(), expected("string", other)));
            String::new()
        }
    };
    let mut optional_string = |key: &str| match input.get(key) {
        None => None,
        Some(Value::String(s)) => Some(s.clone()),
        other => {
            issues.push((key.into(), expected("string", other)));
            None
        }
    };
    // Lenient aliases (owner 2026-10-30, live misses): `flag` = `flags`, `path` = `cwd` (a folder
    // or the one file searched), `context: N` = `-C N`. The real key wins.
    let mut flags = optional_string("flags").or_else(|| optional_string("flag"));
    let cwd = optional_string("cwd").or_else(|| optional_string("path"));
    if let Some(n) = input.get("context").and_then(Value::as_u64) {
        flags = Some(match flags.take() {
            Some(given) => format!("{given} -C {n}"),
            None => format!("-C {n}"),
        });
    }
    let max_results = match input.get("maxResults") {
        None => 15,
        Some(Value::Number(n)) => match n.as_f64() {
            Some(f) if f.fract() != 0.0 => {
                issues.push((
                    "maxResults".into(),
                    "Invalid input: expected int, received number".into(),
                ));
                0
            }
            Some(f) if f <= 0.0 => {
                issues.push((
                    "maxResults".into(),
                    "Too small: expected number to be >0".into(),
                ));
                0
            }
            Some(f) => f as usize,
            None => 0,
        },
        other => {
            issues.push(("maxResults".into(), expected("number", other)));
            0
        }
    };
    if !issues.is_empty() {
        return Err(invalid(TOOL, &issues, None));
    }
    Ok(SearchArgs {
        pattern,
        flags,
        cwd,
        max_results,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Case {
    #[default]
    Sensitive,
    Insensitive,
    Smart,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Mode {
    #[default]
    Lines,
    FilesWithMatches,
    Count,
}

/// The rg flags this port understands.
#[derive(Debug, Default)]
struct RgOpts {
    case: Case,
    word: bool,
    fixed: bool,
    invert: bool,
    whole_line: bool,
    multiline: bool,
    after: Option<usize>,
    before: Option<usize>,
    context: Option<usize>,
    /// (glob, case-insensitive)
    globs: Vec<(String, bool)>,
    /// (type name, negated)
    types: Vec<(String, bool)>,
    max_count: Option<u64>,
    max_depth: Option<usize>,
    hidden: bool,
    no_ignore: bool,
    no_ignore_vcs: bool,
    follow: bool,
    mode: Mode,
}

/// Token split: on single spaces, empties dropped, one leading/trailing quote stripped.
pub fn split_flags(flags: &str) -> Vec<String> {
    flags
        .split(' ')
        .filter(|t| !t.is_empty())
        .map(|t| {
            let t = t.strip_prefix(['"', '\'']).unwrap_or(t);
            t.strip_suffix(['"', '\'']).unwrap_or(t).to_string()
        })
        .collect()
}

fn number<T: std::str::FromStr>(flag: &str, value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("invalid value '{value}' for {flag}: expected a number"))
}

impl RgOpts {
    fn parse(tokens: &[String]) -> Result<Self, String> {
        let mut o = RgOpts::default();
        let mut unrestricted = 0;
        let mut it = tokens.iter();
        while let Some(token) = it.next() {
            if let Some(long) = token.strip_prefix("--") {
                let (name, inline) = match long.split_once('=') {
                    Some((n, v)) => (n, Some(v.to_string())),
                    None => (long, None),
                };
                let flag = format!("--{name}");
                let mut value = || {
                    inline
                        .clone()
                        .or_else(|| it.next().cloned())
                        .ok_or_else(|| format!("flag {flag} requires a value"))
                };
                match name {
                    "glob" => o.globs.push((value()?, false)),
                    "iglob" => o.globs.push((value()?, true)),
                    "type" => o.types.push((value()?, false)),
                    "type-not" => o.types.push((value()?, true)),
                    "after-context" => o.after = Some(number(&flag, &value()?)?),
                    "before-context" => o.before = Some(number(&flag, &value()?)?),
                    "context" => o.context = Some(number(&flag, &value()?)?),
                    "max-count" => o.max_count = Some(number(&flag, &value()?)?),
                    "max-depth" | "maxdepth" => o.max_depth = Some(number(&flag, &value()?)?),
                    "ignore-case" => o.case = Case::Insensitive,
                    "case-sensitive" => o.case = Case::Sensitive,
                    "smart-case" => o.case = Case::Smart,
                    "word-regexp" => o.word = true,
                    "fixed-strings" => o.fixed = true,
                    "invert-match" => o.invert = true,
                    "line-regexp" => o.whole_line = true,
                    "multiline" => o.multiline = true,
                    "hidden" => o.hidden = true,
                    "no-ignore" => o.no_ignore = true,
                    "no-ignore-vcs" => o.no_ignore_vcs = true,
                    "follow" => o.follow = true,
                    "files-with-matches" => o.mode = Mode::FilesWithMatches,
                    "count" => o.mode = Mode::Count,
                    "unrestricted" => unrestricted += 1,
                    "line-number" | "no-line-number" | "no-heading" | "heading"
                    | "with-filename" | "no-filename" | "json" | "no-config" | "color"
                    | "colors" | "binary" | "no-messages" | "recursive" => {}
                    "only-matching" => return Err(ONLY_MATCHING_ERR.into()),
                    _ => return Err(format!("unrecognized flag {flag}")),
                }
                continue;
            }
            let Some(shorts) = token.strip_prefix('-').filter(|s| !s.is_empty()) else {
                return Err(format!(
                    "unexpected argument '{token}': only flags are supported, put the pattern in `pattern`"
                ));
            };
            let chars: Vec<char> = shorts.chars().collect();
            let mut i = 0;
            while i < chars.len() {
                let c = chars[i];
                i += 1;
                if "ABCgtTmd".contains(c) {
                    let flag = format!("-{c}");
                    let attached: String = chars[i..].iter().collect();
                    i = chars.len();
                    let value = if attached.is_empty() {
                        it.next()
                            .cloned()
                            .ok_or_else(|| format!("flag {flag} requires a value"))?
                    } else {
                        attached
                    };
                    match c {
                        'A' => o.after = Some(number(&flag, &value)?),
                        'B' => o.before = Some(number(&flag, &value)?),
                        'C' => o.context = Some(number(&flag, &value)?),
                        'g' => o.globs.push((value, false)),
                        't' => o.types.push((value, false)),
                        'T' => o.types.push((value, true)),
                        'm' => o.max_count = Some(number(&flag, &value)?),
                        _ => o.max_depth = Some(number(&flag, &value)?),
                    }
                    continue;
                }
                match c {
                    'i' => o.case = Case::Insensitive,
                    's' => o.case = Case::Sensitive,
                    'S' => o.case = Case::Smart,
                    'w' => o.word = true,
                    'F' => o.fixed = true,
                    'v' => o.invert = true,
                    'x' => o.whole_line = true,
                    'U' => o.multiline = true,
                    'L' => o.follow = true,
                    'l' => o.mode = Mode::FilesWithMatches,
                    'c' => o.mode = Mode::Count,
                    'u' => unrestricted += 1,
                    'n' | 'N' | 'H' | 'I' | 'r' => {}
                    'o' => return Err(ONLY_MATCHING_ERR.into()),
                    'P' => return Err("PCRE2 is not available in this build of ripgrep.".into()),
                    _ => return Err(format!("unrecognized flag -{c}")),
                }
            }
        }
        if unrestricted >= 1 {
            o.no_ignore = true;
        }
        if unrestricted >= 2 {
            o.hidden = true;
        }
        Ok(o)
    }

    fn matcher(&self, pattern: &str) -> Result<RegexMatcher, String> {
        let mut b = RegexMatcherBuilder::new();
        b.case_insensitive(self.case == Case::Insensitive)
            .case_smart(self.case == Case::Smart)
            .word(self.word)
            .fixed_strings(self.fixed)
            .whole_line(self.whole_line);
        if self.multiline {
            b.multi_line(true);
        } else {
            b.line_terminator(Some(b'\n'));
        }
        b.build(pattern).map_err(|e| e.to_string())
    }

    fn searcher(&self, binary: BinaryDetection) -> Searcher {
        let lines = self.mode == Mode::Lines;
        SearcherBuilder::new()
            .line_number(true)
            .invert_match(self.invert)
            .multi_line(self.multiline)
            .after_context(if lines {
                self.after.or(self.context).unwrap_or(0)
            } else {
                0
            })
            .before_context(if lines {
                self.before.or(self.context).unwrap_or(0)
            } else {
                0
            })
            .max_matches(self.max_count)
            .binary_detection(binary)
            .build()
    }

    fn walker(&self, root: &Path, spawn_cwd: &Path) -> Result<WalkBuilder, String> {
        let mut w = WalkBuilder::new(root);
        let vcs = !(self.no_ignore || self.no_ignore_vcs);
        w.hidden(!self.hidden)
            .ignore(!self.no_ignore)
            .parents(!self.no_ignore)
            .git_ignore(vcs)
            .git_global(vcs)
            .git_exclude(vcs)
            .follow_links(self.follow)
            .max_depth(self.max_depth)
            // A walked file `read_files` could not open anyway is not searched (owner 2026-11-16,
            // guards off): a GB-sized text file would eat the whole budget. Like rg's
            // `--max-filesize`, a path given as the root (depth 0) is exempt.
            .max_filesize(Some(MAX_WALKED_FILE_BYTES))
            .sort_by_file_name(|a, b| a.cmp(b));
        if !self.no_ignore {
            w.add_custom_ignore_filename(".rgignore");
        }
        if !self.globs.is_empty() {
            let mut ob = OverrideBuilder::new(spawn_cwd);
            for (glob, ci) in &self.globs {
                ob.case_insensitive(*ci).map_err(|e| e.to_string())?;
                ob.add(glob).map_err(|e| e.to_string())?;
            }
            w.overrides(ob.build().map_err(|e| e.to_string())?);
        }
        if !self.types.is_empty() {
            let mut tb = TypesBuilder::new();
            tb.add_defaults();
            for (name, negated) in &self.types {
                if *negated {
                    tb.negate(name);
                } else {
                    tb.select(name);
                }
            }
            w.types(tb.build().map_err(|e| e.to_string())?);
        }
        Ok(w)
    }
}

/// Collected results, shared between the blocking search and the timeout path.
#[derive(Default)]
struct State {
    order: Vec<String>,
    groups: HashMap<String, Vec<String>>,
    counts: HashMap<String, usize>,
    limited: HashSet<String>,
    matches: usize,
    estimated: usize,
    any_match: bool,
    had_error: bool,
    stderr: String,
    /// Set when a global limit stopped the search: the bracketed reason.
    early_stop: Option<String>,
}

impl State {
    fn group(&mut self, file: &str) -> &mut Vec<String> {
        if !self.groups.contains_key(file) {
            self.order.push(file.to_string());
            self.counts.insert(file.to_string(), 0);
        }
        self.groups.entry(file.to_string()).or_default()
    }

    fn stderr_line(&mut self, line: String, cap: usize) {
        self.had_error = true;
        if char_len(&self.stderr) < cap {
            self.stderr.push_str(&line);
            self.stderr.push('\n');
            self.stderr = head_chars(&self.stderr, cap).to_string();
        }
    }

    /// The kept lines, files in first-seen order.
    fn raw(&self) -> String {
        self.order
            .iter()
            .flat_map(|f| self.groups[f].iter().cloned())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

struct FileSink<'a> {
    file: &'a str,
    state: &'a Mutex<State>,
    cancel: &'a AtomicBool,
    max_results: usize,
    limits: &'a SearchLimits,
    mode: Mode,
    count: usize,
}

impl FileSink<'_> {
    /// Stdout handler for one `match`/`context` event; false stops the search.
    fn push(&mut self, is_match: bool, line: Option<u64>, bytes: &[u8]) -> bool {
        let text = String::from_utf8_lossy(bytes);
        let text = text
            .strip_suffix('\n')
            .map(|t| t.strip_suffix('\r').unwrap_or(t))
            .unwrap_or(&text);
        let formatted = format!("{}:{}:{text}", self.file, line.unwrap_or(0));
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.group(self.file);
        if is_match && st.counts[self.file] >= self.max_results {
            st.limited.insert(self.file.to_string());
            return true;
        }
        st.estimated += char_len(&formatted) + 1;
        st.group(self.file).push(formatted);
        if is_match {
            *st.counts.get_mut(self.file).expect("group created") += 1;
            st.matches += 1;
            if st.matches >= self.limits.global_max_results
                || st.estimated >= self.limits.max_output_len
            {
                st.early_stop = Some(if st.matches >= self.limits.global_max_results {
                    format!(
                        "[Global limit of {} results reached.]",
                        self.limits.global_max_results
                    )
                } else {
                    "[Output size limit reached.]".to_string()
                });
                self.cancel.store(true, Ordering::SeqCst);
                return false;
            }
        }
        true
    }

    /// `-l` / `-c` summary line (`--json` cannot do these; rg's plain output shape).
    fn finish(&self) {
        if self.count == 0 || self.mode == Mode::Lines {
            return;
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let line = match self.mode {
            Mode::Count => format!("{}:{}", self.file, self.count),
            _ => self.file.to_string(),
        };
        st.matches += self.count;
        st.group(self.file).push(line);
    }
}

impl Sink for FileSink<'_> {
    type Error = std::io::Error;

    fn matched(&mut self, _: &Searcher, mat: &SinkMatch<'_>) -> Result<bool, Self::Error> {
        if self.cancel.load(Ordering::SeqCst) {
            return Ok(false);
        }
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .any_match = true;
        match self.mode {
            Mode::Lines => Ok(self.push(true, mat.line_number(), mat.bytes())),
            Mode::Count => {
                self.count += 1;
                Ok(true)
            }
            Mode::FilesWithMatches => {
                self.count = 1;
                Ok(false)
            }
        }
    }

    fn context(&mut self, _: &Searcher, ctx: &SinkContext<'_>) -> Result<bool, Self::Error> {
        if self.cancel.load(Ordering::SeqCst) {
            return Ok(false);
        }
        Ok(self.mode != Mode::Lines || self.push(false, ctx.line_number(), ctx.bytes()))
    }
}

struct Job {
    opts: RgOpts,
    matcher: RegexMatcher,
    spawn_cwd: PathBuf,
    search_paths: Vec<String>,
    max_results: usize,
    limits: SearchLimits,
    /// Project root; files are judged against its ignore rules like `read_files` does.
    root: PathBuf,
    read_allow: Vec<PathBuf>,
    read_allow_all: bool,
}

impl Job {
    /// `read_files` policy: a `.env` secret never; an ignored file inside the root only when the
    /// read allow-list opens it (`read_allow_all` never opens an env template's own rules).
    fn blocked(&self, path: &Path, cache: &mut IgnoreCache) -> bool {
        let shown = path.to_string_lossy();
        if is_sensitive_env(&shown) {
            return true;
        }
        let template = is_env_template(&shown);
        (!self.read_allow_all || template)
            && !is_read_allowed(&paths::normalize(path), &self.read_allow)
            && cache.is_ignored(&shown, template)
    }
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
}

/// The blocking walk + search; returns rg's exit code (0 match, 1 none, 2 error).
fn run_search(job: &Job, state: &Mutex<State>, cancel: &AtomicBool) -> i32 {
    let stderr_cap = job.limits.max_output_len / 5;
    let lock = || state.lock().unwrap_or_else(|e| e.into_inner());
    let mut walked = job.opts.searcher(BinaryDetection::quit(0));
    let mut explicit = job.opts.searcher(BinaryDetection::convert(0));
    let mut cache = IgnoreCache::new(&job.root);
    let mut skipped = 0usize;
    // (walk root, search path shown, base the shown path is relative to).
    let mut queue: Vec<(PathBuf, &str, PathBuf)> = job
        .search_paths
        .iter()
        .map(|sp| {
            let root = job.spawn_cwd.join(sp);
            (root.clone(), sp.as_str(), root)
        })
        .collect();
    queue.reverse();
    // A nested repo its wrapper's `.gitignore` lists is skipped by the walk, but git (and
    // `read_files`) treat it as its own repo: each one found under a walked dir is walked next.
    let nested = !(job.opts.no_ignore || job.opts.no_ignore_vcs);
    let mut walked_dirs: HashSet<PathBuf> = HashSet::new();
    'paths: while let Some((walk_root, sp, base)) = queue.pop() {
        let root = base;
        let mut repos: Vec<PathBuf> = Vec::new();
        let walker = match job.opts.walker(&walk_root, &job.spawn_cwd) {
            Ok(w) => w,
            Err(e) => {
                lock().stderr_line(format!("rg: {e}"), stderr_cap);
                return 2;
            }
        };
        for entry in walker.build() {
            if cancel.load(Ordering::SeqCst) {
                break 'paths;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    lock().stderr_line(format!("rg: {e}"), stderr_cap);
                    continue;
                }
            };
            if nested && entry.file_type().is_some_and(|t| t.is_dir()) {
                walked_dirs.insert(entry.path().to_path_buf());
                // ponytail: one extra read_dir per walked dir; fine for repo-sized trees.
                if job.opts.max_depth.is_none_or(|d| entry.depth() < d) {
                    repos.extend(
                        super::ignore::nested_repos(entry.path())
                            .into_iter()
                            .filter(|r| job.opts.hidden || !is_hidden(r)),
                    );
                }
            }
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            if job.blocked(entry.path(), &mut cache) {
                skipped += 1;
                continue;
            }
            let rel = entry.path().strip_prefix(&root).unwrap_or(entry.path());
            let display = if rel.as_os_str().is_empty() {
                PathBuf::from(sp)
            } else {
                Path::new(sp).join(rel)
            };
            let display = display.to_string_lossy().into_owned();
            let mut sink = FileSink {
                file: &display,
                state,
                cancel,
                max_results: job.max_results,
                limits: &job.limits,
                mode: job.opts.mode,
                count: 0,
            };
            let searcher = if entry.depth() == 0 {
                &mut explicit
            } else {
                &mut walked
            };
            if let Err(e) = searcher.search_path(&job.matcher, entry.path(), &mut sink) {
                lock().stderr_line(format!("rg: {display}: {e}"), stderr_cap);
            }
            sink.finish();
        }
        for repo in repos.into_iter().rev() {
            if !walked_dirs.contains(&repo) {
                log(
                    Level::Debug,
                    "code_search: entering nested repo",
                    json!({"path": repo.display().to_string()}),
                );
                queue.push((repo, sp, root.clone()));
            }
        }
    }
    if skipped > 0 {
        log(
            Level::Info,
            "code_search: blocked files skipped",
            json!({"count": skipped}),
        );
    }
    let st = lock();
    if st.had_error {
        2
    } else if st.any_match {
        0
    } else {
        1
    }
}

/// Truncate output (lengths in chars).
fn truncate_output(output: &str, max: usize) -> String {
    common::text::clip_with(output, max, "\n\n[Output truncated]")
}

fn flag_error(reason: &str) -> String {
    log(
        Level::Warn,
        "code_search: rejected flags or pattern",
        json!({"error": reason}),
    );
    obj(&[
        ("stdout", Value::from("Found 0 matches")),
        ("stderr", Value::String(format!("rg: {reason}\n"))),
        ("message", Value::from("Exit code: 2")),
    ])
}

/// Sets the cancel flag when the call is dropped (cancelled) or finishes.
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Run one search from `ctx.cwd` and return the result JSON. `.env` secrets and ignored files
/// (unless read-allowed) are skipped, even with `--no-ignore` / `--hidden` or an explicit `cwd`.
pub async fn code_search(ctx: &ToolCtx, args: SearchArgs, limits: SearchLimits) -> String {
    let root = ctx.cwd.as_path();
    let started = Instant::now();
    let search_cwd = match &args.cwd {
        Some(cwd) => paths::resolve(root, cwd).full,
        None => root.to_path_buf(),
    };
    log(
        Level::Info,
        "code_search: start",
        json!({"pattern": head_chars(&args.pattern, 200), "flags": args.flags,
               "cwd": search_cwd.display().to_string(), "maxResults": args.max_results}),
    );
    let meta = std::fs::metadata(&search_cwd).ok(); // silent-ok: failure falls to the invalid-cwd arm below, which logs and returns the error
    let (spawn_cwd, search_paths) = match meta {
        Some(m) if m.is_dir() => {
            let mut paths = vec![".".to_string()];
            paths.extend(
                INCLUDED_HIDDEN_DIRS
                    .iter()
                    .filter(|d| search_cwd.join(d).is_dir())
                    .map(|d| d.to_string()),
            );
            (search_cwd.clone(), paths)
        }
        Some(m) if m.is_file() => {
            let name = search_cwd
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(); // silent-ok: an existing file path always has a file name
            let parent = search_cwd.parent().unwrap_or(root).to_path_buf();
            (parent, vec![name])
        }
        _ => {
            log(
                Level::Warn,
                "code_search: invalid cwd",
                json!({"cwd": search_cwd.display().to_string()}),
            );
            let hint = super::files::did_you_mean(root, args.cwd.as_deref().unwrap_or(""))
                .map(|h| format!(" {h}"))
                .unwrap_or_default(); // silent-ok: no suggestion keeps the old message
            return obj(&[(
                "errorMessage",
                Value::String(format!(
                    "Invalid cwd: \"{}\" is not an existing directory or file (resolved against project root \"{}\").{hint}",
                    search_cwd.display(),
                    root.display()
                )),
            )]);
        }
    };
    let tokens = split_flags(args.flags.as_deref().unwrap_or(""));
    let opts = match RgOpts::parse(&tokens) {
        Ok(o) => o,
        Err(e) => return flag_error(&e),
    };
    let matcher = match opts.matcher(&args.pattern) {
        Ok(m) => m,
        Err(e) => return flag_error(&e),
    };
    let job = Job {
        opts,
        matcher,
        spawn_cwd,
        search_paths,
        max_results: args.max_results,
        limits,
        root: root.to_path_buf(),
        read_allow: ctx.read_allow.clone(),
        read_allow_all: ctx.read_allow_all,
    };
    let state = Arc::new(Mutex::new(State::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let _guard = CancelOnDrop(cancel.clone());
    let task = {
        let (state, cancel) = (state.clone(), cancel.clone());
        tokio::task::spawn_blocking(move || run_search(&job, &state, &cancel))
    };
    let finished = tokio::time::timeout(limits.timeout, task).await;
    cancel.store(true, Ordering::SeqCst);
    let st = state.lock().unwrap_or_else(|e| e.into_inner());
    let format = |raw: &str| format_code_search_output(raw, Some(st.matches));
    let code = match finished {
        // silent-ok: Elapsed carries nothing; the timeout is logged right below
        Err(_) => {
            log(
                Level::Warn,
                "code_search: timed out",
                json!({"seconds": limits.timeout.as_secs_f64(), "matches": st.matches}),
            );
            let stderr = if char_len(&st.stderr) > 1000 {
                format!(
                    "{}\n\n[Error output truncated]",
                    head_chars(&st.stderr, 1000)
                )
            } else {
                st.stderr.clone()
            };
            return obj(&[
                (
                    "errorMessage",
                    Value::String(format!(
                        "Code search timed out after {} seconds. The search may be too broad or the pattern too complex. Try narrowing your search with more specific flags or a more specific pattern.",
                        limits.timeout.as_secs_f64()
                    )),
                ),
                (
                    "stdout",
                    Value::String(truncate_output(&format(&st.raw()), 1000)),
                ),
                ("stderr", Value::String(stderr)),
            ]);
        }
        Ok(Err(e)) => {
            return obj(&[(
                "errorMessage",
                Value::String(format!("Code search failed: {e}")),
            )]);
        }
        Ok(Ok(code)) => code,
    };
    log(
        Level::Info,
        "code_search: done",
        json!({"exit": code, "matches": st.matches, "early_stop": st.early_stop.is_some(),
               "ms": started.elapsed().as_millis() as u64}),
    );
    if let Some(reason) = &st.early_stop {
        return obj(&[
            (
                "stdout",
                Value::String(format!(
                    "{}\n\n{reason}",
                    truncate_output(&format(&st.raw()), limits.max_output_len)
                )),
            ),
            (
                "message",
                Value::String(format!("Stopped early after {} match(es).", st.matches)),
            ),
        ]);
    }
    let mut raw = st.raw();
    let truncated: Vec<String> = st
        .order
        .iter()
        .filter(|f| st.limited.contains(*f))
        .map(|f| format!("{f}: limited to {} results per file", args.max_results))
        .collect();
    if !truncated.is_empty() {
        raw.push_str(&format!(
            "\n\n[Results limited to {} per file. Truncated files:\n{}]",
            args.max_results,
            truncated.join("\n")
        ));
    }
    let mut pairs = vec![(
        "stdout",
        Value::String(truncate_output(&format(&raw), limits.max_output_len)),
    )];
    if !st.stderr.is_empty() {
        let note = if char_len(&st.stderr) >= limits.max_output_len / 5 {
            "\n\n[Error output truncated]"
        } else {
            ""
        };
        pairs.push(("stderr", Value::String(format!("{}{note}", st.stderr))));
    }
    pairs.push(("message", Value::String(format!("Exit code: {code}"))));
    obj(&pairs)
}

struct ParsedLine<'a> {
    file: &'a str,
    line: &'a str,
    content: &'a str,
    is_context: bool,
}

/// JS `/(.*?)<sep>(\d+)<sep>(.*)$/` without flags: `.` stops at `\r`, U+2028 and U+2029, so the
/// match lives in the text after the last of those; first `<sep>digits<sep>` wins.
fn parse_with(line: &str, sep: char, is_context: bool) -> Option<ParsedLine<'_>> {
    let start = line
        .rfind(['\r', '\u{2028}', '\u{2029}'])
        .map(|i| i + line[i..].chars().next().map_or(1, char::len_utf8))
        .unwrap_or(0);
    let seg = &line[start..];
    for (i, c) in seg.char_indices() {
        if c != sep {
            continue;
        }
        let rest = &seg[i + 1..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && rest[digits..].starts_with(sep) {
            return Some(ParsedLine {
                file: &seg[..i],
                line: &rest[..digits],
                content: &rest[digits + 1..],
                is_context,
            });
        }
    }
    None
}

fn parse_ripgrep_line(line: &str) -> Option<ParsedLine<'_>> {
    parse_with(line, ':', false).or_else(|| parse_with(line, '-', true))
}

/// Format code-search output: groups `file:line:text` lines by file under a match count.
pub fn format_code_search_output(stdout: &str, match_count: Option<usize>) -> String {
    if stdout.is_empty() {
        return "Found 0 matches".into();
    }
    let lines: Vec<&str> = stdout.split('\n').collect();
    let count = match_count.unwrap_or_else(|| {
        lines
            .iter()
            .filter(|l| parse_ripgrep_line(l).is_some_and(|p| !p.is_context))
            .count()
    });
    let mut out = vec![format!("Found {count} matches")];
    let mut current: Option<&str> = None;
    for line in lines {
        if line.trim().is_empty() {
            out.push(line.to_string());
            continue;
        }
        if line == "--" {
            continue;
        }
        match parse_ripgrep_line(line) {
            Some(p) if !p.file.is_empty() && !p.file.starts_with([' ', '\t']) => {
                if current != Some(p.file) {
                    if current.is_some() {
                        out.push(String::new());
                    }
                    current = Some(p.file);
                    out.push(format!("{}:", p.file));
                }
                out.push(format!("  Line {}: {}", p.line, p.content));
            }
            _ => out.push(line.to_string()),
        }
    }
    out.join("\n")
}

pub struct CodeSearch;

impl Tool for CodeSearch {
    fn aliases(&self) -> &'static [&'static str] {
        &["flag", "path", "context"]
    }

    fn def(&self) -> ToolDef {
        ToolDef {
            name: TOOL.into(),
            description: Some(DESCRIPTION.into()),
            parameters: json!({
                "type": "object",
                "description": "Search for string patterns in the project's files. This tool uses ripgrep (rg), a fast line-oriented search tool.",
                "properties": {
                    "pattern": {
                        "type": "string",
                        "minLength": 1,
                        "description": "The pattern to search for."
                    },
                    "flags": {
                        "type": "string",
                        "description": "Optional ripgrep flags, e.g. \"-i -g *.ts\"."
                    },
                    "cwd": {
                        "type": "string",
                        "description": "Optional directory (or single file) to search within, relative to the project root. Defaults to searching the entire project."
                    },
                    "maxResults": {
                        "default": 15,
                        "type": "integer",
                        "exclusiveMinimum": 0,
                        "maximum": 9007199254740991_u64,
                        "description": "Max results per file. Default 15."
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
            let args = parse_args(&input)?;
            Ok(code_search(ctx, args, SearchLimits::default()).await)
        })
    }
}

const ONLY_MATCHING_ERR: &str = "-o (only-matching) is not supported; matches return whole lines";

const DESCRIPTION: &str = r#"Search the project's files (content and names) with ripgrep for a regex: references to a symbol, code patterns, strings, imports, config keys. Matches come with line numbers, so in a big file search first, then read a window with read_files { path, offset, limit }.

Tips:
- Rust-style regex: escape special characters like { and }. Constrain the pattern: "(function foo|const foo)" or "def foo", not "foo"; `` or "-w" for whole words.
- Narrow with `cwd`; skips binary, hidden and .gitignored files.
- Recursive by default (no -r needed); unsupported: -o, -P.
- flags examples: "-i" (case-insensitive), "-t ts -t js" / "--type-not py" (file types), "-g *.ts" / "-g !*.test.ts" (globs), "-A 3" / "-B 2" / "-C 2" (context), "-l" (filenames only), "-c" (counts), "-F" (literal).
- Results: `maxResults` per file (default 15), 250 overall; a truncation notice says how many matched."#;
