//! Codegraph: tree-sitter parse into `<repo>/.git/saengharness-codegraph.db`, symbol/caller
//! queries, a prompt-ranked repo map, signature-break findings and folded file views (M4.5).
//! See `docs/codegraph.md`.

pub mod diff;
mod folded;
mod parse;
mod python;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant, UNIX_EPOCH};

use regex::Regex;
use rusqlite::{Connection, params, params_from_iter};

pub use folded::{
    AVAILABLE_MARKER, render_available_symbols, render_outline, render_unfold, sequence_ratio,
};
pub use parse::{
    Parsed, ParsedSymbol, indexable_suffixes, language_for, parse_for_outline, parse_source,
    read_suffixes,
};
pub use python::py_param_defaults;

use crate::config::keys;
use crate::{config, ngram, store};

const DB_NAME: &str = "saengharness-codegraph.db";
const MAP_HEADER: &str = "[Repo map — auto-generated, deterministic, may be incomplete]";
const MAP_SYMBOLS_PER_FILE: usize = 40;
const SYMBOL_COLUMNS: &str = "path, name, qualname, kind, lineno, end_lineno, signature";

const MIGRATIONS: store::Migrations = store::Migrations {
    crate_name: "codegraph",
    steps: &["CREATE TABLE IF NOT EXISTS files(path TEXT PRIMARY KEY, mtime_ns INTEGER, size INTEGER, lang TEXT);
CREATE TABLE IF NOT EXISTS symbols(id INTEGER PRIMARY KEY, path TEXT, name TEXT, qualname TEXT, kind TEXT, lineno INTEGER, end_lineno INTEGER, signature TEXT);
CREATE TABLE IF NOT EXISTS calls(caller_id INTEGER, callee_name TEXT, lineno INTEGER);
CREATE TABLE IF NOT EXISTS imports(path TEXT, module TEXT, name TEXT, lineno INTEGER);
CREATE INDEX IF NOT EXISTS idx_symbols_name ON symbols(name);
CREATE INDEX IF NOT EXISTS idx_symbols_path ON symbols(path);
CREATE INDEX IF NOT EXISTS idx_calls_callee ON calls(callee_name);
CREATE INDEX IF NOT EXISTS idx_calls_caller ON calls(caller_id);"],
};

const IGNORED_DIRS: &[&str] = &[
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
const IGNORED_SUFFIXES: &[&str] = &[
    ".min.js",
    ".min.css",
    ".bundle.js",
    ".js.map",
    ".css.map",
    "-lock.json",
    ".lock",
];

static WANTS_TESTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(test|tests|spec|pytest|jest|vitest|suite)\b|เทส|เทสต์")
        .expect("static regex")
});

/// `SAENGHARNESS_CODEGRAPH*` / `SAENGHARNESS_NGRAM_N` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub enabled: bool,
    pub timeout_s: u64,
    pub max_files: usize,
    pub max_chars: usize,
    pub ngram_n: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: keys::SAENGHARNESS_CODEGRAPH.default,
            timeout_s: keys::SAENGHARNESS_CODEGRAPH_TIMEOUT_S.default as u64,
            max_files: keys::SAENGHARNESS_CODEGRAPH_MAX_FILES.default as usize,
            max_chars: keys::SAENGHARNESS_CODEGRAPH_MAX_CHARS.default as usize,
            ngram_n: keys::SAENGHARNESS_NGRAM_N.default as usize,
        }
    }
}

impl Settings {
    pub fn from_settings(s: &config::Settings) -> Self {
        let int = |key, min, max| s.int(key, min, max).max(0) as u64;
        Self {
            enabled: s.bool(keys::SAENGHARNESS_CODEGRAPH),
            timeout_s: int(keys::SAENGHARNESS_CODEGRAPH_TIMEOUT_S, 1, 600),
            max_files: int(keys::SAENGHARNESS_CODEGRAPH_MAX_FILES, 10, 100_000) as usize,
            max_chars: int(keys::SAENGHARNESS_CODEGRAPH_MAX_CHARS, 200, 20_000) as usize,
            ngram_n: int(keys::SAENGHARNESS_NGRAM_N, 2, 6) as usize,
        }
    }
}

