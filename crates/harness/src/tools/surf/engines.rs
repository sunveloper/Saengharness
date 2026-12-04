//! The four `surf` search engines, no API key: wikipedia (opensearch + extract API, JSON), bing,
//! brave (search.brave.com), duckduckgo (html.duckduckgo.com) as HTML scrapes. Mojeek dropped
//! 2026-10-31: 403 "automated queries" from the owner's IP even with browser TLS impersonation
//! (primp chrome/firefox/safari/edge), so an IP block, not a fingerprint. Request
//! shapes and selectors follow the ddgs engines. All run in parallel; a failing
//! engine becomes a warning, not an error.

use std::time::Duration;

use base64::Engine as _;
use futures_util::future::join_all;
use reqwest::Url;
use scraper::{ElementRef, Html, Selector};
use serde_json::Value;

use crate::tools::web_search::Hit;

pub const TIMEOUT: Duration = Duration::from_secs(5);
/// Engines serve their bot challenge to non-browser agents.
pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36";
// ponytail: plain reqwest TLS, no browser TLS impersonation; an engine that fingerprints TLS
// stays blocked. Upgrade: a TLS
// impersonation client, only if the smoke shows too few engines answering.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Wikipedia,
    Bing,
    Brave,
    DuckDuckGo,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Wikipedia => "wikipedia",
            Self::Bing => "bing",
            Self::Brave => "brave",
            Self::DuckDuckGo => "duckduckgo",
        }
    }

    fn default_endpoint(self) -> &'static str {
        match self {
            Self::Wikipedia => "https://en.wikipedia.org/w/api.php",
            Self::Bing => "https://www.bing.com/search",
            Self::Brave => "https://search.brave.com/search",
            Self::DuckDuckGo => "https://html.duckduckgo.com/html/",
        }
    }
}

/// One engine and where it is asked (tests point it at a local stub).
#[derive(Debug, Clone, PartialEq)]
pub struct Engine {
    pub kind: Kind,
    pub endpoint: String,
}

impl Engine {
    pub fn new(kind: Kind, endpoint: &str) -> Self {
        Self {
            kind,
            endpoint: endpoint.into(),
        }
    }
}

/// Every engine on its real endpoint, wikipedia first (ddgs priority).
pub fn defaults() -> Vec<Engine> {
    [Kind::Wikipedia, Kind::Bing, Kind::Brave, Kind::DuckDuckGo]
        .into_iter()
        .map(|k| Engine::new(k, k.default_endpoint()))
        .collect()
}

fn sel(css: &str) -> Selector {
    Selector::parse(css).unwrap() // silent-ok: constant selectors, covered by the parser tests
}

/// Text of the first match under `item`, whitespace collapsed; "" when none.
fn text_of(item: &ElementRef, css: &str) -> String {
    item.select(&sel(css))
        .next()
        .map(|e| e.text().collect::<Vec<_>>().join(" "))
        .unwrap_or_default() // silent-ok: a missing title/snippet stays empty
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn attr_of(item: &ElementRef, css: &str, attr: &str) -> Option<String> {
    item.select(&sel(css))
        .next()
        .and_then(|e| e.value().attr(attr))
        .map(str::to_string)
}

fn http_url(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?; // silent-ok: an unparseable href is a hit we skip
    matches!(url.scheme(), "http" | "https").then(|| url.to_string())
}

/// Bing `ck/a?...&u=a1<base64url>` -> the target URL.
pub fn unwrap_bing(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?; // silent-ok: not a URL = nothing to unwrap
    let u = url.query_pairs().find(|(k, _)| k == "u")?.1.into_owned();
    let b64 = u.get(2..)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(b64.trim_end_matches('='))
        .ok()?; // silent-ok: a bad payload keeps the wrapped URL
    String::from_utf8(bytes).ok()
}

/// DuckDuckGo `//duckduckgo.com/l/?uddg=<target>` -> the target URL.
fn unwrap_ddg(raw: &str) -> Option<String> {
    let abs = if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        raw.to_string()
    };
    let url = Url::parse(&abs).ok()?; // silent-ok: unparseable href skipped
    if url
        .host_str()
        .is_some_and(|h| h.ends_with("duckduckgo.com"))
        && url.path().starts_with("/l/")
    {
        let target = url.query_pairs().find(|(k, _)| k == "uddg")?.1.into_owned();
        return http_url(&target);
    }
    http_url(&abs)
}

