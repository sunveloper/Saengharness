//! `ctx.db`: big tool output lives here instead of in a backend's context window; the model
//! pulls back only the chunks matching its intent. Two FTS5 tables over the same chunks, merged
//! with reciprocal rank fusion: `porter` matches word stems ("failing" finds "failed"), `tri`
//! (trigram) matches substrings ("Timeout" finds "ConnectionTimeoutError").
//!
//! One shared file (`Paths.ctx_db`); every source and throttle row carries the session key, and
//! every read filters on it. See `docs/ctx.md`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use common::store::{Migrations, StoreError};
use regex::Regex;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Transaction, params, params_from_iter};

/// A chunk body never exceeds this many UTF-8 bytes.
pub const MAX_CHUNK_BYTES: usize = 4096;
/// Chars kept on each side of a query-term hit in a snippet.
pub const SNIPPET_RADIUS: usize = 300;
/// Snippet windows kept per hit.
pub const MAX_SNIPPET_WINDOWS: usize = 3;
/// Reciprocal rank fusion constant.
pub const RRF_K: f64 = 60.0;
/// Rows each FTS table contributes before fusion.
pub const CANDIDATES: i64 = 20;
/// Sources older than this are dropped by [`Store::cleanup`].
pub const MAX_AGE_DAYS: f64 = 14.0;
/// Searches allowed per session inside [`SEARCH_WINDOW_S`].
pub const SEARCH_CAP: usize = 8;
/// Throttle window, seconds.
pub const SEARCH_WINDOW_S: f64 = 60.0;

/// `ctx.db` schema. Append-only; its own file, so its own crate key.
pub const MIGRATIONS: Migrations = Migrations {
    crate_name: "ctx",
    steps: &["CREATE TABLE sources (
            id INTEGER PRIMARY KEY,
            session TEXT NOT NULL,
            label TEXT NOT NULL,
            created REAL NOT NULL,
            bytes INTEGER NOT NULL,
            UNIQUE (session, label)
        );
        CREATE INDEX sources_created ON sources (created);
        CREATE VIRTUAL TABLE porter USING fts5(title, body, source_id UNINDEXED, tokenize='porter unicode61');
        CREATE VIRTUAL TABLE tri USING fts5(title, body, source_id UNINDEXED, tokenize='trigram');
        CREATE TABLE calls (session TEXT NOT NULL, ts REAL NOT NULL);
        CREATE INDEX calls_session_ts ON calls (session, ts);"],
};

// No trailing `$`: packing matches it against multi-line blocks.
static HEADING_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^#{1,6}\s+(.*)").unwrap());
static WORD_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w+").unwrap());
static TERM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z_][A-Za-z0-9_]{3,}").unwrap());

const STOPWORDS: &str = "that this with from have were been will would could should there their \
    them then than when what which while where into onto over under about after before because \
    being does done each just more most only other some such very also true false none null line \
    lines file files test tests passed error";

static STOPWORD_SET: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| STOPWORDS.split_whitespace().collect());

/// One search hit.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub source: i64,
    pub label: String,
    pub title: String,
    pub snippet: String,
}

/// Seconds since the Unix epoch.
pub use common::clock::secs_f64 as now;

/// Split on every Unicode line boundary, no trailing empty line.
fn split_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut iter = text.char_indices().peekable();
    while let Some((i, c)) = iter.next() {
        let is_break = matches!(
            c,
            '\n' | '\r'
                | '\x0b'
                | '\x0c'
                | '\x1c'
                | '\x1d'
                | '\x1e'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        );
        if !is_break {
            continue;
        }
        lines.push(&text[start..i]);
        let mut end = i + c.len_utf8();
        if c == '\r' && iter.peek().map(|&(_, n)| n) == Some('\n') {
            iter.next();
            end += 1;
        }
        start = end;
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// Split one oversize line into pieces of at most `cap` bytes, on char boundaries.
fn split_bytes(text: &str, cap: usize) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let mut cut = cap.min(rest.len());
        while !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        if cut == 0 {
            // A char wider than `cap`: keep it whole rather than loop forever.
            cut = rest.chars().next().map_or(rest.len(), char::len_utf8);
        }
        pieces.push(&rest[..cut]);
        rest = &rest[cut..];
    }
    pieces
}

