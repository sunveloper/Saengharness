//! `surf`: the keyless `web_search` backend. Metasearch over five engines, pick the best pages by
//! their snippets, fetch them through `read_url`'s guarded fetch, split into passages, keep the
//! passages that match the query + keywords (BM25). Rust reimplementation of mcpsurfr
//! (https://github.com/nkapila6/mcpsurfr @ c85c335, MIT, Nikhil Kapila) and its search layer ddgs
//! (https://github.com/deedy5/ddgs, MIT). No embedder (docs/harness.md#web_search).

pub mod engines;
pub mod extract;
pub mod pages;
pub mod passages;

use std::collections::HashSet;
use std::net::SocketAddr;

use serde::Serialize;

use self::engines::Engine;
use self::pages::Skipped;
use self::passages::{LOW_MAX, Passage};
use super::web::{Dns, ReadUrl};
use super::web_search::{Hit, SearchArgs, filter_hits, upstream_query};

/// Pages fetched per search (mcpsurfr `top_pages`).
pub const TOP_PAGES: usize = 5;
/// Passages returned (mcpsurfr `max_passages`).
pub const MAX_PASSAGES: usize = 8;
pub const LOW_CONFIDENCE: &str = "Low confidence: no passage contains the query or keyword terms, so these few may be unrelated. Retry with different keywords or synonyms, rephrase the query, or open a result with read_url.";
pub const KEYWORDS_MISSING: &str = "Low confidence: none of the keywords appear on the fetched pages, only common query words. Retry with different keywords or synonyms, rephrase the query, or open a result with read_url.";

/// Where surf searches and how it fetches (tests: local stubs, a proxy, fixed DNS).
#[derive(Debug, Clone, PartialEq)]
pub struct Surf {
    pub engines: Vec<Engine>,
    /// Plain-HTTP proxy for page fetches (tests); `None` = direct.
    pub proxy: Option<SocketAddr>,
    /// Every page host resolves to these (tests); `None` = the system resolver.
    pub dns: Option<Vec<String>>,
}

impl Default for Surf {
    fn default() -> Self {
        Self {
            engines: engines::defaults(),
            proxy: None,
            dns: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Found {
    pub results: Vec<Hit>,
    pub passages: Vec<Passage>,
    /// `keywords` (BM25 hits) | `fallback` (nothing matched) | `none` (no page usable).
    pub tier: &'static str,
    pub skipped: Vec<Skipped>,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<&'static str>,
}

/// Rank hits by their title + snippet: keyword hits first, then BM25.
pub fn pick_pages(args: &SearchArgs, hits: &[Hit], n: usize) -> Vec<String> {
    let docs: Vec<(&str, &str)> = hits
        .iter()
        .map(|h| (h.title.as_str(), h.snippet.as_str()))
        .collect();
    let s = passages::scores(&args.query, &args.keywords, &docs);
    let mut order: Vec<usize> = (0..hits.len()).collect();
    // stable: equal scores keep engine merge order
    order.sort_by(|&a, &b| s[b].total_cmp(&s[a]));
    order
        .into_iter()
        .take(n)
        .map(|i| hits[i].url.clone())
        .collect()
}

impl Surf {
    fn reader(&self) -> ReadUrl {
        let dns = match &self.dns {
            Some(ips) => Dns::Fixed(ips.clone()),
            None => Dns::System,
        };
        ReadUrl::with(self.proxy, dns)
    }

    /// The whole pipeline. Err only when every engine failed (the chain reports it).
    pub async fn search(&self, args: &SearchArgs) -> Result<Found, String> {
        let (hits, warnings) =
            engines::search_all(&self.engines, &upstream_query(args), &args.query).await;
        if hits.is_empty() && warnings.len() == self.engines.len() && !warnings.is_empty() {
            return Err(format!("every engine failed ({})", warnings.join("; ")));
        }
        let hits = filter_hits(hits, &args.allowed_domains, &args.blocked_domains);
        let urls = pick_pages(args, &hits, TOP_PAGES);
        let (pages, skipped) = pages::fetch_all(&self.reader(), &urls).await;
        let mut all: Vec<Passage> = Vec::new();
        let mut seen = HashSet::new();
        for (url, blocks) in &pages {
            for p in passages::build(url, blocks) {
                // mirrors and syndicated copies repeat the same text across pages
                if seen.insert(passages::dedupe_key(&p.text)) {
                    all.push(p);
                }
            }
        }
        let (mut chosen, mut tier) =
            passages::select(&args.query, &args.keywords, &all, MAX_PASSAGES);
        let mut note = None;
        if all.is_empty() {
            tier = "none";
        } else if tier == "fallback" {
            note = Some(LOW_CONFIDENCE);
        } else if passages::keywords_missing(&args.keywords, &all) {
            chosen.truncate(LOW_MAX);
            note = Some(KEYWORDS_MISSING);
        }
        let mut results = hits;
        results.truncate(args.max_results);
        Ok(Found {
            results,
            passages: chosen,
            tier,
            skipped,
            warnings,
            note,
        })
    }
}