fn hits_from(html: &str, item: &str, mut one: impl FnMut(&ElementRef) -> Option<Hit>) -> Vec<Hit> {
    let doc = Html::parse_document(html);
    doc.select(&sel(item)).filter_map(|i| one(&i)).collect()
}

pub fn parse_bing(html: &str) -> Vec<Hit> {
    hits_from(html, "li.b_algo", |i| {
        let href = attr_of(i, "h2 a", "href")?;
        if href.starts_with("https://www.bing.com/aclick?") {
            return None;
        }
        let url = if href.starts_with("https://www.bing.com/ck/a?") {
            unwrap_bing(&href).unwrap_or(href)
        } else {
            href
        };
        Some(Hit {
            title: text_of(i, "h2"),
            url: http_url(&url)?,
            snippet: text_of(i, "p"),
        })
    })
}

pub fn parse_brave(html: &str) -> Vec<Hit> {
    hits_from(html, "div[data-type=\"web\"]", |i| {
        let link = i
            .select(&sel("a[href]"))
            .find(|a| a.select(&sel("div.title")).next().is_some())?;
        let title = text_of(&link, "div.title");
        Some(Hit {
            title,
            url: http_url(link.value().attr("href")?)?,
            snippet: text_of(i, "div[class*=\"snippet\"] div[class~=\"content\"]"),
        })
    })
}

pub fn parse_duckduckgo(html: &str) -> Vec<Hit> {
    hits_from(html, "div.result", |i| {
        let url = unwrap_ddg(&attr_of(i, "a.result__a", "href")?)?;
        if url.contains("duckduckgo.com/y.js") {
            return None;
        }
        Some(Hit {
            title: text_of(i, "a.result__a"),
            url,
            snippet: text_of(i, ".result__snippet"),
        })
    })
}

/// opensearch `[query, [title], [desc], [url]]` -> (title, url) of the top match.
pub fn parse_wikipedia_search(body: &str) -> Option<(String, String)> {
    let v: Value = serde_json::from_str(body).ok()?; // silent-ok: not JSON = no hit
    let title = v.get(1)?.get(0)?.as_str()?.to_string();
    let url = v.get(3)?.get(0)?.as_str()?.to_string();
    Some((title, url))
}

/// The extract API page text; `None` for a disambiguation page ("may refer to:").
pub fn parse_wikipedia_extract(body: &str) -> Option<String> {
    let v: Value = serde_json::from_str(body).ok()?; // silent-ok: not JSON = title only
    let page = v.pointer("/query/pages")?.as_object()?.values().next()?;
    let text = page.get("extract")?.as_str()?.to_string();
    (!text.contains("may refer to:")).then_some(text)
}

/// `endpoint?params`, form-encoded.
fn with_params(endpoint: &str, params: &[(&str, &str)]) -> Result<Url, String> {
    Url::parse_with_params(endpoint, params).map_err(|e| format!("bad endpoint: {e}"))
}