/// `(title, body)` chunks: a markdown heading always starts a new chunk, blank-line blocks are
/// packed together up to [`MAX_CHUNK_BYTES`], an oversize block is split by line (and an
/// oversize line by bytes).
pub fn chunk(text: &str) -> Vec<(String, String)> {
    let mut blocks: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for line in split_lines(text) {
        let blank = line.trim().is_empty();
        if HEADING_RE.is_match(line) || blank {
            if !current.is_empty() {
                blocks.push(current.join("\n"));
            }
            current = if blank { Vec::new() } else { vec![line] };
        } else {
            current.push(line);
        }
    }
    if !current.is_empty() {
        blocks.push(current.join("\n"));
    }

    let mut pieces: Vec<&str> = Vec::new();
    for block in &blocks {
        if block.len() <= MAX_CHUNK_BYTES {
            pieces.push(block);
            continue;
        }
        for line in block.split('\n') {
            if line.len() > MAX_CHUNK_BYTES {
                pieces.extend(split_bytes(line, MAX_CHUNK_BYTES));
            } else {
                pieces.push(line);
            }
        }
    }

    let mut chunks = Vec::new();
    let mut body: Vec<&str> = Vec::new();
    let mut size = 0;
    for piece in pieces {
        let n = piece.len() + 1;
        if !body.is_empty() && (HEADING_RE.is_match(piece) || size + n > MAX_CHUNK_BYTES) {
            chunks.push(titled(body.join("\n")));
            body.clear();
            size = 0;
        }
        body.push(piece);
        size += n;
    }
    if !body.is_empty() {
        chunks.push(titled(body.join("\n")));
    }
    chunks
}

fn titled(body: String) -> (String, String) {
    let first = body
        .split('\n')
        .find(|l| !l.trim().is_empty())
        .unwrap_or("");
    let title = match HEADING_RE.captures(first) {
        Some(m) => m[1].trim().to_string(),
        None => first.trim().chars().take(80).collect(),
    };
    (title, body)
}

