// From claude-mem (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! Memory search: FTS5 unicode61 + trigram + word shadow, ICU4X Thai, RRF k=60 (M4.2).
//! Doc: docs/memory-store.md#search. A query holding a
//! Thai/Lao/Myanmar/Khmer/CJK/Hangul char takes the hybrid path (word index fused with the
//! trigram index, LIKE fallback); any other query takes the unicode61 path (AND, then LIKE,
//! then any-term for questions of 3+ words).

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use icu_segmenter::options::WordBreakInvariantOptions;
use icu_segmenter::{WordSegmenter, WordSegmenterBorrowed};
use regex::Regex;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};

use crate::store::{self, Observation, Order, Summary, UserPrompt};

/// `icu_segmenter` version the word shadows were built with; must equal `Cargo.lock` (test).
/// Stored in `memory_meta` key `icu_segmenter`; a mismatch re-segments every row on open.
pub const ICU_SEGMENTER_VERSION: &str = "2.3.0";
/// Most distinct terms one query sends to LIKE / MATCH (SQLite expression depth stays < 1000).
pub const MAX_SUBSTRING_TERMS: usize = 500;
/// Result page size when the caller sets none.
pub const DEFAULT_LIMIT: usize = 50;
/// Reciprocal rank fusion constant.
const RRF_K: f64 = 60.0;
/// Fewest query words before a Latin AND query with no match widens to any word.
const MIN_ANY_TERM_TOKENS: usize = 3;
/// Most terms an any-term OR query carries.
const MAX_ANY_TERMS: usize = 40;
/// Newest matching prompts scored by BM25.
const PROMPT_BM25_CANDIDATES: usize = 1000;
/// Stores smaller than this skip the document-frequency drop.
const MIN_DF_ROWS: i64 = 20;
/// A token in at least this percent of rows is dropped from the OR query.
const COMMON_DF_PERCENT: i64 = 30;
const META_KEY: &str = "icu_segmenter";

/// Search filters; empty fields do not filter. Types and concepts apply to observations only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filters {
    /// Case-insensitive project match.
    pub project: Option<String>,
    /// Observation `type` in this set.
    pub types: Vec<String>,
    /// `created_at_epoch` (ms) lower bound, inclusive.
    pub date_start: Option<i64>,
    /// `created_at_epoch` (ms) upper bound, inclusive.
    pub date_end: Option<i64>,
    /// Any of these concepts.
    pub concepts: Vec<String>,
    /// Any read/modified path containing any of these substrings.
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchOptions {
    pub filters: Filters,
    pub order: Order,
    pub limit: usize,
    pub offset: usize,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            filters: Filters::default(),
            order: Order::Relevance,
            limit: DEFAULT_LIMIT,
            offset: 0,
        }
    }
}

// ---- segmentation ----

/// Thai+Lao, Myanmar, Khmer, Hiragana+Katakana, Bopomofo+Hangul jamo, CJK ext A, CJK, Hangul,
/// CJK compatibility: scripts unicode61 cannot split into words.
fn unsegmented(c: char) -> bool {
    matches!(c as u32,
        0x0E00..=0x0EFF | 0x1000..=0x109F | 0x1780..=0x17FF | 0x3040..=0x30FF | 0x3100..=0x318F
        | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF)
}

fn has_unsegmented(s: &str) -> bool {
    s.chars().any(unsegmented)
}

fn segmenter() -> WordSegmenterBorrowed<'static> {
    WordSegmenter::new_dictionary(WordBreakInvariantOptions::default())
}

/// Dictionary words of `token` holding a letter or number (punctuation and spaces dropped).
fn words(token: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut prev = 0;
    for (i, kind) in segmenter().segment_str(token).iter_with_word_type() {
        let part = &token[prev..i];
        if i > prev && kind.is_word_like() && part.chars().any(char::is_alphanumeric) {
            out.push(part.to_string());
        }
        prev = i;
    }
    out
}

fn parts(token: &str) -> Vec<String> {
    if has_unsegmented(token) {
        words(token)
    } else {
        token
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|p| !p.is_empty())
            .map(String::from)
            .collect()
    }
}