/// Outcome of one [`index_repo`] run. `complete == false` means the graph may be stale or
/// partial (`reason` says why) and nothing was pruned.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IndexResult {
    pub complete: bool,
    pub parsed: usize,
    pub skipped: usize,
    pub unparsable: usize,
    pub removed: usize,
    pub elapsed_s: f64,
    pub reason: String,
}

/// One indexed definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub path: String,
    pub name: String,
    pub qualname: String,
    pub kind: String,
    pub lineno: usize,
    pub end_lineno: usize,
    pub signature: String,
}

/// `<repo>/.git/saengharness-codegraph.db`; `None` unless `repo` is a directory with a real
/// `.git` directory (a worktree's `.git` file gets no graph).
pub fn db_path_for(repo: &Path) -> Option<PathBuf> {
    if repo.as_os_str().is_empty() || !repo.is_dir() {
        return None;
    }
    let git = repo.join(".git");
    git.is_dir().then(|| git.join(DB_NAME))
}

/// Vendored, generated or built paths the graph never indexes (`/`-or-`\` separated).
pub fn is_ignored_path(path: &str) -> bool {
    let normalised = format!("/{}", path.replace('\\', "/").trim_start_matches('/')).to_lowercase();
    if IGNORED_DIRS.iter().any(|d| normalised.contains(d)) {
        return true;
    }
    let base = normalised.rsplit('/').next().unwrap_or("");
    IGNORED_SUFFIXES.iter().any(|s| base.ends_with(s))
}

/// Test files, ranked below the code they test unless the prompt is about tests.
pub fn is_test_path(path: &str) -> bool {
    let lower = path.replace('\\', "/").to_lowercase();
    let rooted = format!("/{}", lower.trim_start_matches('/'));
    if ["/tests/", "/test/", "/__tests__/", "/spec/"]
        .iter()
        .any(|d| rooted.contains(d))
    {
        return true;
    }
    let base = rooted.rsplit('/').next().unwrap_or("");
    base.starts_with("test_")
        || [".test.", ".spec.", "_test.", "_spec."]
            .iter()
            .any(|m| base.contains(m))
}

fn has_indexable_suffix(path: &str) -> bool {
    let lower = path.to_lowercase();
    indexable_suffixes().iter().any(|s| lower.ends_with(s))
}

fn suffix_of(path: &str) -> String {
    let base = path.rsplit('/').next().unwrap_or(path);
    base.rfind('.')
        .map(|i| base[i..].to_lowercase())
        .unwrap_or_default() // silent-ok: Option::map on a file without an extension; empty suffix is the normal answer
}

/// Sorted walk of indexable, non-ignored files as `/`-separated relative paths. Never
/// follows a symlinked directory. Over `max_files`: the first `max_files` plus a cap reason.
fn walk(repo: &Path, max_files: usize) -> (Vec<String>, Option<String>) {
    fn visit(dir: &Path, rel: &str, max: usize, out: &mut Vec<String>) -> bool {
        let Ok(entries) = fs::read_dir(dir) else {
            return true;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        let mut dirs = Vec::new();
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let child = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if name != ".git" && !is_ignored_path(&format!("{child}/")) {
                    dirs.push((entry.path(), child));
                }
            } else if (kind.is_file() || entry.path().is_file())
                && has_indexable_suffix(&name)
                && !is_ignored_path(&child)
            {
                if out.len() >= max {
                    return false;
                }
                out.push(child);
            }
        }
        dirs.into_iter()
            .all(|(path, child)| visit(&path, &child, max, out))
    }
    let mut out = Vec::new();
    let within = visit(repo, "", max_files, &mut out);
    let reason = (!within).then(|| format!("file cap of {max_files} reached"));
    (out, reason)
}

fn mtime_ns(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
}

fn connect(repo: &Path) -> Option<Connection> {
    let path = db_path_for(repo)?;
    match store::open(&path, &[MIGRATIONS]) {
        Ok(conn) => Some(conn),
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "codegraph: sqlite error");
            None
        }
    }
}

struct Pending {
    path: String,
    mtime_ns: i64,
    size: i64,
    parsed: Option<Parsed>,
}