async fn get_text(req: reqwest::RequestBuilder) -> Result<String, String> {
    let response = req.send().await.map_err(|e| {
        if e.is_timeout() {
            "timed out".to_string()
        } else {
            format!("request failed: {e}")
        }
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    response
        .text()
        .await
        .map_err(|e| format!("unreadable body: {e}"))
}

async fn wikipedia(
    client: &reqwest::Client,
    endpoint: &str,
    query: &str,
) -> Result<Vec<Hit>, String> {
    let body = get_text(client.get(with_params(
        endpoint,
        &[
            ("action", "opensearch"),
            ("profile", "fuzzy"),
            ("limit", "1"),
            ("search", query),
        ],
    )?))
    .await?;
    let Some((title, url)) = parse_wikipedia_search(&body) else {
        return Ok(Vec::new());
    };
    let extract_url = with_params(
        endpoint,
        &[
            ("action", "query"),
            ("format", "json"),
            ("prop", "extracts"),
            ("titles", title.as_str()),
            ("explaintext", "0"),
            ("exintro", "0"),
            ("redirects", "1"),
        ],
    )?;
    let extract = get_text(client.get(extract_url))
        .await
        .ok() // silent-ok: no extract keeps the title hit with an empty snippet
        .map(|b| parse_wikipedia_extract(&b));
    match extract {
        Some(None) => Ok(Vec::new()),
        found => Ok(vec![Hit {
            title,
            url,
            snippet: found.flatten().unwrap_or_default(), // silent-ok: see above
        }]),
    }
}

/// One engine's hits. A 200 page with no hits and a challenge marker = Err (blocked).
pub async fn run(
    client: &reqwest::Client,
    engine: &Engine,
    query: &str,
) -> Result<Vec<Hit>, String> {
    let ep = engine.endpoint.as_str();
    let (body, parse): (String, fn(&str) -> Vec<Hit>) = match engine.kind {
        Kind::Wikipedia => return wikipedia(client, ep, query).await,
        Kind::Bing => (
            get_text(
                client
                    .get(with_params(
                        ep,
                        &[("q", query), ("pq", query), ("cc", "en")],
                    )?)
                    .header(
                        "cookie",
                        "_EDGE_CD=m=en-us&u=en-us; _EDGE_S=mkt=en-us&ui=en-us",
                    ),
            )
            .await?,
            parse_bing,
        ),
        Kind::Brave => (
            get_text(
                client
                    .get(with_params(ep, &[("q", query), ("source", "web")])?)
                    .header("cookie", "useLocation=0"),
            )
            .await?,
            parse_brave,
        ),
        Kind::DuckDuckGo => (
            get_text(
                client
                    .post(ep)
                    .header("content-type", "application/x-www-form-urlencoded")
                    .body(
                        with_params(
                            "http://form.invalid/",
                            &[("q", query), ("b", ""), ("l", "wt-wt")],
                        )?
                        .query()
                        .unwrap_or("")
                        .to_string(),
                    ),
            )
            .await?,
            parse_duckduckgo,
        ),
    };
    let hits = parse(&body);
    let lower = body.to_ascii_lowercase();
    if hits.is_empty()
        && ["captcha", "anomaly", "unusual traffic", "automated queries"]
            .iter()
            .any(|m| lower.contains(m))
    {
        return Err("blocked (bot check)".into());
    }
    Ok(hits)
}

/// Every engine in parallel. Hits merged wikipedia first, then the rest round-robin (best hit of
/// each engine near the top), deduped by URL. Each failure = one `"<engine>: <reason>"` warning.
pub async fn search_all(
    engines: &[Engine],
    query: &str,
    wiki_query: &str,
) -> (Vec<Hit>, Vec<String>) {
    let client = match reqwest::Client::builder()
        .timeout(TIMEOUT)
        .user_agent(USER_AGENT)
        .no_proxy()
        .build()
    {
        Ok(c) => c,
        Err(e) => return (Vec::new(), vec![format!("search client failed: {e}")]),
    };
    let runs = join_all(engines.iter().map(|e| {
        let q = if e.kind == Kind::Wikipedia {
            wiki_query
        } else {
            query
        };
        run(&client, e, q)
    }))
    .await;
    let mut warnings = Vec::new();
    let mut lists: Vec<Vec<Hit>> = Vec::new();
    for (engine, got) in engines.iter().zip(runs) {
        match got {
            Ok(hits) => lists.push(hits),
            Err(e) => warnings.push(format!("{}: {e}", engine.kind.name())),
        }
    }
    let mut merged: Vec<Hit> = Vec::new();
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0); // silent-ok: no lists = no hits
    for i in 0..longest {
        for list in &lists {
            if let Some(h) = list.get(i)
                && !merged.iter().any(|m| m.url == h.url)
            {
                merged.push(h.clone());
            }
        }
    }
    (merged, warnings)
}
