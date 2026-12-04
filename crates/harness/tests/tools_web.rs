// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! read_url: fetch, SSRF guard, readable-text extraction, plus the schema clamp and the fetch limits.
//! A local axum server stands in for the remote host: `ReadUrl::with(Some(addr), ..)` sends
//! every request through it as a plain-HTTP proxy. Rules: docs/harness.md#read_url.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::body::Body;
use axum::http::{StatusCode, Uri, header};
use axum::response::Response;
use harness::tools::web::{Dns, ReadUrl, is_blocked_address};
use harness::tools::{Tool, ToolCtx, ToolError};
use serde_json::{Value, json};
use tokio::net::TcpListener;

/// One canned reply: status, headers, body.
type Reply = (u16, Vec<(&'static str, String)>, String);

/// Serves `reply(path)` on a local port; the counter = requests seen.
async fn serve(reply: fn(&str) -> Reply) -> (SocketAddr, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let app = Router::new().fallback(move |uri: Uri| {
        let seen = seen.clone();
        async move {
            seen.fetch_add(1, Ordering::SeqCst);
            let (status, headers, body) = reply(uri.path());
            let mut res = Response::builder().status(StatusCode::from_u16(status).unwrap());
            for (k, v) in headers {
                res = res.header(k, v);
            }
            res.body(Body::from(body)).unwrap()
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, calls)
}

fn lookup(ips: &[&str]) -> Dns {
    Dns::Fixed(ips.iter().map(|ip| ip.to_string()).collect())
}

/// Success value: one 200 page at `https://example.com/article`, no DNS check.
async fn success_value(body: &'static str, content_type: &'static str) -> Value {
    let (addr, _) = serve_fixed(body, content_type).await;
    let tool = ReadUrl::with(Some(addr), Dns::Skip);
    let out = tool.read("http://example.com/article", 20_000).await;
    serde_json::from_str(&out).unwrap()
}

async fn serve_fixed(
    body: &'static str,
    content_type: &'static str,
) -> (SocketAddr, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let app = Router::new().fallback(move || {
        let seen = seen.clone();
        async move {
            seen.fetch_add(1, Ordering::SeqCst);
            Response::builder()
                .status(200)
                .header(header::CONTENT_TYPE, content_type)
                .body(Body::from(body))
                .unwrap()
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, calls)
}

fn text(v: &Value) -> &str {
    assert!(v.get("errorMessage").is_none(), "{v}");
    v["text"].as_str().unwrap()
}

#[tokio::test]
async fn extracts_readable_html_text_beyond_front_loaded_boilerplate() {
    let boilerplate: String = (0..80)
        .map(|i| format!(".unused-{i} {{ color: red; }}\n"))
        .collect();
    let html = format!(
        r#"
      <!doctype html>
      <html>
        <head>
          <title>Research Source</title>
          <meta name="description" content="A concise source description.">
          <style>{boilerplate}</style>
          <script>window.noise = true</script>
        </head>
        <body>
          <header>Top navigation should disappear</header>
          <main>
            <article>
              <h1>Important Answer</h1>
              <p>The web researcher should see this useful paragraph.</p>
              <p>React 19 useActionState returns state, a form action, and pending state.</p>
            </article>
          </main>
          <footer>Footer boilerplate should disappear</footer>
        </body>
      </html>
    "#
    );
    let v = success_value(Box::leak(html.into_boxed_str()), "text/html; charset=utf-8").await;
    let t = text(&v);
    assert_eq!(v["title"], "Research Source");
    assert_eq!(v["description"], "A concise source description.");
    assert!(t.contains("Important Answer"), "{t}");
    assert!(t.contains("useActionState returns state"), "{t}");
    assert!(
        !t.contains(".unused-") && !t.contains("Top navigation"),
        "{t}"
    );
}

#[tokio::test]
async fn prefers_article_content_over_a_larger_page_main_area() {
    let files: String = (0..40).map(|i| format!("<a>file-{i}.ts</a>")).collect();
    let html = format!(
        r#"<html><head><title>Repository Page</title></head><body><main>
            <section><h2>Folders and files</h2>{files}</section>
            <article class="markdown-body"><h1>Project README</h1>
              <p>This is the source content the researcher needs.</p></article>
          </main></body></html>"#
    );
    let v = success_value(Box::leak(html.into_boxed_str()), "text/html; charset=utf-8").await;
    let t = text(&v);
    assert!(
        t.contains("Project README") && t.contains("source content"),
        "{t}"
    );
    assert!(
        !t.contains("Folders and files") && !t.contains("file-39.ts"),
        "{t}"
    );
}

#[tokio::test]
async fn does_not_add_spaces_between_syntax_highlighted_code_tokens() {
    let v = success_value(
        "<main><pre><span>const</span> <span>answer</span><span>=</span><span>42</span><span>;</span></pre></main>",
        "text/html; charset=utf-8",
    )
    .await;
    assert!(text(&v).contains("const answer=42;"), "{v}");
}

#[tokio::test]
async fn leaves_invalid_numeric_html_entities_unchanged() {
    let v = success_value(
        "<main><p>Bad entity: &#9999999999;</p></main>",
        "text/html; charset=utf-8",
    )
    .await;
    assert!(text(&v).contains("Bad entity: &#9999999999;"), "{v}");
}

#[tokio::test]
async fn rejects_non_http_urls() {
    let out = ReadUrl::with(None, Dns::Skip)
        .read("file:///etc/passwd", 20_000)
        .await;
    assert_eq!(
        out,
        r#"{"url":"file:///etc/passwd","errorMessage":"Only http:// and https:// URLs are supported"}"#
    );
}

fn ctx() -> ToolCtx {
    ToolCtx {
        cwd: std::env::temp_dir(),
        session_dir: std::env::temp_dir(),
        read_allow: vec![],
        read_allow_all: false,
    }
}

#[tokio::test]
async fn rejects_non_http_urls_at_the_tool_schema_boundary() {
    let tool = ReadUrl::with(None, Dns::Skip);
    let err = tool
        .call(json!({"url": "file:///etc/passwd"}), &ctx())
        .await
        .unwrap_err();
    assert_eq!(
        err,
        ToolError::Invalid(
            "Invalid parameters for read_url:\n- url: URL must use http:// or https://".into()
        )
    );
    let err = tool
        .call(json!({"url": "not a url"}), &ctx())
        .await
        .unwrap_err();
    assert_eq!(
        err,
        ToolError::Invalid(
            "Invalid parameters for read_url:\n- url: Invalid URL\n- url: URL must use http:// or https://"
                .into()
        )
    );
    let err = tool
        .call(
            json!({"url": "https://a.example", "max_chars": 1500.5}),
            &ctx(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        err,
        ToolError::Invalid(
            "Invalid parameters for read_url:\n- max_chars: Invalid input: expected int, received number".into()
        )
    );
    let names: Vec<String> = harness::tools::all(&std::env::temp_dir(), None)
        .iter()
        .map(|t| t.def().name)
        .collect();
    assert!(names.contains(&"read_url".to_string()), "{names:?}");
}

#[tokio::test]
async fn truncates_extracted_text_to_max_chars_and_the_schema_clamps_it() {
    let body: &'static str =
        Box::leak(format!("<main><p>{}</p></main>", "word ".repeat(1_000)).into_boxed_str());
    let (addr, _) = serve_fixed(body, "text/html").await;
    let tool = ReadUrl::with(Some(addr), Dns::Skip);
    let v: Value =
        serde_json::from_str(&tool.read("http://example.com/long", 1_000).await).unwrap();
    assert_eq!(v["truncated"], true);
    let t = text(&v);
    assert!(
        t.chars().count() <= 1_030 && t.ends_with("\n\n[Content truncated]"),
        "{t}"
    );

    // Out-of-range max_chars is clamped to 1000..=50000, not rejected.
    let v: Value = serde_json::from_str(
        &tool
            .call(
                json!({"url": "http://example.com/long", "max_chars": 10}),
                &ctx(),
            )
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(v["truncated"], true);
    let v: Value = serde_json::from_str(
        &tool
            .call(
                json!({"url": "http://example.com/long", "max_chars": 999_999}),
                &ctx(),
            )
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(v["truncated"], false);
}

#[tokio::test]
async fn returns_pretty_printed_json_for_json_responses() {
    let v = success_value(r#"{"name":"Saengharness","answer":42}"#, "application/json").await;
    let t = text(&v);
    assert!(
        t.contains(r#""name": "Saengharness""#) && t.contains(r#""answer": 42"#),
        "{t}"
    );
}

#[tokio::test]
async fn supports_vendor_json_content_types() {
    let v = success_value(r#"{"type":"metadata"}"#, "application/ld+json").await;
    assert!(text(&v).contains(r#""type": "metadata""#), "{v}");
}

#[tokio::test]
async fn extracts_markdown_frontmatter_into_metadata_and_omits_it_from_text() {
    let v = success_value(
        "---\ntitle: \"Readable Docs\"\ndescription: 'A useful docs page'\n---\n# First Heading\nBody with &middot; entity.",
        "text/markdown; charset=utf-8",
    )
    .await;
    let t = text(&v);
    assert_eq!(v["title"], "Readable Docs");
    assert_eq!(v["description"], "A useful docs page");
    assert!(t.starts_with("# First Heading"), "{t}");
    assert!(
        t.contains("Body with * entity.") && !t.contains("title:"),
        "{t}"
    );
}

#[tokio::test]
async fn supports_crlf_markdown_frontmatter() {
    let v = success_value(
        "---\r\ntitle: CRLF Docs\r\n---\r\n# Body",
        "text/markdown; charset=utf-8",
    )
    .await;
    assert_eq!(v["title"], "CRLF Docs");
    assert_eq!(text(&v), "# Body");
}

#[tokio::test]
async fn a_success_keeps_the_ts_key_order() {
    let (addr, _) = serve_fixed(
        "<html><head><title>T</title><meta content=\"D\" property=\"og:description\"></head><main><p>Hi</p></main></html>",
        "text/html",
    )
    .await;
    let out = ReadUrl::with(Some(addr), Dns::Skip)
        .read("http://example.com", 20_000)
        .await;
    assert_eq!(
        out,
        r#"{"url":"http://example.com","finalUrl":"http://example.com/","status":200,"contentType":"text/html","title":"T","description":"D","text":"Hi","truncated":false}"#
    );
}

#[tokio::test]
async fn refuses_bad_status_unsupported_types_and_oversized_bodies() {
    let (addr, _) = serve(|path| match path {
        "/missing" => (
            404,
            vec![("content-type", "text/html".into())],
            "gone".into(),
        ),
        "/image" => (
            200,
            vec![("content-type", "image/png".into())],
            "png".into(),
        ),
        "/big" => (
            200,
            vec![("content-type", "text/plain".into())],
            "x".repeat(2_000_001),
        ),
        _ => (
            200,
            vec![("content-type", "text/html".into())],
            "<p> </p>".into(),
        ),
    })
    .await;
    let tool = ReadUrl::with(Some(addr), Dns::Skip);
    let err = |out: String| serde_json::from_str::<Value>(&out).unwrap()["errorMessage"].clone();
    assert_eq!(
        err(tool.read("http://example.com/missing", 20_000).await),
        "Failed to fetch URL: 404 Not Found"
    );
    assert_eq!(
        err(tool.read("http://example.com/image", 20_000).await),
        "Unsupported content type: image/png"
    );
    assert_eq!(
        err(tool.read("http://example.com/big", 20_000).await),
        "Response is too large (2000001 bytes)"
    );
    assert_eq!(
        err(tool.read("http://example.com/empty", 20_000).await),
        "No readable text found at URL"
    );
}

#[test]
fn classifies_private_reserved_and_public_addresses() {
    for ip in [
        "127.0.0.1",
        "10.1.2.3",
        "172.16.0.1",
        "192.168.0.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "::1",
        "fc00::1",
        "fe80::1",
        "::ffff:127.0.0.1",
        "not-an-ip",
    ] {
        assert!(is_blocked_address(ip), "{ip}");
    }
    for ip in ["8.8.8.8", "93.184.216.34", "2606:2800:220:1::1"] {
        assert!(!is_blocked_address(ip), "{ip}");
    }
}

#[tokio::test]
async fn rejects_ip_literal_private_hosts_without_fetching() {
    let out = ReadUrl::with(None, Dns::System)
        .read("http://169.254.169.254/latest/meta-data/", 20_000)
        .await;
    assert_eq!(
        out,
        r#"{"url":"http://169.254.169.254/latest/meta-data/","errorMessage":"Refusing to fetch private or reserved address: 169.254.169.254"}"#
    );
}

#[tokio::test]
async fn rejects_hostnames_that_resolve_to_a_private_address() {
    let (addr, calls) = serve_fixed("<p>secret</p>", "text/html").await;
    let out = ReadUrl::with(Some(addr), lookup(&["10.0.0.5"]))
        .read("http://intranet.example.com/secrets", 20_000)
        .await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        out,
        r#"{"url":"http://intranet.example.com/secrets","errorMessage":"Host \"intranet.example.com\" resolves to a private or reserved address (10.0.0.5)"}"#
    );
}

#[tokio::test]
async fn allows_hostnames_that_resolve_to_a_public_address() {
    let (addr, _) = serve_fixed("<main><p>Public content</p></main>", "text/html").await;
    let out = ReadUrl::with(Some(addr), lookup(&["93.184.216.34"]))
        .read("http://example.com/page", 20_000)
        .await;
    let v: Value = serde_json::from_str(&out).unwrap();
    assert!(text(&v).contains("Public content"), "{v}");
}

/// DNS rebinding: the check sees a public address, a second lookup would return loopback. The
/// fetch must connect to the checked address, so the local server is never reached.
#[tokio::test]
async fn the_fetch_connects_to_the_address_that_passed_the_check() {
    let (addr, calls) = serve_fixed("<p>internal</p>", "text/html").await;
    // 198.18.0.1: public per the ipaddr.js 1.9.1 ranges, not routed in practice.
    let tool = ReadUrl::with(None, lookup(&["198.18.0.1"]));
    let url = format!("http://localhost:{}/admin", addr.port());
    let _ = tokio::time::timeout(
        std::time::Duration::from_millis(1500),
        tool.read(&url, 1000),
    )
    .await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "fetch re-resolved the host"
    );
}

#[tokio::test]
async fn blocks_a_redirect_that_points_at_an_internal_address() {
    let (addr, calls) = serve(|_| {
        (
            302,
            vec![(
                "location",
                "http://169.254.169.254/latest/meta-data/".into(),
            )],
            String::new(),
        )
    })
    .await;
    let out = ReadUrl::with(Some(addr), lookup(&["93.184.216.34"]))
        .read("http://public.example.com/start", 20_000)
        .await;
    // First hop fetched and 302'd; the target is rejected before a second fetch.
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        out,
        r#"{"url":"http://public.example.com/start","errorMessage":"Refusing to fetch private or reserved address: 169.254.169.254"}"#
    );
}

#[tokio::test]
async fn stops_after_too_many_redirects() {
    let (addr, calls) = serve(|_| {
        (
            302,
            vec![("location", "http://example.com/loop".into())],
            String::new(),
        )
    })
    .await;
    let out = ReadUrl::with(Some(addr), lookup(&["93.184.216.34"]))
        .read("http://example.com/loop", 20_000)
        .await;
    // Initial request + 5 redirect follows, then bail out.
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    assert_eq!(
        out,
        r#"{"url":"http://example.com/loop","errorMessage":"Too many redirects (>5)"}"#
    );
}

#[tokio::test]
async fn rejects_a_malformed_redirect_location() {
    let (addr, _) = serve(|_| (302, vec![("location", "http://".into())], String::new())).await;
    let out = ReadUrl::with(Some(addr), lookup(&["93.184.216.34"]))
        .read("http://example.com/start", 20_000)
        .await;
    assert_eq!(
        out,
        r#"{"url":"http://example.com/start","errorMessage":"Invalid redirect location: http://"}"#
    );
}

/// Re-exec target for `logs_carry_the_host_never_the_full_url`; a no-op unless `LOG_PROBE` is set.
#[tokio::test]
#[ignore]
async fn log_probe_child() {
    if std::env::var("LOG_PROBE").is_err() {
        return;
    }
    let (addr, _) = serve_fixed("<p>hello</p>", "text/html").await;
    ReadUrl::with(Some(addr), Dns::Skip)
        .read("http://example.com/article?token=probe-sekrit-7731", 1000)
        .await;
    ReadUrl::with(None, Dns::System)
        .read("http://10.0.0.1/x?token=probe-sekrit-7731", 1000)
        .await;
}

#[test]
fn logs_carry_the_host_never_the_full_url() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tools_web::log_probe_child",
            "--ignored",
            "--nocapture",
        ])
        .env("LOG_PROBE", "1")
        .env("HARNESS_LOG_LEVEL", "debug")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("read_url: done"),
        "probe did not run: {stderr}"
    );
    assert!(stderr.contains("read_url: failed"), "{stderr}");
    assert!(!stderr.contains("probe-sekrit-7731"), "{stderr}");
    assert!(stderr.contains(r#""host":"example.com""#), "{stderr}");
}

mod web_search {
    use harness::tools::surf::Surf;
    use harness::tools::surf::engines::{Engine, Kind};
    use harness::tools::web_search::{
        Backend, CC_KEY_ENV, CC_URL_ENV, Hit, SearchArgs, WebSearch, backends_from, filter_hits,
        parse_args, upstream_query,
    };

    use super::*;

    const DDG: &str = include_str!("fixtures/surf/engine_duckduckgo.html");

    fn hit(url: &str) -> Hit {
        Hit {
            title: "t".into(),
            url: url.into(),
            snippet: String::new(),
        }
    }

    fn args(input: Value) -> SearchArgs {
        parse_args(&input).unwrap()
    }

    #[test]
    fn domain_filters_match_subdomains_and_ignore_www() {
        let hits = vec![
            hit("https://docs.rs/a"),
            hit("https://www.tokio.rs/b"),
            hit("https://blog.tokio.rs/c"),
            hit("https://notdocs.rs/d"),
        ];
        let urls = |v: Vec<Hit>| v.into_iter().map(|h| h.url).collect::<Vec<_>>();
        assert_eq!(
            urls(filter_hits(hits.clone(), &["tokio.rs".into()], &[])),
            ["https://www.tokio.rs/b", "https://blog.tokio.rs/c"]
        );
        assert_eq!(
            urls(filter_hits(
                hits,
                &[],
                &["docs.rs".into(), "blog.tokio.rs".into()]
            )),
            ["https://www.tokio.rs/b", "https://notdocs.rs/d"]
        );
    }

    #[test]
    fn args_validate_and_build_the_site_query() {
        let a = args(
            json!({"query": " tokio watch ", "allowed_domains": ["docs.rs", "tokio.rs"],
                            "blocked_domains": "[\"reddit.com\"]", "max_results": 99,
                            "keywords": ["watch channel", " "]}),
        );
        assert_eq!(a.max_results, 20);
        assert_eq!(a.keywords, ["watch channel"]);
        assert_eq!(
            upstream_query(&a),
            "tokio watch (site:docs.rs OR site:tokio.rs) -site:reddit.com"
        );
        assert_eq!(args(json!({"query": "ab"})).max_results, 10);
        let err =
            parse_args(&json!({"query": "a", "allowed_domains": [3], "keywords": 5})).unwrap_err();
        assert_eq!(
            err,
            ToolError::Invalid("Invalid parameters for web_search:\n- query: Query must be at least 2 characters\n- allowed_domains: Invalid input: expected string, received number\n- keywords: Invalid input: expected string, received number".into())
        );
        assert!(parse_args(&json!({})).is_err());
    }

    /// Serves one JSON body on any path and records the uri + authorization of each request.
    async fn json_stub(
        status: u16,
        body: Value,
    ) -> (String, Arc<std::sync::Mutex<Vec<(String, String)>>>) {
        let seen: Arc<std::sync::Mutex<Vec<(String, String)>>> = Arc::default();
        let log = seen.clone();
        let app = Router::new().fallback(move |uri: Uri, headers: axum::http::HeaderMap| {
            let (log, body) = (log.clone(), body.clone());
            async move {
                let mut log = log.lock().unwrap();
                log.push(("uri".into(), uri.to_string()));
                if let Some(v) = headers.get("authorization") {
                    log.push(("authorization".into(), v.to_str().unwrap().into()));
                }
                Response::builder()
                    .status(status)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap()
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}/v1/web_search"), seen)
    }

    /// A surf backend on a local DuckDuckGo stub serving the recorded page; page fetches go to
    /// the same stub (proxy) and get a 404, so they land in `skipped`.
    async fn local_surf() -> (Backend, Arc<AtomicUsize>) {
        let (addr, calls) = serve(|path| {
            if path == "/html/" {
                (200, vec![("content-type", "text/html".into())], DDG.into())
            } else {
                (404, vec![], String::new())
            }
        })
        .await;
        let surf = Surf {
            engines: vec![Engine::new(
                Kind::DuckDuckGo,
                &format!("http://{addr}/html/"),
            )],
            proxy: Some(addr),
            dns: Some(vec!["10.0.0.1".into()]),
        };
        (Backend::Surf(surf), calls)
    }

    #[tokio::test]
    async fn surf_returns_results_and_passage_fields() {
        let (surf, _) = local_surf().await;
        let out = WebSearch::with_backends(vec![surf])
            .call(
                json!({"query": "tokio spawn_blocking", "allowed_domains": ["docs.rs"], "max_results": 2}),
                &ctx(),
            )
            .await
            .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["query"], "tokio spawn_blocking");
        assert_eq!(v["source"], "surf");
        let results = v["results"].as_array().unwrap();
        assert_eq!(results.len(), 2, "{v}");
        assert!(
            results
                .iter()
                .all(|r| r["url"].as_str().unwrap().starts_with("https://docs.rs/"))
        );
        assert_eq!(v["tier"], "none", "every page refused: {v}");
        assert!(
            v["skipped"].as_array().unwrap().iter().all(|s| s["reason"]
                .as_str()
                .unwrap()
                .contains("private or reserved")),
            "{v}"
        );
        assert!(v["passages"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn every_backend_failing_is_one_error_result_naming_each() {
        let (cc, _) = json_stub(503, json!({"error": {"message": "overloaded"}})).await;
        let (addr, _) = serve(|_| (503, vec![], String::new())).await;
        let tool = WebSearch::with_backends(vec![
            Backend::Claude {
                url: cc,
                key: String::new(),
            },
            Backend::Surf(Surf {
                engines: vec![Engine::new(Kind::Brave, &format!("http://{addr}/search"))],
                proxy: None,
                dns: None,
            }),
        ]);
        let v: Value =
            serde_json::from_str(&tool.search(&args(json!({"query": "xy"}))).await).unwrap();
        assert_eq!(
            v["errorMessage"],
            "Every search backend failed (claude: HTTP 503: overloaded; surf: every engine failed (brave: HTTP 503)). Try again later or open a known URL with read_url."
        );
    }

    #[tokio::test]
    async fn the_claude_backend_wins_and_carries_the_thread_key() {
        let (url, seen) = json_stub(
            200,
            json!({"results": [
                {"title": "watch", "url": "https://docs.rs/tokio/watch", "snippet": ""},
                {"title": "x", "url": "https://x.com/a", "snippet": ""}
            ]}),
        )
        .await;
        let (surf, surf_calls) = local_surf().await;
        let tool = WebSearch::with_backends(vec![
            Backend::Claude {
                url,
                key: "saengharness-thread-7".into(),
            },
            surf,
        ]);
        let v: Value = serde_json::from_str(
            &tool
                .search(&args(
                    json!({"query": "tokio watch", "blocked_domains": ["x.com"]}),
                ))
                .await,
        )
        .unwrap();
        assert_eq!(v["source"], "claude");
        assert_eq!(
            v["results"],
            json!([{"title": "watch", "url": "https://docs.rs/tokio/watch", "snippet": ""}])
        );
        assert!(seen.lock().unwrap().contains(&(
            "authorization".into(),
            "Bearer saengharness-thread-7".into()
        )));
        assert_eq!(
            surf_calls.load(Ordering::SeqCst),
            0,
            "fallback ran after a success"
        );
    }

    /// D8: a cc-api failure falls to surf; returns (cc requests after 2 calls, second result).
    async fn cc_memo(status: u16) -> (usize, Value) {
        let (url, seen) = json_stub(status, json!({"error": {"message": "nope"}})).await;
        let (surf, _) = local_surf().await;
        let tool = WebSearch::with_backends(vec![
            Backend::Claude {
                url,
                key: String::new(),
            },
            surf,
        ]);
        let call = || async {
            serde_json::from_str::<Value>(
                &tool.search(&args(json!({"query": "tokio spawn"}))).await,
            )
            .unwrap()
        };
        let first = call().await;
        assert_eq!(first["source"], "surf", "{first}");
        assert_eq!(
            first["warnings"][0],
            format!("claude: HTTP {status}: nope"),
            "{first}"
        );
        let second = call().await;
        assert_eq!(second["source"], "surf");
        let hits = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, _)| k == "uri")
            .count();
        (hits, second)
    }

    #[tokio::test]
    async fn a_cc_429_or_401_skips_cc_for_the_rest_of_the_run() {
        for status in [429, 401] {
            let (hits, second) = cc_memo(status).await;
            assert_eq!(hits, 1, "HTTP {status}: cc asked again");
            assert_eq!(
                second["warnings"][0],
                format!("claude skipped (HTTP {status} earlier in this run)"),
                "{second}"
            );
        }
    }

    #[tokio::test]
    async fn a_transient_cc_failure_is_retried_next_call() {
        let (hits, second) = cc_memo(503).await;
        assert_eq!(hits, 2);
        assert_eq!(second["warnings"][0], "claude: HTTP 503: nope", "{second}");
    }

    #[test]
    fn the_env_picks_cc_then_surf() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        let names = |chain: Vec<Backend>| {
            chain
                .iter()
                .map(|b| match b {
                    Backend::Claude { .. } => "claude",
                    Backend::Surf(_) => "surf",
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(names(backends_from(env(&[]))), ["surf"]);
        assert_eq!(names(backends_from(env(&[(CC_URL_ENV, " ")]))), ["surf"]);
        let full = backends_from(env(&[
            (CC_URL_ENV, "http://127.0.0.1:1/v1/web_search"),
            (CC_KEY_ENV, "k"),
        ]));
        assert_eq!(names(full.clone()), ["claude", "surf"]);
        assert_eq!(
            full[0],
            Backend::Claude {
                url: "http://127.0.0.1:1/v1/web_search".into(),
                key: "k".into()
            }
        );
        assert_eq!(full[1], Backend::Surf(Surf::default()));
    }

    #[test]
    fn web_search_is_offered_by_default_with_keywords() {
        let tools = harness::tools::all(std::path::Path::new("."), None);
        let def = tools
            .iter()
            .map(|t| t.def())
            .find(|d| d.name == "web_search")
            .expect("web_search offered");
        assert_eq!(def.parameters["properties"]["keywords"]["type"], "array");
    }

    /// Provider scope: a sub-agent child keeps the web_search env (only profile env is stripped).
    #[test]
    fn sub_agents_keep_the_web_search_env() {
        for name in [CC_URL_ENV, CC_KEY_ENV] {
            assert!(
                !harness::tools::agents::PROFILE_ENV_NAMES.contains(&name),
                "{name} would be stripped from a child"
            );
        }
    }
}
