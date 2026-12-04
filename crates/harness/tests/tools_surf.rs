//! `surf` (keyless `web_search` backend): engine parsers on recorded result pages, main-content
//! extraction, readable gate, near-duplicate pages, passages, BM25, tier selection, and the whole
//! pipeline on local stubs. Fixtures: tests/fixtures/surf/ (recorded 2026-10-31, nonces redacted).
//! Rules: docs/harness.md#web_search.

use std::net::SocketAddr;

use axum::Router;
use axum::body::Body;
use axum::http::{Uri, header};
use axum::response::Response;
use harness::tools::surf::engines::{self, Engine, Kind};
use harness::tools::surf::pages::{self, Skipped};
use harness::tools::surf::passages::{self, Passage};
use harness::tools::surf::{self, Surf, extract};
use harness::tools::web_search::{Hit, SearchArgs};
use tokio::net::TcpListener;

const BING: &str = include_str!("fixtures/surf/engine_bing.html");
const BRAVE: &str = include_str!("fixtures/surf/engine_brave.html");
const DDG: &str = include_str!("fixtures/surf/engine_duckduckgo.html");
const WIKI_SEARCH: &str = include_str!("fixtures/surf/wikipedia_opensearch.json");
const WIKI_EXTRACT: &str = include_str!("fixtures/surf/wikipedia_extract.json");
const DOCS: &str = include_str!("fixtures/surf/page_docs.html");
const NEWS: &str = include_str!("fixtures/surf/page_news.html");

fn s(v: &str) -> String {
    v.to_string()
}

fn args(query: &str, keywords: &[&str]) -> SearchArgs {
    SearchArgs {
        query: query.into(),
        allowed_domains: Vec::new(),
        blocked_domains: Vec::new(),
        max_results: 10,
        keywords: keywords.iter().map(|k| s(k)).collect(),
    }
}

fn p(url: &str, heading: &str, text: &str) -> Passage {
    Passage {
        url: url.into(),
        heading: heading.into(),
        text: text.into(),
        matched: None,
    }
}

// ---- engines ---------------------------------------------------------------

#[test]
fn parses_a_recorded_duckduckgo_page() {
    let hits = engines::parse_duckduckgo(DDG);
    assert_eq!(hits.len(), 10, "{hits:#?}");
    assert_eq!(
        hits[0].url,
        "https://docs.rs/tokio/latest/tokio/task/fn.spawn_blocking.html"
    );
    assert_eq!(
        hits[0].title,
        "spawn_blocking in tokio::task - Rust - Docs.rs"
    );
    assert!(
        hits[0]
            .snippet
            .starts_with("Use spawn_blocking for short-lived"),
        "{}",
        hits[0].snippet
    );
}

#[test]
fn duckduckgo_unwraps_redirects_and_drops_ads() {
    let html = r#"<div class="result"><a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa&amp;rut=x">A &amp; B</a><a class="result__snippet">one <b>two</b></a></div>
<div class="result"><a class="result__a" href="https://duckduckgo.com/y.js?ad=1">Ad</a></div>
<div class="result"><a class="result__a" href="javascript:void(0)">Bad</a></div>"#;
    assert_eq!(
        engines::parse_duckduckgo(html),
        vec![Hit {
            title: s("A & B"),
            url: s("https://example.com/a"),
            snippet: s("one two")
        }]
    );
}

#[test]
fn parses_a_recorded_brave_page() {
    let hits = engines::parse_brave(BRAVE);
    assert!(hits.len() >= 3, "{hits:#?}");
    assert_eq!(
        hits[0].url,
        "https://docs.rs/tokio/latest/tokio/task/fn.spawn_blocking.html"
    );
    assert_eq!(hits[0].title, "spawn_blocking in tokio::task - Rust");
    assert_eq!(
        hits[0].snippet,
        "Runs the provided closure on a thread where blocking is acceptable."
    );
}

