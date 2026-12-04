//! Passage search: split fetched pages into ~600-char passages and keep the ones that answer the
//! query. Follows the mcpsurfr passage search minus the embedder (docs/harness.md#web_search):
//! BM25 alone ranks; where mcpsurfr would re-rank with MobileBERT, BM25 order stands.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

pub const PASSAGE_CHARS: usize = 600;
pub const MAX_PASSAGE_CHARS: usize = 1200;
/// Shorter bits (bylines, dates) keep merging with what follows.
pub const MIN_PASSAGE_CHARS: usize = 200;
pub const MIN_KEEP_CHARS: usize = 60;
/// Nothing matched: return at most this many, at most [`LOW_PER_PAGE`] per page.
pub const LOW_MAX: usize = 4;
pub const LOW_PER_PAGE: usize = 2;

static WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[a-z0-9][a-z0-9+#_.-]*[a-z0-9+#]|[a-z0-9]").unwrap());
const STOP: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "do", "does", "for", "from", "has",
    "have", "how", "i", "in", "is", "it", "its", "of", "on", "or", "that", "the", "their", "this",
    "to", "was", "what", "when", "where", "which", "who", "why", "will", "with", "you", "your",
];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Passage {
    pub url: String,
    pub heading: String,
    pub text: String,
    /// Share of query + keyword terms present (0-1, 2 decimals); set by [`select`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched: Option<f64>,
}

pub fn tokens(text: &str) -> Vec<String> {
    WORD.find_iter(&text.to_lowercase())
        .map(|m| m.as_str().to_string())
        .filter(|t| !STOP.contains(&t.as_str()))
        .collect()
}

fn len(s: &str) -> usize {
    s.chars().count()
}

fn cut(s: &str, n: usize) -> String {
    common::text::clip_chars(s, n).to_owned()
}

/// "The revised deadlines are as follows:" belongs with the list after it; capped.
fn lead_in(buf: &str) -> bool {
    buf.trim_end().ends_with(':') && len(buf) < MAX_PASSAGE_CHARS
}

/// Dedupe key: first 200 chars of the lowercased, whitespace-collapsed text.
pub fn dedupe_key(text: &str) -> String {
    cut(
        &text
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        200,
    )
}

/// Sentence split on `.`/`!`/`?` + whitespace, keeping the punctuation (Python
/// `re.split(r"(?<=[.!?])\s+")`; the regex crate has no lookbehind).
fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        cur.push(c);
        if matches!(c, '.' | '!' | '?') && chars.peek().is_some_and(|n| n.is_whitespace()) {
            while chars.peek().is_some_and(|n| n.is_whitespace()) {
                chars.next();
            }
            out.push(std::mem::take(&mut cur));
        }
    }
    out.push(cur);
    out
}

/// Merge small blocks under one heading up to ~600 chars, split huge ones on sentences (code on
/// lines), drop < 60 chars, dedupe within the page.
pub fn build(url: &str, blocks: &[(String, String)]) -> Vec<Passage> {
    let mut passages = Vec::new();
    let mut push = |heading: &str, text: String| {
        passages.push(Passage {
            url: url.into(),
            heading: heading.into(),
            text,
            matched: None,
        })
    };
    let mut emit = |heading: &str, text: &str| {
        if len(text) < MIN_KEEP_CHARS {
            return;
        }
        if len(text) <= MAX_PASSAGE_CHARS {
            push(heading, text.into());
            return;
        }
        let (sep, units) = if text.contains('\n') {
            ("\n", text.split('\n').map(str::to_string).collect())
        } else {
            (" ", sentences(text))
        };
        let mut buf = String::new();
        for unit in units {
            if !buf.is_empty() && len(&buf) + len(&unit) > PASSAGE_CHARS && !lead_in(&buf) {
                push(heading, buf.trim().into());
                buf.clear();
            }
            buf.push_str(&unit);
            buf.push_str(sep);
        }
        if !buf.trim().is_empty() {
            push(heading, cut(buf.trim(), MAX_PASSAGE_CHARS));
        }
    };
    let (mut cur_heading, mut buf) = (String::new(), String::new());
    for (heading, text) in blocks {
        let full = len(&buf) + len(text) > PASSAGE_CHARS && !lead_in(&buf);
        if !buf.is_empty() && len(&buf) >= MIN_PASSAGE_CHARS && (*heading != cur_heading || full) {
            emit(&cur_heading, buf.trim());
            buf.clear();
        }
        if buf.is_empty() {
            cur_heading = heading.clone();
        }
        buf.push_str(text);
        buf.push(' ');
    }
    if !buf.trim().is_empty() {
        emit(&cur_heading, buf.trim());
    }
    let mut seen = HashSet::new();
    passages.retain(|p| seen.insert(dedupe_key(&p.text)));
    passages
}