/// Unique words of at least `min_len` chars, each quoted, OR-joined (an FTS5 MATCH string).
fn fts_query(query: &str, min_len: usize) -> String {
    let mut seen = HashSet::new();
    WORD_RE
        .find_iter(query)
        .map(|m| m.as_str())
        .filter(|w| w.chars().count() >= min_len && seen.insert(*w))
        .map(|w| format!("\"{}\"", w.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" OR ")
}

/// One char, lowercased to one char (keeps char positions aligned with the original).
fn lower1(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

fn find_from(hay: &[char], needle: &[char], start: usize) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    (start..=hay.len() - needle.len()).find(|&i| hay[i..i + needle.len()] == *needle)
}

/// Windows of ±[`SNIPPET_RADIUS`] chars around each query-term hit, snapped to line boundaries
/// and merged; the chunk head when no term appears literally (a stem-only match).
pub fn snippet(body: &str, query: &str) -> String {
    let chars: Vec<char> = body.chars().collect();
    let lower: Vec<char> = chars.iter().map(|&c| lower1(c)).collect();
    let terms: HashSet<Vec<char>> = WORD_RE
        .find_iter(query)
        .map(|m| m.as_str().chars().map(lower1).collect::<Vec<char>>())
        .filter(|w| w.len() >= 2)
        .collect();
    let len = chars.len();
    let mut windows: Vec<(usize, usize)> = Vec::new();
    for term in &terms {
        let mut start = 0;
        while let Some(p) = find_from(&lower, term, start) {
            let mut s = p.saturating_sub(SNIPPET_RADIUS);
            let mut e = (p + term.len() + SNIPPET_RADIUS).min(len);
            if s > 0
                && let Some(nl) = (s..p).find(|&i| chars[i] == '\n')
            {
                s = nl + 1;
            }
            if e < len
                && let Some(nl) = (p..e).rev().find(|&i| chars[i] == '\n')
            {
                e = nl;
            }
            windows.push((s, e));
            start = p + term.len();
        }
    }
    if windows.is_empty() {
        return chars.iter().take(2 * SNIPPET_RADIUS).collect();
    }
    windows.sort();
    let mut merged = vec![windows[0]];
    for &(s, e) in &windows[1..] {
        let last = merged.last_mut().unwrap();
        if s <= last.1 {
            last.1 = last.1.max(e);
        } else {
            merged.push((s, e));
        }
    }
    merged
        .iter()
        .take(MAX_SNIPPET_WINDOWS)
        .map(|&(s, e)| chars[s..e].iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("\n…\n")
}

/// `ctx.db` opened for one session.
pub struct Store {
    conn: Connection,
    session: String,
}

fn drop_sources(tx: &Transaction<'_>, ids: &[i64]) -> rusqlite::Result<()> {
    for id in ids {
        tx.execute("DELETE FROM porter WHERE source_id = ?1", [id])?;
        tx.execute("DELETE FROM tri WHERE source_id = ?1", [id])?;
        tx.execute("DELETE FROM sources WHERE id = ?1", [id])?;
    }
    Ok(())
}

impl Store {
    /// Open (creating and migrating) `path` for `session`.
    pub fn open(path: &Path, session: &str) -> Result<Store, StoreError> {
        Ok(Store {
            conn: common::store::open(path, &[MIGRATIONS])?,
            session: session.to_string(),
        })
    }

    /// [`Store::index_at`] now.
    pub fn index(&mut self, label: &str, text: &str) -> rusqlite::Result<i64> {
        self.index_at(label, text, now())
    }

    /// Index `text` as source `label` of this session, replacing an earlier source with the
    /// same label (a re-read file or a re-run command). Returns the source id.
    pub fn index_at(&mut self, label: &str, text: &str, now: f64) -> rusqlite::Result<i64> {
        let chunks = chunk(text);
        let session = self.session.clone();
        let mut replaced = 0;
        let sid = common::store::write(&mut self.conn, |tx| {
            let old: Vec<i64> = {
                let mut stmt =
                    tx.prepare("SELECT id FROM sources WHERE session = ?1 AND label = ?2")?;
                stmt.query_map(params![session, label], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?
            };
            drop_sources(tx, &old)?;
            replaced = old.len();
            tx.execute(
                "INSERT INTO sources (session, label, created, bytes) VALUES (?1, ?2, ?3, ?4)",
                params![session, label, now, text.len() as i64],
            )?;
            let sid = tx.last_insert_rowid();
            for (title, body) in &chunks {
                tx.execute(
                    "INSERT INTO porter (title, body, source_id) VALUES (?1, ?2, ?3)",
                    params![title, body, sid],
                )?;
                let rowid = tx.last_insert_rowid();
                tx.execute(
                    "INSERT INTO tri (rowid, title, body, source_id) VALUES (?1, ?2, ?3, ?4)",
                    params![rowid, title, body, sid],
                )?;
            }
            Ok(sid)
        });
        match &sid {
            Ok(sid) => tracing::info!(
                session = %self.session,
                source = sid,
                count = chunks.len(),
                len = text.len(),
                replaced,
                preview = %crate::log_preview(label),
                "ctx: source indexed"
            ),
            Err(e) => {
                tracing::warn!(session = %self.session, error = %e, "ctx: index write failed")
            }
        }
        sid
    }

    /// Rowids of `table` matching `query`, best first; any FTS error reads as no match.
    fn ranked(&self, table: &str, query: &str, source: Option<i64>) -> Vec<i64> {
        if query.is_empty() {
            return Vec::new();
        }
        let filter = if source.is_some() {
            " AND source_id = ?3"
        } else {
            ""
        };
        let sql = format!(
            "SELECT rowid FROM {table} WHERE {table} MATCH ?1 \
             AND source_id IN (SELECT id FROM sources WHERE session = ?2){filter} \
             ORDER BY bm25({table}, 5.0, 1.0) LIMIT {CANDIDATES}"
        );
        let mut args: Vec<Value> = vec![query.to_string().into(), self.session.clone().into()];
        args.extend(source.map(Value::from));
        let run = || -> rusqlite::Result<Vec<i64>> {
            let mut stmt = self.conn.prepare(&sql)?;
            stmt.query_map(params_from_iter(args.iter()), |r| r.get(0))?
                .collect()
        };
        run().unwrap_or_else(|e| {
            tracing::warn!(error = %e, outcome = "no match", "ctx: fts query failed");
            Vec::new()
        })
    }

    /// Best `limit` chunks of this session for `query` (optionally one source).
    pub fn search(
        &self,
        query: &str,
        source: Option<i64>,
        limit: usize,
    ) -> rusqlite::Result<Vec<Hit>> {
        let mut order: Vec<i64> = Vec::new();
        let mut scores: HashMap<i64, f64> = HashMap::new();
        for (table, min_len) in [("porter", 2), ("tri", 3)] {
            for (rank, rowid) in self
                .ranked(table, &fts_query(query, min_len), source)
                .into_iter()
                .enumerate()
            {
                let score = scores.entry(rowid).or_insert_with(|| {
                    order.push(rowid);
                    0.0
                });
                *score += 1.0 / (RRF_K + rank as f64 + 1.0);
            }
        }
        // Stable: ties keep first-seen order.
        order.sort_by(|a, b| scores[b].total_cmp(&scores[a]));
        let mut hits = Vec::new();
        for rowid in order.into_iter().take(limit) {
            let (title, body, sid): (String, String, i64) = self.conn.query_row(
                "SELECT title, body, source_id FROM porter WHERE rowid = ?1",
                [rowid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let label: String = self
                .conn
                .query_row("SELECT label FROM sources WHERE id = ?1", [sid], |r| {
                    r.get(0)
                })
                .optional()?
                // silent-ok: source row deleted between queries means empty label
                .unwrap_or_default();
            hits.push(Hit {
                source: sid,
                label,
                title,
                snippet: snippet(&body, query),
            });
        }
        tracing::info!(
            session = %self.session,
            source = ?source,
            count = hits.len(),
            preview = %crate::log_preview(query),
            "ctx: store search done"
        );
        Ok(hits)
    }

    /// Words worth searching next: tf-idf over the source's chunks, identifier-shaped words
    /// (snake_case, camelCase, digits) boosted.
    pub fn terms(&self, source: i64, n: usize) -> rusqlite::Result<Vec<String>> {
        let bodies: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT body FROM porter WHERE source_id = ?1")?;
            stmt.query_map([source], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut order: Vec<&str> = Vec::new();
        let mut tf: HashMap<&str, usize> = HashMap::new();
        let mut df: HashMap<&str, usize> = HashMap::new();
        for body in &bodies {
            let mut seen = HashSet::new();
            for w in TERM_RE.find_iter(body).map(|m| m.as_str()) {
                if STOPWORD_SET.contains(w.to_lowercase().as_str()) {
                    continue;
                }
                let count = tf.entry(w).or_insert_with(|| {
                    order.push(w);
                    0
                });
                *count += 1;
                if seen.insert(w) {
                    *df.entry(w).or_insert(0) += 1;
                }
            }
        }
        let total = bodies.len() as f64;
        let score = |w: &str| {
            let first_lower = w.chars().next().is_some_and(|c| c.is_lowercase());
            let ident = w.contains('_')
                || w.chars().any(|c| c.is_ascii_digit())
                || (first_lower && w.chars().any(|c| c.is_uppercase()));
            tf[w] as f64 * (1.0 + total / df[w] as f64).ln() * if ident { 2.0 } else { 1.0 }
        };
        order.sort_by(|a, b| score(b).total_cmp(&score(a)));
        Ok(order.into_iter().take(n).map(str::to_string).collect())
    }

    /// [`Store::cleanup_at`] now.
    pub fn cleanup(&mut self) -> rusqlite::Result<usize> {
        self.cleanup_at(now())
    }

    /// Drop every source (all sessions) older than [`MAX_AGE_DAYS`]; returns how many.
    pub fn cleanup_at(&mut self, now: f64) -> rusqlite::Result<usize> {
        let cutoff = now - MAX_AGE_DAYS * 86_400.0;
        common::store::write(&mut self.conn, |tx| {
            let old: Vec<i64> = {
                let mut stmt = tx.prepare("SELECT id FROM sources WHERE created < ?1")?;
                stmt.query_map([cutoff], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?
            };
            drop_sources(tx, &old)?;
            Ok(old.len())
        })
        .inspect(|&count| {
            if count > 0 {
                tracing::info!(count, "ctx: old sources dropped");
            }
        })
    }

    /// [`Store::throttle_at`] now.
    pub fn throttle(&mut self) -> rusqlite::Result<bool> {
        self.throttle_at(now())
    }

    /// Record one search call; false once [`SEARCH_CAP`] calls of this session fell inside the
    /// last [`SEARCH_WINDOW_S`] seconds (a model looping on search burns the very tokens this
    /// exists to save).
    pub fn throttle_at(&mut self, now: f64) -> rusqlite::Result<bool> {
        let session = self.session.clone();
        common::store::write(&mut self.conn, |tx| {
            tx.execute("DELETE FROM calls WHERE ts < ?1", [now - SEARCH_WINDOW_S])?;
            let count: i64 = tx.query_row(
                "SELECT COUNT(*) FROM calls WHERE session = ?1",
                [&session],
                |r| r.get(0),
            )?;
            if count >= SEARCH_CAP as i64 {
                tracing::warn!(session = %session, count, reason = "search cap reached", "ctx: search throttled");
                return Ok(false);
            }
            tx.execute(
                "INSERT INTO calls (session, ts) VALUES (?1, ?2)",
                params![session, now],
            )?;
            Ok(true)
        })
    }
}