fn write_index(
    conn: &mut Connection,
    pending: &[Pending],
    gone: &[String],
) -> rusqlite::Result<()> {
    store::write(conn, |tx| {
        let delete = |path: &str| -> rusqlite::Result<()> {
            tx.execute(
                "DELETE FROM calls WHERE caller_id IN (SELECT id FROM symbols WHERE path=?1)",
                [path],
            )?;
            for table in ["symbols", "imports", "files"] {
                tx.execute(&format!("DELETE FROM {table} WHERE path=?1"), [path])?;
            }
            Ok(())
        };
        for file in pending {
            delete(&file.path)?;
            tx.execute(
                "INSERT INTO files(path, mtime_ns, size, lang) VALUES (?1, ?2, ?3, ?4)",
                params![
                    file.path,
                    file.mtime_ns,
                    file.size,
                    language_for(&suffix_of(&file.path))
                ],
            )?;
            let Some(parsed) = &file.parsed else {
                continue;
            };
            for (sym, calls) in &parsed.symbols {
                tx.execute(
                    "INSERT INTO symbols(path, name, qualname, kind, lineno, end_lineno, signature) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        file.path,
                        sym.name,
                        sym.qualname,
                        sym.kind,
                        sym.lineno as i64,
                        sym.end_lineno as i64,
                        sym.signature
                    ],
                )?;
                let id = tx.last_insert_rowid();
                for (callee, lineno) in calls {
                    tx.execute(
                        "INSERT INTO calls(caller_id, callee_name, lineno) VALUES (?1, ?2, ?3)",
                        params![id, callee, *lineno as i64],
                    )?;
                }
            }
            for (module, name, lineno) in &parsed.imports {
                tx.execute(
                    "INSERT INTO imports(path, module, name, lineno) VALUES (?1, ?2, ?3, ?4)",
                    params![file.path, module, name, *lineno as i64],
                )?;
            }
        }
        for path in gone {
            delete(path)?;
        }
        Ok(())
    })
}

/// Incremental index: reparses files whose (mtime, size) changed, prunes deleted files only
/// when the run was complete. Never fails; problems land in [`IndexResult::reason`].
pub fn index_repo(repo: &Path, timeout_s: u64, max_files: usize) -> IndexResult {
    let started = Instant::now();
    let _busy = crate::busy::hold("codegraph");
    tracing::info!(path = %repo.display(), "codegraph: index started");
    let mut res = IndexResult {
        complete: true,
        ..IndexResult::default()
    };
    let outcome = run_index(repo, timeout_s, max_files, started, &mut res);
    if let Err(e) = outcome {
        res.complete = false;
        res.reason = format!("sqlite error: {e}");
        tracing::warn!(path = %repo.display(), error = %e, "codegraph: sqlite error");
    }
    res.elapsed_s = started.elapsed().as_secs_f64();
    if !res.complete {
        tracing::warn!(path = %repo.display(), reason = %res.reason, "codegraph: index incomplete");
    }
    tracing::info!(
        path = %repo.display(),
        count = res.parsed,
        ms = started.elapsed().as_millis() as u64,
        outcome = if res.complete { "complete" } else { "incomplete" },
        "codegraph: indexed"
    );
    res
}