fn push_unique(out: &mut Vec<String>, term: String) {
    if !out.contains(&term) {
        out.push(term);
    }
}

/// Query words in order, deduplicated: Thai/CJK tokens split by the ICU dictionary, other tokens
/// split on non-word chars.
pub fn segment_query(query: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in query.split_whitespace().flat_map(parts) {
        push_unique(&mut out, part);
    }
    out
}

/// Terms the trigram index can hold (>= 3 chars). A token whose parts are all shorter is kept
/// whole when it is long enough itself (zh `数据库` splits into `数据` + `库`).
pub fn trigram_terms(query: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in query.split_whitespace() {
        let parts = parts(token);
        let usable: Vec<String> = parts
            .iter()
            .filter(|p| p.chars().count() >= 3)
            .cloned()
            .collect();
        if !usable.is_empty() {
            usable.into_iter().for_each(|p| push_unique(&mut out, p));
        } else if !parts.is_empty() && token.chars().count() >= 3 {
            push_unique(&mut out, token.to_string());
        }
    }
    out
}

/// `text` with every Thai/CJK token replaced by its dictionary words joined by spaces, so the
/// word index holds each word as a token; other tokens pass through.
pub fn word_shadow(text: &str) -> String {
    static TOKEN: OnceLock<Regex> = OnceLock::new();
    let token = TOKEN.get_or_init(|| Regex::new(r"\S+").unwrap());
    token
        .replace_all(text, |c: &regex::Captures<'_>| {
            let t = &c[0];
            if has_unsegmented(t) {
                words(t).join(" ")
            } else {
                t.to_string()
            }
        })
        .into_owned()
}

/// The `seg` column of an observation: word shadow of every searchable field, one per line.
pub fn observation_shadow(
    title: &str,
    subtitle: Option<&str>,
    narrative: Option<&str>,
    facts: &[String],
    concepts: &[String],
) -> String {
    [
        title.to_string(),
        // silent-ok: Option, a missing subtitle/narrative is an empty field
        subtitle.unwrap_or_default().to_string(),
        // silent-ok: Option, a missing subtitle/narrative is an empty field
        narrative.unwrap_or_default().to_string(),
        facts.join("\n"),
        concepts.join(" "),
    ]
    .iter()
    .filter(|t| !t.is_empty())
    .map(|t| word_shadow(t))
    .collect::<Vec<_>>()
    .join("\n")
}

/// The `seg` column of a summary (request, investigated, learned, completed, next_steps, notes).
pub fn summary_shadow(fields: &[Option<String>]) -> String {
    fields
        .iter()
        .flatten()
        .filter(|t| !t.is_empty())
        .map(|t| word_shadow(t))
        .collect::<Vec<_>>()
        .join("\n")
}

// ---- match expressions ----

fn quote(term: &str) -> String {
    format!("\"{}\"", term.replace('"', "\"\""))
}

fn latin_tokens(query: &str) -> Vec<&str> {
    query
        .split_whitespace()
        .filter(|t| t.chars().any(char::is_alphanumeric))
        .collect()
}