#[test]
fn parses_a_recorded_bing_page_and_unwraps_ck_links() {
    let hits = engines::parse_bing(BING);
    assert_eq!(hits.len(), 10, "{hits:#?}");
    assert!(
        hits.iter()
            .all(|h| !h.url.starts_with("https://www.bing.com/ck/")),
        "{hits:#?}"
    );
    assert!(hits.iter().all(|h| !h.title.is_empty()));
    assert_eq!(
        engines::unwrap_bing(
            "https://www.bing.com/ck/a?!&p=x&u=a1aHR0cHM6Ly9leGFtcGxlLmNvbS9h&ntb=1"
        ),
        Some(s("https://example.com/a"))
    );
    assert_eq!(engines::unwrap_bing("https://www.bing.com/ck/a?p=x"), None);
    let ad = r#"<li class="b_algo"><h2><a href="https://www.bing.com/aclick?x">Ad</a></h2></li>"#;
    assert!(engines::parse_bing(ad).is_empty());
}

#[test]
fn parses_wikipedia_opensearch_and_extract() {
    assert_eq!(
        engines::parse_wikipedia_search(WIKI_SEARCH),
        Some((
            s("Rust (programming language)"),
            s("https://en.wikipedia.org/wiki/Rust_(programming_language)")
        ))
    );
    assert_eq!(engines::parse_wikipedia_search(r#"["x",[],[],[]]"#), None);
    let text = engines::parse_wikipedia_extract(WIKI_EXTRACT).unwrap();
    assert!(
        text.starts_with("Rust is a general-purpose programming language"),
        "{text}"
    );
    let ambiguous = r#"{"query":{"pages":{"1":{"extract":"Mercury may refer to:"}}}}"#;
    assert_eq!(engines::parse_wikipedia_extract(ambiguous), None);
}

/// Serves `reply(path, query)` -> (status, content type, body); records each path + query.
async fn stub(
    reply: fn(&str, &str) -> (u16, &'static str, String),
) -> (SocketAddr, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let seen: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
    let log = seen.clone();
    let app = Router::new().fallback(move |uri: Uri, body: String| {
        let log = log.clone();
        async move {
            let q = uri.query().unwrap_or("").to_string();
            log.lock()
                .unwrap()
                .push(format!("{}?{}{}", uri.path(), q, body));
            let (status, ct, body) = reply(uri.path(), &q);
            Response::builder()
                .status(status)
                .header(header::CONTENT_TYPE, ct)
                .body(Body::from(body))
                .unwrap()
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, seen)
}

fn engine_reply(path: &str, query: &str) -> (u16, &'static str, String) {
    match path {
        "/w/api.php" if query.contains("opensearch") => (200, "application/json", s(WIKI_SEARCH)),
        "/w/api.php" => (200, "application/json", s(WIKI_EXTRACT)),
        "/ddg" => (200, "text/html", s(DDG)),
        "/brave" => (200, "text/html", s(BRAVE)),
        "/forbidden" => (403, "text/html", s("<h1>403 - Forbidden</h1>")),
        "/captcha" => (
            200,
            "text/html",
            s("<html>Please solve this captcha</html>"),
        ),
        _ => (404, "text/plain", s("no")),
    }
}

#[tokio::test]
async fn engines_run_in_parallel_merge_wikipedia_first_and_warn_per_failure() {
    let (addr, seen) = stub(engine_reply).await;
    let at = |k: Kind, path: &str| Engine::new(k, &format!("http://{addr}{path}"));
    let list = vec![
        at(Kind::Wikipedia, "/w/api.php"),
        at(Kind::Bing, "/forbidden"),
        at(Kind::Bing, "/captcha"),
        at(Kind::DuckDuckGo, "/ddg"),
        at(Kind::Brave, "/brave"),
    ];
    let (hits, warnings) = engines::search_all(&list, "tokio spawn_blocking", "tokio").await;
    assert_eq!(
        warnings,
        [s("bing: HTTP 403"), s("bing: blocked (bot check)")]
    );
    assert_eq!(
        hits[0].url,
        "https://en.wikipedia.org/wiki/Rust_(programming_language)"
    );
    // ddg and brave share the docs.rs page: deduped by URL
    assert_eq!(
        hits[1].url,
        "https://docs.rs/tokio/latest/tokio/task/fn.spawn_blocking.html"
    );
    assert_eq!(hits.iter().filter(|h| h.url == hits[1].url).count(), 1);
    let seen = seen.lock().unwrap();
    assert!(
        seen.iter()
            .any(|r| r.starts_with("/ddg?q=tokio+spawn_blocking&b=&l=wt-wt")),
        "{seen:?}"
    );
    assert!(
        seen.iter().any(|r| r.contains("search=tokio")),
        "wikipedia gets the bare query: {seen:?}"
    );
    assert!(
        seen.iter()
            .any(|r| r.starts_with("/brave?q=tokio+spawn_blocking&source=web")),
        "{seen:?}"
    );
    // mojeek dropped 2026-10-31: 403 from this IP even with browser TLS impersonation.
    let names: Vec<&str> = engines::defaults().iter().map(|e| e.kind.name()).collect();
    assert_eq!(names, ["wikipedia", "bing", "brave", "duckduckgo"]);
    assert_eq!(engines::defaults()[0].kind, Kind::Wikipedia);
}

// ---- extract ---------------------------------------------------------------

const CHROME_PAGE: &str = r##"<html><body>
<a href="#main">Skip to content</a>
<header>Site header</header><nav><a href="/a">Home</a><a href="/b">Docs</a></nav>
<div class="cookie-banner">We use cookies to make the site work for you, accept them all.</div>
<ul class="pager"><li><a href="/1">One</a></li><li><a href="/2">Two</a></li><li><a href="/3">Three</a></li></ul>
<main>
<h1>Spawning tasks</h1>
<p>The runtime runs many tasks on a small pool of threads, so a task that blocks stops every other task scheduled on that worker thread for as long as it blocks.</p>
<h2>Blocking code</h2>
<p>Move blocking work to a dedicated thread pool with spawn_blocking so the async workers keep polling other futures while the blocking call is in progress.</p>
<pre>let h = tokio::task::spawn_blocking(|| {
    work()
});</pre>
<table><tr><th>Name</th><th>Use</th></tr><tr><td>spawn</td><td>async work</td></tr></table>
<p>Anything longer than a few hundred microseconds between await points counts as blocking for this purpose in practice.</p>
</main>
<footer>Copyright footer</footer>
</body></html>"##;

#[test]
fn extraction_drops_chrome_and_keeps_code_and_tables() {
    let blocks = extract::blocks(CHROME_PAGE);
    let all: Vec<String> = blocks.iter().map(|(h, t)| format!("{h} :: {t}")).collect();
    let joined = all.join("\n");
    for gone in [
        "Skip to content",
        "Site header",
        "Home",
        "cookies",
        "One",
        "Copyright",
    ] {
        assert!(!joined.contains(gone), "{gone} kept:\n{joined}");
    }
    assert_eq!(blocks[0].0, "Spawning tasks");
    assert!(
        blocks.iter().any(|(h, t)| h == "Blocking code"
            && t == "let h = tokio::task::spawn_blocking(|| {\n    work()\n});"),
        "{joined}"
    );
    assert!(
        blocks.iter().any(|(_, t)| t == "spawn | async work"),
        "{joined}"
    );
    assert!(blocks.iter().any(|(_, t)| t == "Name | Use"), "{joined}");
}

#[test]
fn a_single_long_article_beats_a_bigger_main() {
    let long = "word ".repeat(120);
    let html = format!(
        "<main><p>{long} teaser one</p><article><p>{long} the article body</p></article><p>{long} more listing</p></main>"
    );
    let blocks = extract::blocks(&html);
    assert_eq!(blocks.len(), 1, "{blocks:?}");
    assert!(blocks[0].1.ends_with("the article body"));
}

#[test]
fn text_straight_in_divs_falls_back_to_flat_lines() {
    let html = "<body><div>First line of plain div text here.</div><div>Second line of plain div text.</div><p>x</p></body>";
    let blocks = extract::blocks(html);
    assert_eq!(
        blocks,
        vec![
            (s(""), s("First line of plain div text here.")),
            (s(""), s("Second line of plain div text.")),
            (s(""), s("x"))
        ]
    );
}

#[test]
fn inline_links_back_to_back_keep_a_space_and_code_spans_join() {
    let html = "<p><a>guide</a><a>security</a> and <code>tokio</code><span>::spawn</span></p>";
    let doc = scraper::Html::parse_fragment(html);
    let p = doc
        .select(&scraper::Selector::parse("p").unwrap())
        .next()
        .unwrap();
    assert_eq!(extract::render(&p), "guide security and tokio::spawn");
}

#[test]
fn descriptive_link_lists_stay() {
    let html = r#"<main><ul>
<li><a href="/a">PEP 779</a>: Free-threaded Python is officially supported now</li>
<li><a href="/b">PEP 649</a> and <a href="/c">PEP 749</a>: Deferred evaluation of annotations</li>
</ul></main>"#;
    let text: Vec<String> = extract::blocks(html).into_iter().map(|(_, t)| t).collect();
    assert_eq!(text.len(), 2, "{text:?}");
}

#[test]
fn recorded_docs_page_yields_content_blocks() {
    let blocks = extract::blocks(DOCS);
    let joined: String = blocks
        .iter()
        .map(|(_, t)| t.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        joined.contains("Runs the provided closure on a thread where blocking is acceptable"),
        "{joined}"
    );
    assert!(pages::readable(&joined));
}

// ---- pages -----------------------------------------------------------------

#[test]
fn readable_gate_and_content_types() {
    assert!(!pages::readable("short"));
    let nav = "Home\nDocs\nBlog\nAbout\n".repeat(20);
    assert!(!pages::readable(&nav));
    let prose = "This sentence has well over eight words in it for sure. ".repeat(10);
    assert!(pages::readable(&prose));
    assert_eq!(
        pages::page_blocks("text/html", &format!("<nav>x</nav><p>{}</p>", "a b")),
        Err(s(
            "no readable content (nav only or rendered by JavaScript)"
        ))
    );
    assert_eq!(
        pages::page_blocks("application/pdf", "%PDF"),
        Err(s("not a web page (application/pdf)"))
    );
    let plain = pages::page_blocks("text/plain; charset=utf-8", &prose).unwrap();
    assert_eq!(plain.len(), 1);
    assert!(
        pages::page_blocks("", NEWS).is_ok(),
        "no content type = HTML"
    );
}

#[test]
fn near_duplicate_pages_are_skipped_with_the_original_url() {
    let text =
        "the quick brown fox jumps over the lazy dog again and again every single day ".repeat(5);
    let page = |u: &str, extra: &str| (s(u), vec![(s(""), format!("{text}{extra}"))]);
    let mut skipped = Vec::new();
    let kept = pages::drop_near_duplicates(
        vec![
            page("https://a/1", ""),
            page("https://b/1", " plus a footer"),
            (
                s("https://c"),
                vec![(s(""), s("totally different words here"))],
            ),
        ],
        &mut skipped,
    );
    assert_eq!(
        kept.iter().map(|(u, _)| u.as_str()).collect::<Vec<_>>(),
        ["https://a/1", "https://c"]
    );
    assert_eq!(
        skipped,
        vec![Skipped {
            url: s("https://b/1"),
            reason: s("near-duplicate of https://a/1")
        }]
    );
}

// ---- passages --------------------------------------------------------------

#[test]
fn passages_merge_split_drop_and_dedupe() {
    let sentence = "Tokio runs async tasks on a pool of worker threads. ";
    let blocks = vec![
        (s("H1"), s("tiny")),
        (s("H1"), sentence.repeat(3)),
        (s("H1"), sentence.repeat(3)),
        (
            s("H2"),
            (0..40)
                .map(|i| format!("Sentence number {i} about worker threads. "))
                .collect(),
        ), // > 1200 alone: split on sentences
        (s("H3"), s("The revised deadlines are as follows:")),
        (s("H3"), s("x")),
        (s("H4"), s("short")),
    ];
    let out = passages::build("u", &blocks);
    assert_eq!(out[0].heading, "H1");
    assert!(out[0].text.starts_with("tiny Tokio"), "{:?}", out[0]);
    assert!(
        out.iter().filter(|p| p.heading == "H2").count() >= 2,
        "{out:#?}"
    );
    assert!(
        out.iter()
            .all(|p| p.text.chars().count() <= passages::MAX_PASSAGE_CHARS)
    );
    assert!(
        out.iter()
            .filter(|p| p.heading == "H2")
            .all(|p| p.text.ends_with('.')),
        "{out:#?}"
    );
    // H2's split pieces repeat the same sentences: deduped by first 200 chars
    let keys: std::collections::HashSet<_> =
        out.iter().map(|p| passages::dedupe_key(&p.text)).collect();
    assert_eq!(keys.len(), out.len());
    assert!(!out.iter().any(|p| p.text == "short"), "< 60 chars dropped");
}

#[test]
fn bm25_weighs_keywords_and_phrases_and_ignores_stopwords() {
    let docs = [
        ("", "spawn blocking runs a closure on a blocking thread"),
        ("", "spawn a task on the runtime"),
        ("", "the of and to in is"),
    ];
    let plain = passages::scores("spawn", &[], &docs);
    assert_eq!(plain[2], 0.0);
    let kw = passages::scores("spawn", &[s("spawn blocking")], &docs);
    assert!(kw[0] > kw[1], "{kw:?}");
    assert!(kw[0] - plain[0] > 3.0, "phrase bonus: {kw:?} vs {plain:?}");
    assert_eq!(passages::scores("the of", &[], &docs), vec![0.0; 3]);
    assert!(passages::scores("x", &[], &[]).is_empty());
}

#[test]
fn matched_is_a_bounded_share_of_terms() {
    let q = "tokio spawn_blocking";
    assert_eq!(passages::matched(q, &[], &p("u", "", "nothing here")), 0.0);
    assert_eq!(
        passages::matched(q, &[], &p("u", "tokio", "spawn_blocking")),
        1.0
    );
    assert_eq!(
        passages::matched(q, &[s("thread pool")], &p("u", "", "tokio thread")),
        0.5
    );
    assert_eq!(passages::matched("the", &[], &p("u", "", "the")), 0.0);
}

#[test]
fn select_tiers() {
    let many: Vec<Passage> = (0..12)
        .map(|i| {
            p(
                &format!("u{}", i % 3),
                "",
                &format!("tokio passage number {i}"),
            )
        })
        .collect();
    let (out, tier) = passages::select("tokio", &[], &many, 8);
    assert_eq!((out.len(), tier), (8, "keywords"));
    assert!(out.iter().all(|p| p.matched == Some(1.0)));
    let (out, tier) = passages::select("zebra", &[], &many, 8);
    assert_eq!(tier, "fallback");
    assert_eq!(
        out.iter().map(|p| p.url.as_str()).collect::<Vec<_>>(),
        ["u0", "u1", "u2", "u0"]
    );
    assert!(out.iter().all(|p| p.matched == Some(0.0)));
    assert!(passages::keywords_missing(&[s("zebra")], &many));
    assert!(!passages::keywords_missing(&[], &many));
    assert!(!passages::keywords_missing(&[s("Tokio")], &many));
}

// ---- pipeline --------------------------------------------------------------

fn web_reply(path: &str, query: &str) -> (u16, &'static str, String) {
    match path {
        "/search" => {
            let html = r#"<div class="result"><a class="result__a" href="http://docs.example/spawn">spawn_blocking docs</a><a class="result__snippet">Runs a blocking closure</a></div>
<div class="result"><a class="result__a" href="http://mirror.example/spawn">mirror</a></div>
<div class="result"><a class="result__a" href="http://pdf.example/a.pdf">pdf</a></div>
<div class="result"><a class="result__a" href="http://blocked.example/x">blocked</a></div>"#;
            (200, "text/html", s(html))
        }
        "/spawn" => (200, "text/html; charset=utf-8", s(DOCS)),
        "/a.pdf" => (200, "application/pdf", s("%PDF")),
        _ => {
            let _ = query;
            (404, "text/plain", s("gone"))
        }
    }
}

#[tokio::test]
async fn the_pipeline_returns_passages_skips_and_filters() {
    let (addr, _) = stub(web_reply).await;
    let surf = Surf {
        engines: vec![Engine::new(
            Kind::DuckDuckGo,
            &format!("http://{addr}/search"),
        )],
        proxy: Some(addr),
        dns: Some(vec![s("93.184.216.34")]),
    };
    let mut a = args("spawn_blocking closure", &["blocking is acceptable"]);
    a.blocked_domains = vec![s("blocked.example")];
    let found = surf.search(&a).await.unwrap();
    assert_eq!(found.tier, "keywords");
    assert!(!found.passages.is_empty());
    assert_eq!(found.passages[0].url, "http://docs.example/spawn");
    assert!(found.passages[0].matched.unwrap() > 0.0);
    assert!(
        found
            .results
            .iter()
            .all(|h| !h.url.contains("blocked.example"))
    );
    assert_eq!(
        found.skipped,
        vec![
            Skipped {
                url: s("http://pdf.example/a.pdf"),
                reason: s("Unsupported content type: application/pdf")
            },
            Skipped {
                url: s("http://mirror.example/spawn"),
                reason: s("near-duplicate of http://docs.example/spawn")
            },
        ]
    );
    assert_eq!(found.note, None);
}

#[tokio::test]
async fn the_pipeline_never_fetches_private_hosts_and_notes_low_confidence() {
    let (addr, _) = stub(|path, _| match path {
        "/search" => (200, "text/html", s(r#"<div class="result"><a class="result__a" href="http://127.0.0.1:9/x">local</a></div>
<div class="result"><a class="result__a" href="http://docs.example/spawn">docs</a></div>"#)),
        _ => (200, "text/html", s(DOCS)),
    })
    .await;
    let surf = Surf {
        engines: vec![Engine::new(
            Kind::DuckDuckGo,
            &format!("http://{addr}/search"),
        )],
        proxy: Some(addr),
        dns: Some(vec![s("93.184.216.34")]),
    };
    let found = surf.search(&args("zzqx", &[])).await.unwrap();
    assert_eq!(found.skipped[0].url, "http://127.0.0.1:9/x");
    assert!(
        found.skipped[0].reason.contains("private or reserved"),
        "{:?}",
        found.skipped
    );
    assert_eq!(found.tier, "fallback");
    assert_eq!(found.note, Some(surf::LOW_CONFIDENCE));
    assert!(found.passages.len() <= passages::LOW_MAX);

    let found = surf
        .search(&args("spawn_blocking", &["zzqx"]))
        .await
        .unwrap();
    assert_eq!(found.note, Some(surf::KEYWORDS_MISSING));
    assert!(found.passages.len() <= passages::LOW_MAX);
}

#[tokio::test]
async fn every_engine_failing_is_an_error_and_no_pages_is_tier_none() {
    let (addr, _) = stub(|path, _| match path {
        "/empty" => (200, "text/html", s("<html>no results</html>")),
        _ => (503, "text/plain", s("down")),
    })
    .await;
    let surf = Surf {
        engines: vec![Engine::new(Kind::Brave, &format!("http://{addr}/down"))],
        proxy: None,
        dns: None,
    };
    assert_eq!(
        surf.search(&args("xy", &[])).await,
        Err(s("every engine failed (brave: HTTP 503)"))
    );
    let surf = Surf {
        engines: vec![Engine::new(Kind::Brave, &format!("http://{addr}/empty"))],
        ..surf
    };
    let found = surf.search(&args("xy", &[])).await.unwrap();
    assert_eq!(
        (found.tier, found.results.len(), found.passages.len()),
        ("none", 0, 0)
    );
}

#[test]
fn pick_pages_ranks_snippet_hits_first() {
    let hit = |u: &str, t: &str| Hit {
        title: t.into(),
        url: u.into(),
        snippet: String::new(),
    };
    let hits = vec![
        hit("a", "unrelated"),
        hit("b", "tokio spawn"),
        hit("c", "spawn"),
    ];
    assert_eq!(
        surf::pick_pages(&args("tokio spawn", &[]), &hits, 2),
        ["b", "c"]
    );
    assert_eq!(Surf::default().engines.len(), 4);
}