fn run_index(
    repo: &Path,
    timeout_s: u64,
    max_files: usize,
    started: Instant,
    res: &mut IndexResult,
) -> rusqlite::Result<()> {
    let incomplete = |res: &mut IndexResult, reason: String| {
        res.complete = false;
        res.reason = reason;
    };
    let Some(mut conn) = connect(repo) else {
        incomplete(
            res,
            "no graph storage for this path (not a git repo?)".into(),
        );
        return Ok(());
    };
    let known: HashMap<String, (i64, i64)> = {
        let mut stmt = conn.prepare("SELECT path, mtime_ns, size FROM files")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let (files, cap) = walk(repo, max_files);
    if let Some(reason) = cap {
        incomplete(res, reason);
    }
    let budget = Duration::from_secs(timeout_s);
    let mut seen = HashSet::new();
    let mut pending = Vec::new();
    for rel in files {
        seen.insert(rel.clone());
        if timeout_s == 0 || started.elapsed() > budget {
            incomplete(res, format!("index budget of {timeout_s}s exhausted"));
            break;
        }
        let full = repo.join(&rel);
        let Ok(meta) = fs::metadata(&full) else {
            res.skipped += 1;
            continue;
        };
        let stamp = (
            mtime_ns(&meta),
            i64::try_from(meta.len()).unwrap_or(i64::MAX),
        );
        if known.get(&rel) == Some(&stamp) {
            continue;
        }
        let Ok(bytes) = fs::read(&full) else {
            res.skipped += 1;
            continue;
        };
        let parsed = parse_source(&rel, &String::from_utf8_lossy(&bytes));
        if parsed.is_some() {
            res.parsed += 1;
        } else {
            res.unparsable += 1;
        }
        pending.push(Pending {
            path: rel,
            mtime_ns: stamp.0,
            size: stamp.1,
            parsed,
        });
    }
    let gone: Vec<String> = if res.complete {
        let mut gone: Vec<String> = known.into_keys().filter(|p| !seen.contains(p)).collect();
        gone.sort();
        gone
    } else {
        Vec::new()
    };
    write_index(&mut conn, &pending, &gone)?;
    res.removed = gone.len();
    Ok(())
}

fn symbol_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Symbol> {
    Ok(Symbol {
        path: r.get(0)?,
        name: r.get(1)?,
        qualname: r.get(2)?,
        kind: r.get(3)?,
        lineno: r.get::<_, i64>(4)?.max(0) as usize,
        end_lineno: r.get::<_, i64>(5)?.max(0) as usize,
        signature: r.get(6)?,
    })
}

/// Runs a read query; any sqlite error is logged and yields the default.
fn query<T: Default>(repo: &Path, run: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> T {
    let Some(conn) = connect(repo) else {
        return T::default();
    };
    run(&conn).unwrap_or_else(|e| {
        tracing::warn!(path = %repo.display(), error = %e, "codegraph: sqlite error");
        T::default()
    })
}

fn symbols_query(conn: &Connection, sql: &str, args: &[&str]) -> rusqlite::Result<Vec<Symbol>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params_from_iter(args), symbol_row)?;
    rows.collect()
}

/// Every definition named any of `names` (bare names), ordered by path then line.
pub fn symbols_for(repo: &Path, names: &[&str]) -> Vec<Symbol> {
    let mut seen = HashSet::new();
    let wanted: Vec<&str> = names
        .iter()
        .copied()
        .filter(|n| !n.is_empty() && seen.insert(*n))
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    let marks = vec!["?"; wanted.len()].join(", ");
    let sql = format!(
        "SELECT {SYMBOL_COLUMNS} FROM symbols WHERE name IN ({marks}) ORDER BY path, lineno"
    );
    query(repo, |conn| symbols_query(conn, &sql, &wanted))
}

/// Definitions whose body calls `name` (matched by bare callee name).
pub fn callers_of(repo: &Path, name: &str) -> Vec<Symbol> {
    if name.is_empty() {
        return Vec::new();
    }
    query(repo, |conn| {
        symbols_query(
            conn,
            "SELECT DISTINCT s.path, s.name, s.qualname, s.kind, s.lineno, s.end_lineno, s.signature \
             FROM calls c JOIN symbols s ON s.id=c.caller_id WHERE c.callee_name=?1 \
             ORDER BY s.path, s.lineno",
            &[name],
        )
    })
}

/// Files ranked by n-gram overlap with `prompt` (test files halved unless the prompt is about
/// tests), then the rest by symbol count.
fn rank(
    prompt: &str,
    by_file: &BTreeMap<String, Vec<Symbol>>,
    counts: &[String],
    n: usize,
) -> Vec<String> {
    let fallback: Vec<String> = counts
        .iter()
        .filter(|p| by_file.contains_key(*p))
        .cloned()
        .collect();
    if prompt.trim().is_empty() {
        return fallback;
    }
    let want: HashSet<String> = ngram::grams(prompt, n).into_keys().collect();
    if want.is_empty() {
        return fallback;
    }
    let wants_tests = WANTS_TESTS.is_match(prompt);
    let mut scored: Vec<(f64, &String)> = Vec::new();
    for (path, syms) in by_file {
        let names: Vec<&str> = syms.iter().map(|s| s.name.as_str()).collect();
        let text = format!("{path} {}", names.join(" "));
        let overlap = ngram::grams(&text, n)
            .into_keys()
            .filter(|g| want.contains(g))
            .count();
        if overlap == 0 {
            continue;
        }
        let mut score = overlap as f64;
        if !wants_tests && is_test_path(path) {
            score *= 0.5;
        }
        scored.push((score, path));
    }
    if scored.is_empty() {
        return fallback;
    }
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(b.1))
    });
    let mut out: Vec<String> = scored.into_iter().map(|(_, p)| p.clone()).collect();
    let taken: HashSet<String> = out.iter().cloned().collect();
    out.extend(fallback.into_iter().filter(|p| !taken.contains(p)));
    out
}

