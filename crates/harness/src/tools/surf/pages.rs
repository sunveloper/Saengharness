//! Fetch the picked pages in parallel through `read_url`'s guarded fetch (SSRF, redirect and
//! byte caps), extract blocks, drop unreadable and near-duplicate pages. Follows the mcpsurfr
//! page fetcher (`fetch_all_blocks`, `_readable`, `drop_near_duplicates`).

use std::collections::HashSet;
use std::time::Duration;

use futures_util::future::join_all;
use serde::Serialize;

use super::extract::{self, Blocks};
use crate::tools::web::ReadUrl;

pub const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const TEXT_TYPES: &[&str] = &["text/html", "application/xhtml", "text/plain"];
const UNREADABLE: &str = "no readable content (nav only or rendered by JavaScript)";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Skipped {
    pub url: String,
    pub reason: String,
}

/// Nav scraps only (JS-rendered sites, login walls): too short, or hardly a sentence.
pub fn readable(text: &str) -> bool {
    let total = text.chars().count();
    if total < 200 {
        return false;
    }
    let prose: usize = text
        .split('\n')
        .filter(|l| l.split_whitespace().count() >= 8)
        .map(|l| l.chars().count())
        .sum();
    prose >= 500 || prose as f64 >= 0.2 * total as f64
}

/// A fetched body as blocks: HTML extracted, plain text one block; other types refused.
pub fn page_blocks(content_type: &str, body: &str) -> Result<Blocks, String> {
    let lower = content_type.to_ascii_lowercase();
    let lower = if lower.trim().is_empty() {
        "text/html".into()
    } else {
        lower
    };
    if !TEXT_TYPES.iter().any(|t| lower.starts_with(t)) {
        let bare = lower.split(';').next().unwrap_or("").trim().to_string(); // silent-ok: split always yields one item
        return Err(format!("not a web page ({bare})"));
    }
    let mut blocks = if lower.starts_with("text/plain") {
        Vec::new()
    } else {
        extract::blocks(body)
    };
    if blocks.is_empty() {
        let text = body.split_whitespace().collect::<Vec<_>>().join(" ");
        if !text.is_empty() {
            blocks.push((String::new(), text));
        }
    }
    let joined: Vec<&str> = blocks.iter().map(|(_, t)| t.as_str()).collect();
    if !readable(&joined.join("\n")) {
        return Err(UNREADABLE.into());
    }
    Ok(blocks)
}

fn shingles(text: &str) -> HashSet<Vec<String>> {
    let words: Vec<String> = text
        .to_lowercase()
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let n = 5;
    if words.len() < n {
        return HashSet::from([words]);
    }
    words.windows(n).map(<[String]>::to_vec).collect()
}

/// Keep the first of pages sharing > 80% of their 5-word runs (against the smaller page, so a
/// mirror with extra chrome still counts); the rest go to `skipped` as `near-duplicate of <url>`.
pub fn drop_near_duplicates(
    pages: Vec<(String, Blocks)>,
    skipped: &mut Vec<Skipped>,
) -> Vec<(String, Blocks)> {
    let mut kept: Vec<(String, Blocks)> = Vec::new();
    let mut sets: Vec<HashSet<Vec<String>>> = Vec::new();
    for (url, blocks) in pages {
        let text: Vec<&str> = blocks.iter().map(|(_, t)| t.as_str()).collect();
        let sh = shingles(&text.join("\n"));
        let dup = kept.iter().zip(&sets).find(|(_, ks)| {
            sh.intersection(ks).count() as f64 > 0.8 * sh.len().min(ks.len()) as f64
        });
        match dup {
            Some(((first, _), _)) => skipped.push(Skipped {
                url,
                reason: format!("near-duplicate of {first}"),
            }),
            None => {
                kept.push((url, blocks));
                sets.push(sh);
            }
        }
    }
    kept
}

/// Fetch `urls` in parallel (page order kept). Returns the usable pages and the skipped ones.
pub async fn fetch_all(reader: &ReadUrl, urls: &[String]) -> (Vec<(String, Blocks)>, Vec<Skipped>) {
    let found = join_all(urls.iter().map(|u| reader.fetch_page(u, FETCH_TIMEOUT))).await;
    let mut pages = Vec::new();
    let mut skipped = Vec::new();
    for (url, got) in urls.iter().zip(found) {
        match got.and_then(|(ct, body)| page_blocks(&ct, &body)) {
            Ok(blocks) => pages.push((url.clone(), blocks)),
            Err(reason) => skipped.push(Skipped {
                url: url.clone(),
                reason,
            }),
        }
    }
    let pages = drop_near_duplicates(pages, &mut skipped);
    (pages, skipped)
}