/// Every word token quoted and ANDed (no phrase); no word token: the whole query as one phrase.
fn fts_query(query: &str) -> String {
    let tokens = latin_tokens(query);
    if tokens.is_empty() {
        return quote(query);
    }
    tokens
        .iter()
        .map(|t| quote(t))
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// The OR form of [`fts_query`] for 3+ word queries (natural-language questions); else None.
///
/// Tokens are deduplicated case-insensitively (first order kept) and capped at
/// [`MAX_ANY_TERMS`]. With `rows >= MIN_DF_ROWS` tokens whose document frequency is >=
/// [`COMMON_DF_PERCENT`]% of `rows` are dropped (rarest first order); when every token is
/// common the rarest one is kept.
fn any_term_query(conn: &Connection, table: &Table, query: &str) -> Option<String> {
    let all = latin_tokens(query);
    if all.len() < MIN_ANY_TERM_TOKENS {
        return None;
    }
    let mut seen = HashSet::new();
    let mut tokens: Vec<&str> = all
        .into_iter()
        .filter(|t| seen.insert(t.to_lowercase()))
        .take(MAX_ANY_TERMS)
        .collect();
    match document_frequencies(conn, table, &tokens) {
        Ok(Some((rows, df))) => {
            let mut keyed: Vec<(i64, &str)> = df.into_iter().zip(tokens.iter().copied()).collect();
            keyed.sort_by_key(|(d, _)| *d); // stable: equal df keep query order
            let common = |d: i64| d * 100 >= rows * COMMON_DF_PERCENT;
            let kept: Vec<&str> = keyed
                .iter()
                .filter(|(d, _)| !common(*d))
                .map(|(_, t)| *t)
                .collect();
            tracing::info!(
                table = table.name,
                rows,
                tokens = tokens.len(),
                kept = kept.len().max(1),
                "memory-search: any-term df drop"
            );
            tokens = if kept.is_empty() {
                vec![keyed[0].1]
            } else {
                kept
            };
        }
        Ok(None) => {}
        Err(e) => tracing::warn!(
            table = table.name,
            error = %e,
            "memory-search: any-term df lookup failed, keeping all tokens"
        ),
    }
    Some(
        tokens
            .iter()
            .map(|t| quote(t))
            .collect::<Vec<_>>()
            .join(" OR "),
    )
}

/// (row count, df per token) from an `fts5vocab` temp table over the word index; None for a
/// store below [`MIN_DF_ROWS`]. A token the index has no plain entry for counts as df 0.
fn document_frequencies(
    conn: &Connection,
    table: &Table,
    tokens: &[&str],
) -> rusqlite::Result<Option<(i64, Vec<i64>)>> {
    let rows: i64 = conn.query_row(&format!("SELECT count(*) FROM {}", table.name), [], |r| {
        r.get(0)
    })?;
    if rows < MIN_DF_ROWS {
        return Ok(None);
    }
    let vocab = format!("temp.{}_fts_vocab", table.name);
    conn.execute_batch(&format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS {vocab} USING fts5vocab(main, {}_fts, 'row')",
        table.name
    ))?;
    let mut stmt = conn.prepare(&format!("SELECT doc FROM {vocab} WHERE term = ?"))?;
    let mut df = Vec::with_capacity(tokens.len());
    for t in tokens {
        let d: Option<i64> = stmt
            .query_row([t.to_lowercase()], |r| r.get(0))
            .optional()?;
        df.push(d.unwrap_or(0));
    }
    Ok(Some((rows, df)))
}

/// Word-index query; None when a Thai/CJK token holds punctuation (meant literally, left to the
/// trigram and LIKE lists) or when no word remains.
fn word_query(query: &str) -> Option<String> {
    let literal = query
        .split_whitespace()
        .any(|t| has_unsegmented(t) && t.chars().any(|c| !(c.is_alphanumeric() || is_mark(c))));
    if literal {
        return None;
    }
    let terms = segment_query(query);
    (!terms.is_empty()).then(|| {
        terms
            .iter()
            .take(MAX_SUBSTRING_TERMS)
            .map(|t| quote(t))
            .collect::<Vec<_>>()
            .join(" AND ")
    })
}

/// Combining marks of the scripts we segment (Thai/Lao/Myanmar/Khmer vowel and tone signs) and
/// the general combining blocks; `char::is_alphanumeric` excludes them.
fn is_mark(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x0E31 | 0x0E34..=0x0E3A | 0x0E47..=0x0E4E | 0x0EB1 | 0x0EB4..=0x0EBC
        | 0x0EC8..=0x0ECE | 0x102B..=0x103E | 0x1056..=0x1059 | 0x105E..=0x1060 | 0x1062..=0x1064
        | 0x1067..=0x106D | 0x1071..=0x1074 | 0x1082..=0x108D | 0x108F | 0x109A..=0x109D
        | 0x17B4..=0x17D3 | 0x17DD | 0x3099..=0x309A)
}

fn trigram_query(terms: &[String]) -> Option<String> {
    let usable: Vec<String> = terms
        .iter()
        .filter(|t| t.chars().count() >= 3)
        .take(MAX_SUBSTRING_TERMS)
        .map(|t| quote(t))
        .collect();
    (!usable.is_empty()).then(|| usable.join(" AND "))
}