/// `[Repo map …]` header then one block per file (top-level symbols with signature and line),
/// most prompt-relevant first, whole blocks only, within `max_chars`. Empty when nothing fits
/// or nothing is indexed.
pub fn repo_map(repo: &Path, prompt: &str, max_chars: usize, n: usize) -> String {
    let loaded = query(repo, |conn| {
        let mut stmt = conn.prepare(
            "SELECT path, COUNT(*) FROM symbols GROUP BY path ORDER BY COUNT(*) DESC, path",
        )?;
        let counts: Vec<String> = stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let syms = symbols_query(
            conn,
            &format!(
                "SELECT {SYMBOL_COLUMNS} FROM symbols WHERE kind != 'method' ORDER BY path, lineno"
            ),
            &[],
        )?;
        Ok(Some((counts, syms)))
    });
    let Some((counts, syms)) = loaded else {
        return String::new();
    };
    if counts.is_empty() {
        return String::new();
    }
    let mut by_file: BTreeMap<String, Vec<Symbol>> = BTreeMap::new();
    for sym in syms {
        by_file.entry(sym.path.clone()).or_default().push(sym);
    }
    let mut lines = vec![MAP_HEADER.to_string()];
    let mut used = MAP_HEADER.chars().count();
    for path in rank(prompt, &by_file, &counts, n) {
        let entries: Vec<String> = by_file[&path]
            .iter()
            .take(MAP_SYMBOLS_PER_FILE)
            .map(|s| format!("{}{} L{}", s.name, s.signature, s.lineno))
            .collect();
        let block = format!("{path}\n  {}", entries.join("  "));
        let size = block.chars().count();
        if used + 1 + size > max_chars {
            break;
        }
        used += 1 + size;
        lines.push(block);
    }
    if lines.len() == 1 {
        return String::new();
    }
    lines.join("\n")
}

/// Index then map, gated by settings. Empty when off, not a directory, not a git repo, or the
/// index is incomplete (a partial map would mislead).
pub fn build_repo_map(repo: &Path, prompt: &str, settings: &Settings) -> String {
    if !settings.enabled {
        tracing::info!(path = %repo.display(), reason = "disabled", "codegraph: map skipped");
        return String::new();
    }
    if !repo.is_dir() {
        tracing::warn!(path = %repo.display(), reason = "not a directory", "codegraph: map skipped");
        return String::new();
    }
    let res = index_repo(repo, settings.timeout_s, settings.max_files);
    if !res.complete {
        tracing::warn!(path = %repo.display(), reason = %res.reason, "codegraph: map skipped");
        return String::new();
    }
    repo_map(repo, prompt, settings.max_chars, settings.ngram_n)
}

/// Top-level parameter entries of a rendered signature: bracket- and quote-aware comma split.
fn param_entries(sig: &str) -> Vec<String> {
    let trimmed = sig.trim();
    let inner = trimmed
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(trimmed);
    let mut entries = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut current = String::new();
    for ch in inner.chars() {
        match quote {
            Some(q) => {
                current.push(ch);
                if ch == q {
                    quote = None;
                }
            }
            None => match ch {
                '"' | '\'' => {
                    quote = Some(ch);
                    current.push(ch);
                }
                '(' | '[' | '{' => {
                    depth += 1;
                    current.push(ch);
                }
                ')' | ']' | '}' => {
                    depth -= 1;
                    current.push(ch);
                }
                ',' if depth == 0 => entries.push(std::mem::take(&mut current).trim().to_string()),
                _ => current.push(ch),
            },
        }
    }
    entries.push(current.trim().to_string());
    entries.retain(|e| !e.is_empty());
    entries
}