/// BM25 (k1 1.5, b 0.75) over `heading + text` for the query terms (weight 1 each) plus the
/// keywords (+2 per term); +3 per multi-word keyword found verbatim.
pub fn scores(query: &str, keywords: &[String], docs: &[(&str, &str)]) -> Vec<f64> {
    let mut terms: HashMap<String, f64> = HashMap::new();
    for t in tokens(query) {
        *terms.entry(t).or_default() += 1.0;
    }
    for k in keywords {
        for t in tokens(k) {
            *terms.entry(t).or_default() += 2.0;
        }
    }
    let toks: Vec<Vec<String>> = docs
        .iter()
        .map(|(h, t)| tokens(&format!("{h} {t}")))
        .collect();
    let n = toks.len();
    if n == 0 || terms.is_empty() {
        return vec![0.0; n];
    }
    let avg = toks.iter().map(Vec::len).sum::<usize>() as f64 / n as f64;
    let mut df: HashMap<&str, f64> = HashMap::new();
    for d in &toks {
        for t in d.iter().map(String::as_str).collect::<HashSet<_>>() {
            *df.entry(t).or_default() += 1.0;
        }
    }
    let (k1, b) = (1.5, 0.75);
    let phrases: Vec<String> = keywords
        .iter()
        .filter(|k| k.trim().contains(' '))
        .map(|k| k.to_lowercase())
        .collect();
    toks.iter()
        .zip(docs)
        .map(|(d, (_, text))| {
            let mut tf: HashMap<&str, f64> = HashMap::new();
            for t in d {
                *tf.entry(t.as_str()).or_default() += 1.0;
            }
            let dl = d.len() as f64;
            let mut s = 0.0;
            for (t, weight) in &terms {
                let Some(&f) = tf.get(t.as_str()) else {
                    continue;
                };
                let df = df[t.as_str()];
                let idf = (1.0 + (n as f64 - df + 0.5) / (df + 0.5)).ln();
                s += weight * idf * f * (k1 + 1.0) / (f + k1 * (1.0 - b + b * dl / avg.max(1e-9)));
            }
            let low = text.to_lowercase();
            s + phrases.iter().filter(|p| low.contains(p.as_str())).count() as f64 * 3.0
        })
        .collect()
}

/// Share of the query and keyword terms in the passage: 0 = none, 1 = all.
pub fn matched(query: &str, keywords: &[String], p: &Passage) -> f64 {
    let terms: HashSet<String> = tokens(query)
        .into_iter()
        .chain(keywords.iter().flat_map(|k| tokens(k)))
        .collect();
    if terms.is_empty() {
        return 0.0;
    }
    let doc: HashSet<String> = tokens(&format!("{} {}", p.heading, p.text))
        .into_iter()
        .collect();
    let share = terms.intersection(&doc).count() as f64 / terms.len() as f64;
    (share * 100.0).round() / 100.0
}

/// Pick passages: keyword hits by score, capped at `max` -> tier `keywords`; no hit at all ->
/// tier `fallback` (first <= 4 passages in page order, <= 2 per page; the caller adds the note).
pub fn select(
    query: &str,
    keywords: &[String],
    passages: &[Passage],
    max: usize,
) -> (Vec<Passage>, &'static str) {
    let docs: Vec<(&str, &str)> = passages
        .iter()
        .map(|p| (p.heading.as_str(), p.text.as_str()))
        .collect();
    let s = scores(query, keywords, &docs);
    let mut hits: Vec<usize> = (0..passages.len()).filter(|&i| s[i] > 0.0).collect();
    hits.sort_by(|&a, &b| s[b].total_cmp(&s[a]));
    let (picked, tier) = if hits.is_empty() {
        let mut per_page: HashMap<&str, usize> = HashMap::new();
        let picked: Vec<usize> = (0..passages.len())
            .filter(|&i| {
                let n = per_page.entry(passages[i].url.as_str()).or_default();
                *n += 1;
                *n <= LOW_PER_PAGE
            })
            .take(LOW_MAX.min(max))
            .collect();
        (picked, "fallback")
    } else {
        hits.truncate(max);
        (hits, "keywords")
    };
    let out = picked
        .into_iter()
        .map(|i| Passage {
            matched: Some(matched(query, keywords, &passages[i])),
            ..passages[i].clone()
        })
        .collect();
    (out, tier)
}

/// True when keywords were given and none of their terms appear in any passage.
pub fn keywords_missing(keywords: &[String], passages: &[Passage]) -> bool {
    let wanted: HashSet<String> = keywords.iter().flat_map(|k| tokens(k)).collect();
    !wanted.is_empty()
        && !passages.iter().any(|p| {
            tokens(&format!("{} {}", p.heading, p.text))
                .iter()
                .any(|t| wanted.contains(t))
        })
}