/// LIKE terms: runs of Thai/CJK and runs of anything else but whitespace, deduplicated, capped.
fn substring_terms(query: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_kind = None;
    for c in query.chars() {
        let kind = if c.is_whitespace() {
            None
        } else {
            Some(unsegmented(c))
        };
        if kind != cur_kind && !cur.is_empty() {
            push_unique(&mut out, std::mem::take(&mut cur));
        }
        if kind.is_some() {
            cur.push(c);
        }
        cur_kind = kind;
    }
    if !cur.is_empty() {
        push_unique(&mut out, cur);
    }
    out.truncate(MAX_SUBSTRING_TERMS);
    if out.is_empty() {
        out.push(query.to_string());
    }
    out
}

fn like_pattern(term: &str) -> String {
    let mut out = String::from("%");
    for c in term.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

// ---- tables ----

struct Table {
    name: &'static str,
    cols: &'static str,
    /// Columns the LIKE fallback scans.
    text_cols: &'static [&'static str],
    /// Column of changed files (`files_modified` / `files_edited`).
    changed_files: &'static str,
    /// Observations only: `type` and `concepts` filters apply.
    observations: bool,
}

const OBSERVATIONS: Table = Table {
    name: "observations",
    cols: store::OBS_COLS,
    text_cols: &["title", "subtitle", "narrative", "facts", "concepts"],
    changed_files: "files_modified",
    observations: true,
};

const SUMMARIES: Table = Table {
    name: "summaries",
    cols: store::SUM_COLS,
    text_cols: &[
        "request",
        "investigated",
        "learned",
        "completed",
        "next_steps",
        "notes",
    ],
    changed_files: "files_edited",
    observations: false,
};

trait Hit {
    fn key(&self) -> (i64, i64);
}

impl Hit for Observation {
    fn key(&self) -> (i64, i64) {
        (self.created_at_epoch, self.id)
    }
}

impl Hit for Summary {
    fn key(&self) -> (i64, i64) {
        (self.created_at_epoch, self.id)
    }
}