/// Only optional or argument-absorbing parameters were appended; unknown facts count as breaking.
fn append_is_backward_compatible(new_source: Option<&str>, old_sig: &str, sym: &Symbol) -> bool {
    let old = param_entries(old_sig);
    let new = param_entries(&sym.signature);
    if old.is_empty() || new.len() <= old.len() || new[..old.len()] != old[..] {
        return false;
    }
    let Some(defaults) = new_source.and_then(|src| py_param_defaults(src, &sym.qualname)) else {
        return false;
    };
    new[old.len()..].iter().all(|entry| {
        entry == "/" || entry.starts_with('*') || defaults.get(entry).copied().unwrap_or(false)
    })
}

fn rel(path: &str) -> String {
    path.replace('\\', "/").trim_start_matches('/').to_string()
}

/// `file:line` findings for callers outside the changed files left un-updated by a parameter
/// list change. `by_file` = added lines per path; `before` = pre-change source per path.
/// Without `before` it cannot tell a change from a new function, so it returns nothing.
pub fn changed_symbol_callers(
    repo: &Path,
    by_file: &[(String, Vec<(usize, String)>)],
    before: Option<&HashMap<String, String>>,
) -> Vec<String> {
    let Some(before) = before.filter(|b| !b.is_empty()) else {
        return Vec::new();
    };
    if by_file.is_empty() {
        return Vec::new();
    }
    let changed: HashSet<String> = by_file.iter().map(|(p, _)| rel(p)).collect();
    let mut findings = Vec::new();
    for (raw, hits) in by_file {
        let path = rel(raw);
        if !has_indexable_suffix(&path) {
            continue;
        }
        let Some(old_source) = before
            .get(&path)
            .filter(|s| !s.is_empty())
            .or_else(|| before.get(raw))
        else {
            continue;
        };
        let Some(old) = parse_source(&path, old_source) else {
            continue;
        };
        let old_sigs: HashMap<&str, &str> = old
            .symbols
            .iter()
            .map(|(s, _)| (s.qualname.as_str(), s.signature.as_str()))
            .collect();
        let now = query(repo, |conn| {
            symbols_query(
                conn,
                &format!("SELECT {SYMBOL_COLUMNS} FROM symbols WHERE path=?1 ORDER BY lineno"),
                &[&path],
            )
        });
        let new_source = fs::read(repo.join(&path))
            .ok()
            .map(|b| String::from_utf8_lossy(&b).into_owned());
        let touched: BTreeSet<&str> = hits
            .iter()
            .filter_map(|(line, _)| {
                now.iter()
                    .filter(|s| s.lineno <= *line && *line <= s.end_lineno)
                    .fold(None::<&Symbol>, |best, s| match best {
                        Some(b) if s.lineno <= b.lineno => Some(b),
                        _ => Some(s),
                    })
                    .map(|s| s.qualname.as_str())
            })
            .collect();
        for qual in touched {
            let Some(sym) = now.iter().find(|s| s.qualname == qual) else {
                continue;
            };
            let Some(old_sig) = old_sigs.get(qual) else {
                continue;
            };
            if *old_sig == sym.signature
                || append_is_backward_compatible(new_source.as_deref(), old_sig, sym)
            {
                continue;
            }
            let lookup = match qual.rsplit_once('.') {
                Some((owner, _)) if sym.name == "__init__" && qual != sym.name => owner,
                _ => sym.name.as_str(),
            };
            let outside: Vec<Symbol> = callers_of(repo, lookup)
                .into_iter()
                .filter(|c| !changed.contains(&rel(&c.path)))
                .collect();
            if outside.is_empty() {
                continue;
            }
            let shown: Vec<String> = outside
                .iter()
                .take(5)
                .map(|c| format!("{}:{}", c.path, c.lineno))
                .collect();
            let more = if outside.len() > 5 {
                format!(" (+{} more)", outside.len() - 5)
            } else {
                String::new()
            };
            let defs: i64 = query(repo, |conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM symbols WHERE name=?1 AND kind != 'class'",
                    [lookup],
                    |r| r.get(0),
                )
            });
            let note = if defs > 1 {
                " — name is defined more than once, so some may be unrelated"
            } else {
                ""
            };
            findings.push(format!(
                "{path}:{} signature of `{qual}` changed {old_sig} -> {}; callers not updated: {}{more}{note}",
                sym.lineno,
                sym.signature,
                shown.join(", ")
            ));
        }
    }
    findings
}