fn prefixed(cols: &str) -> String {
    cols.split(',')
        .map(|c| format!("t.{}", c.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `AND`-joined filter conditions on alias `t` (empty string: no filter).
fn filter_clause(table: &Table, f: &Filters, args: &mut Vec<Value>) -> String {
    let mut conds = Vec::new();
    if let Some(project) = &f.project {
        conds.push("t.project = ? COLLATE NOCASE".to_string());
        args.push(Value::Text(project.clone()));
    }
    if table.observations && !f.types.is_empty() {
        conds.push(format!(
            "t.type IN ({})",
            vec!["?"; f.types.len()].join(", ")
        ));
        args.extend(f.types.iter().cloned().map(Value::Text));
    }
    if let Some(start) = f.date_start {
        conds.push("t.created_at_epoch >= ?".into());
        args.push(Value::Integer(start));
    }
    if let Some(end) = f.date_end {
        conds.push("t.created_at_epoch <= ?".into());
        args.push(Value::Integer(end));
    }
    if table.observations && !f.concepts.is_empty() {
        let any =
            vec!["EXISTS (SELECT 1 FROM json_each(t.concepts) WHERE value = ?)"; f.concepts.len()];
        conds.push(format!("({})", any.join(" OR ")));
        args.extend(f.concepts.iter().cloned().map(Value::Text));
    }
    if !f.files.is_empty() {
        let one = format!(
            "EXISTS (SELECT 1 FROM json_each(t.files_read) WHERE value LIKE ? ESCAPE '\\') \
             OR EXISTS (SELECT 1 FROM json_each(t.{}) WHERE value LIKE ? ESCAPE '\\')",
            table.changed_files
        );
        conds.push(format!(
            "({})",
            vec![format!("({one})"); f.files.len()].join(" OR ")
        ));
        for file in &f.files {
            let pattern = like_pattern(file);
            args.push(Value::Text(pattern.clone()));
            args.push(Value::Text(pattern));
        }
    }
    conds.join(" AND ")
}

fn and(clause: &str) -> String {
    if clause.is_empty() {
        String::new()
    } else {
        format!("AND {clause}")
    }
}

fn date_order(order: Order) -> &'static str {
    match order {
        Order::DateAsc => "ORDER BY t.created_at_epoch ASC, t.id ASC",
        _ => "ORDER BY t.created_at_epoch DESC, t.id DESC",
    }
}

fn run<T>(
    conn: &Connection,
    sql: &str,
    args: Vec<Value>,
    map: fn(&Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    conn.prepare(sql)?
        .query_map(params_from_iter(args), map)?
        .collect()
}

/// Rows of an FTS index `index` matching `expr`, filtered; `paged` = (limit, offset) or a
/// window with no offset.
#[allow(clippy::too_many_arguments)]
fn fts_rows<T>(
    conn: &Connection,
    table: &Table,
    index: &str,
    expr: &str,
    opts: &SearchOptions,
    ranked: bool,
    page: (usize, usize),
    map: fn(&Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    let mut args = vec![Value::Text(expr.to_string())];
    let filter = filter_clause(table, &opts.filters, &mut args);
    let order = if ranked || opts.order == Order::Relevance {
        format!("ORDER BY {index}.rank")
    } else {
        date_order(opts.order).to_string()
    };
    args.push(Value::Integer(page.0 as i64));
    args.push(Value::Integer(page.1 as i64));
    let sql = format!(
        "SELECT {cols} FROM {name} t JOIN {index} ON {index}.rowid = t.id
         WHERE {index} MATCH ? {filter} {order} LIMIT ? OFFSET ?",
        cols = prefixed(table.cols),
        name = table.name,
        filter = and(&filter),
    );
    run(conn, &sql, args, map)
}

fn substring_rows<T>(
    conn: &Connection,
    table: &Table,
    query: &str,
    opts: &SearchOptions,
    page: (usize, usize),
    map: fn(&Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    let mut args = Vec::new();
    let mut groups = Vec::new();
    for term in substring_terms(query) {
        let pattern = like_pattern(&term);
        let ors: Vec<String> = table
            .text_cols
            .iter()
            .map(|c| format!("t.{c} LIKE ? ESCAPE '\\'"))
            .collect();
        args.extend(std::iter::repeat_n(Value::Text(pattern), ors.len()));
        groups.push(format!("({})", ors.join(" OR ")));
    }
    let filter = filter_clause(table, &opts.filters, &mut args);
    args.push(Value::Integer(page.0 as i64));
    args.push(Value::Integer(page.1 as i64));
    let sql = format!(
        "SELECT {cols} FROM {name} t WHERE ({groups}) {filter} {order} LIMIT ? OFFSET ?",
        cols = prefixed(table.cols),
        name = table.name,
        groups = groups.join(" AND "),
        filter = and(&filter),
        order = date_order(opts.order),
    );
    run(conn, &sql, args, map)
}

/// RRF (k=60) of ranked lists; date orders merge and re-sort by (epoch, id) instead.
fn fuse<T: Hit + Clone>(lists: &[Vec<T>], order: Order) -> Vec<T> {
    let mut rows: Vec<T> = Vec::new();
    let mut score: HashMap<i64, f64> = HashMap::new();
    for list in lists {
        let mut seen: HashSet<i64> = HashSet::new();
        for (idx, row) in list.iter().enumerate() {
            let id = row.key().1;
            if !seen.insert(id) {
                continue;
            }
            let s = score.entry(id).or_insert(0.0);
            if *s == 0.0 {
                rows.push(row.clone());
            }
            *s += 1.0 / (RRF_K + idx as f64 + 1.0);
        }
    }
    match order {
        Order::DateAsc => rows.sort_by_key(Hit::key),
        Order::DateDesc => rows.sort_by_key(|r| std::cmp::Reverse(r.key())),
        Order::Relevance => rows.sort_by(|a, b| {
            score[&b.key().1]
                .total_cmp(&score[&a.key().1])
                .then(b.key().cmp(&a.key()))
        }),
    }
    rows
}

fn search_table<T: Hit + Clone>(
    conn: &Connection,
    table: &Table,
    query: &str,
    opts: &SearchOptions,
    map: fn(&Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    let page = (opts.limit, opts.offset);
    let query = query.trim();
    if query.is_empty() {
        let mut args = Vec::new();
        let filter = filter_clause(table, &opts.filters, &mut args);
        if filter.is_empty() {
            tracing::warn!(
                table = table.name,
                "memory-search: empty query and no filter, nothing to match"
            );
            return Ok(Vec::new());
        }
        args.push(Value::Integer(page.0 as i64));
        args.push(Value::Integer(page.1 as i64));
        let sql = format!(
            "SELECT {} FROM {} t WHERE {filter} {} LIMIT ? OFFSET ?",
            prefixed(table.cols),
            table.name,
            date_order(opts.order)
        );
        return run(conn, &sql, args, map);
    }

    if has_unsegmented(query) {
        if query.chars().count() >= 3 {
            let window = (opts.limit + opts.offset).min(MAX_SUBSTRING_TERMS);
            let word = match word_query(query) {
                Some(expr) => fts_rows(
                    conn,
                    table,
                    &format!("{}_fts_word", table.name),
                    &expr,
                    opts,
                    true,
                    (window, 0),
                    map,
                )?,
                None => Vec::new(),
            };
            let tri = match trigram_query(&trigram_terms(query)) {
                Some(expr) => fts_rows(
                    conn,
                    table,
                    &format!("{}_fts_tri", table.name),
                    &expr,
                    opts,
                    true,
                    (window, 0),
                    map,
                )?,
                None => Vec::new(),
            };
            let (n_word, n_tri) = (word.len(), tri.len());
            let fused = fuse(&[word, tri], opts.order);
            if !fused.is_empty() {
                tracing::info!(
                    table = table.name,
                    word = n_word,
                    trigram = n_tri,
                    fused = fused.len(),
                    "memory-search: hybrid path"
                );
                return Ok(fused
                    .into_iter()
                    .skip(opts.offset)
                    .take(opts.limit)
                    .collect());
            }
        }
        let rows = substring_rows(conn, table, query, opts, page, map)?;
        tracing::info!(
            table = table.name,
            rows = rows.len(),
            "memory-search: substring path"
        );
        return Ok(rows);
    }

    let index = format!("{}_fts", table.name);
    let has_any =
        |rows: &[T], probe: &dyn Fn() -> rusqlite::Result<Vec<T>>| -> rusqlite::Result<bool> {
            Ok(!rows.is_empty() || (opts.offset > 0 && !probe()?.is_empty()))
        };
    let expr = fts_query(query);
    let rows = fts_rows(conn, table, &index, &expr, opts, false, page, map)?;
    if has_any(&rows, &|| {
        fts_rows(conn, table, &index, &expr, opts, false, (1, 0), map)
    })? {
        tracing::info!(
            table = table.name,
            rows = rows.len(),
            "memory-search: fts path"
        );
        return Ok(rows);
    }
    // unicode61 folds Latin glued to ideographs (`retry重试`) into one token: try substrings.
    let sub = substring_rows(conn, table, query, opts, page, map)?;
    if has_any(&sub, &|| {
        substring_rows(conn, table, query, opts, (1, 0), map)
    })? {
        tracing::info!(
            table = table.name,
            rows = sub.len(),
            "memory-search: substring path"
        );
        return Ok(sub);
    }
    match any_term_query(conn, table, query) {
        Some(expr) => {
            let rows = fts_rows(conn, table, &index, &expr, opts, false, page, map)?;
            tracing::info!(
                table = table.name,
                rows = rows.len(),
                "memory-search: any-term path"
            );
            Ok(rows)
        }
        None => Ok(sub),
    }
}

/// Observations matching `query` under `opts` (see module doc for the paths).
pub fn search_observations(
    conn: &Connection,
    query: &str,
    opts: &SearchOptions,
) -> rusqlite::Result<Vec<Observation>> {
    search_table(conn, &OBSERVATIONS, query, opts, store::observation_row)
}

/// Summaries matching `query`; `types` and `concepts` filters are ignored.
pub fn search_summaries(
    conn: &Connection,
    query: &str,
    opts: &SearchOptions,
) -> rusqlite::Result<Vec<Summary>> {
    search_table(conn, &SUMMARIES, query, opts, store::summary_row)
}

/// BM25 (k1 1.2, b 0.75) of `cands` (all of which contain every term) for `terms`. idf is
/// computed over the candidate set (`ln(1 + (n - df + 0.5) / (df + 0.5))`, never negative), tf =
/// case-insensitive occurrences (min 1: LIKE folds more than `to_lowercase`), length = words.
/// Ties newest first; `cands` arrive newest first and the sort is stable.
fn bm25_prompts(cands: Vec<UserPrompt>, terms: &[String]) -> Vec<UserPrompt> {
    const K1: f64 = 1.2;
    const B: f64 = 0.75;
    let n = cands.len() as f64;
    if n == 0.0 {
        return cands;
    }
    let lowered: Vec<String> = cands.iter().map(|p| p.prompt_text.to_lowercase()).collect();
    let lens: Vec<f64> = lowered
        .iter()
        .map(|t| t.split_whitespace().count().max(1) as f64)
        .collect();
    let avg = lens.iter().sum::<f64>() / n;
    let tf = |text: &str, term: &str| text.matches(&term.to_lowercase()).count().max(1) as f64;
    let mut scored: Vec<(f64, UserPrompt)> = Vec::with_capacity(cands.len());
    let idf: Vec<f64> = terms
        .iter()
        .map(|t| {
            let df = lowered
                .iter()
                .filter(|l| l.contains(&t.to_lowercase()))
                .count() as f64;
            (1.0 + (n - df + 0.5) / (df + 0.5)).ln()
        })
        .collect();
    for (i, p) in cands.into_iter().enumerate() {
        let score: f64 = terms
            .iter()
            .zip(&idf)
            .map(|(t, idf)| {
                let f = tf(&lowered[i], t);
                idf * f * (K1 + 1.0) / (f + K1 * (1.0 - B + B * lens[i] / avg))
            })
            .sum();
        scored.push((score, p));
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored.into_iter().map(|(_, p)| p).collect()
}

/// User prompts containing every term of `query` in any order (one LIKE per term), BM25-ranked
/// under `Relevance` (see [`bm25_prompts`]), else newest first unless `DateAsc`; project and
/// date filters only. Empty query needs a filter.
pub fn search_user_prompts(
    conn: &Connection,
    query: &str,
    opts: &SearchOptions,
) -> rusqlite::Result<Vec<UserPrompt>> {
    let f = &opts.filters;
    let mut conds = Vec::new();
    let mut args = Vec::new();
    if let Some(project) = &f.project {
        conds.push("t.project = ? COLLATE NOCASE");
        args.push(Value::Text(project.clone()));
    }
    if let Some(start) = f.date_start {
        conds.push("t.created_at_epoch >= ?");
        args.push(Value::Integer(start));
    }
    if let Some(end) = f.date_end {
        conds.push("t.created_at_epoch <= ?");
        args.push(Value::Integer(end));
    }
    let query = query.trim();
    if query.is_empty() {
        if conds.is_empty() {
            tracing::warn!(
                table = "user_prompts",
                "memory-search: empty query and no filter, nothing to match"
            );
            return Ok(Vec::new());
        }
    } else {
        for term in substring_terms(query) {
            conds.push("t.prompt_text LIKE ? ESCAPE '\\'");
            args.push(Value::Text(like_pattern(&term)));
        }
        if opts.order == Order::Relevance {
            // ponytail: scores at most PROMPT_BM25_CANDIDATES newest matches; upgrade to an FTS index.
            args.push(Value::Integer(PROMPT_BM25_CANDIDATES as i64));
            args.push(Value::Integer(0));
            let sql = format!(
                "SELECT {} FROM user_prompts t WHERE {} {} LIMIT ? OFFSET ?",
                prefixed(store::PROMPT_COLS),
                conds.join(" AND "),
                date_order(Order::DateDesc)
            );
            let cands = run(conn, &sql, args, store::prompt_row)?;
            return Ok(bm25_prompts(cands, &substring_terms(query))
                .into_iter()
                .skip(opts.offset)
                .take(opts.limit)
                .collect());
        }
    }
    args.push(Value::Integer(opts.limit as i64));
    args.push(Value::Integer(opts.offset as i64));
    let sql = format!(
        "SELECT {} FROM user_prompts t WHERE {} {} LIMIT ? OFFSET ?",
        prefixed(store::PROMPT_COLS),
        conds.join(" AND "),
        date_order(opts.order)
    );
    run(conn, &sql, args, store::prompt_row)
}

// ---- ICU version ----

/// Re-segments every observation and summary when the stored `icu_segmenter` stamp differs from
/// [`ICU_SEGMENTER_VERSION`] (new dictionary data splits words differently), then stamps it.
/// Returns how many rows changed `seg`; 0 when the stamp already matches. Call once on open.
pub fn ensure_segmenter_version(conn: &mut Connection) -> rusqlite::Result<usize> {
    let stamp: Option<String> = conn
        .query_row(
            "SELECT value FROM memory_meta WHERE key = ?1",
            [META_KEY],
            |r| r.get(0),
        )
        .optional()?;
    if stamp.as_deref() == Some(ICU_SEGMENTER_VERSION) {
        return Ok(0);
    }
    let list = |s: String| {
        serde_json::from_str::<Vec<String>>(&s)
            .map_err(|e| tracing::warn!(error = %e, reason = "stored list unparsable, treated as empty", "memory-search: reindex list invalid"))
            .unwrap_or_default()
    };
    let mut changed: Vec<(&str, i64, String)> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT id, title, subtitle, narrative, facts, concepts, seg FROM observations",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?;
        for row in rows {
            let (id, title, subtitle, narrative, facts, concepts, seg) = row?;
            let fresh = observation_shadow(
                &title,
                subtitle.as_deref(),
                narrative.as_deref(),
                &list(facts),
                &list(concepts),
            );
            if fresh != seg {
                changed.push(("observations", id, fresh));
            }
        }
        let mut stmt =
            conn.prepare("SELECT id, request, investigated, learned, completed, next_steps, notes, seg FROM summaries")?;
        let rows = stmt.query_map([], |r| {
            let fields: Vec<Option<String>> =
                (1..=6).map(|i| r.get(i)).collect::<rusqlite::Result<_>>()?;
            Ok((r.get::<_, i64>(0)?, fields, r.get::<_, String>(7)?))
        })?;
        for row in rows {
            let (id, fields, seg) = row?;
            let fresh = summary_shadow(&fields);
            if fresh != seg {
                changed.push(("summaries", id, fresh));
            }
        }
    }
    common::store::write(conn, |tx| {
        for (table, id, seg) in &changed {
            tx.execute(
                &format!("UPDATE {table} SET seg = ?1 WHERE id = ?2"),
                params![seg, id],
            )?;
        }
        tx.execute(
            "INSERT INTO memory_meta (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![META_KEY, ICU_SEGMENTER_VERSION],
        )?;
        Ok(())
    })?;
    tracing::info!(
        from = stamp.as_deref().unwrap_or("none"),
        to = ICU_SEGMENTER_VERSION,
        rows = changed.len(),
        "memory-search: segmenter version stamped"
    );
    Ok(changed.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct Row(i64, i64);
    impl Hit for Row {
        fn key(&self) -> (i64, i64) {
            (self.0, self.1)
        }
    }

    #[test]
    fn fuse_counts_a_repeated_id_once_per_list() {
        // id 1 repeats in list a; id 2 is first in list b. Equal scores would need 1 counted once.
        let a = vec![Row(10, 1), Row(10, 1), Row(10, 3)];
        let b = vec![Row(10, 2)];
        let ids: Vec<i64> = fuse(&[a, b], Order::Relevance)
            .iter()
            .map(|r| r.1)
            .collect();
        // 1: 1/61, 2: 1/61 (tie, same epoch: id desc), 3: 1/63 (third slot, repeat skipped idx kept)
        assert_eq!(ids, vec![2, 1, 3]);
    }

    #[test]
    fn fuse_ties_go_to_the_newer_row() {
        let a = vec![Row(5, 9)];
        let b = vec![Row(7, 1)];
        let ids: Vec<i64> = fuse(&[a, b], Order::Relevance)
            .iter()
            .map(|r| r.1)
            .collect();
        assert_eq!(ids, vec![1, 9]);
    }
}
