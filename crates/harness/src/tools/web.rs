// From Codebuff (Apache-2.0), translated to Rust and modified; see docs/third-party-notices.md.
//! `read_url`: fetch one http(s) URL and return its readable text as JSON. Rules: docs/harness.md#read_url.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use common::llm::ToolDef;
use futures_util::future::BoxFuture;
use regex::{Captures, Regex};
use reqwest::redirect::Policy;
use reqwest::{Url, header};
use serde_json::{Value, json};

use super::{Tool, ToolCtx, ToolError, expected, invalid, log};
use crate::log::Level;

const READ_URL: &str = "read_url";
const DEFAULT_MAX_CHARS: usize = 20_000;
const MAX_RESPONSE_BYTES: usize = 2_000_000;
const FETCH_TIMEOUT: Duration = Duration::from_millis(20_000);
const MAX_REDIRECTS: usize = 5;
const USER_AGENT: &str = "Mozilla/5.0 (compatible; SaengharnessResearchBot/1.0)";
const ACCEPT: &str = "text/html,application/xhtml+xml,application/json,text/plain;q=0.9,*/*;q=0.8";
const HTTP_ONLY: &str = "URL must use http:// or https://";

const READ_URL_DESCRIPTION: &str = r#"Purpose: Fetch a URL returned by web_search and extract the readable page text so you can answer with source-backed evidence.

Use this after web_search when snippets are not enough. Prefer authoritative, relevant pages from the search results. The tool follows redirects, extracts titles and metadata, strips scripts/styles/navigation boilerplate from HTML, and returns normalized readable text.

Do not use run_terminal_command with curl just to inspect web pages; use read_url instead. If read_url reports unsupported content or extraction failure, then choose a different search result or explain the limitation.

Example:
<read_url_params_example>
{
  "url": "https://react.dev/reference/react/useActionState",
  "max_chars": 12000
}
</read_url_params_example>"#;

/// How a hostname is checked against the SSRF policy before each hop.
pub enum Dns {
    /// Real resolver (`tokio::net::lookup_host`); every address must be public unicast.
    System,
    /// No lookup; IP-literal hosts are still checked (`Dns::Skip`).
    Skip,
    /// Every hostname resolves to these addresses (tests).
    Fixed(Vec<String>),
}

/// `read_url`. Errors come back as `{"url","errorMessage"}` results, never a crash.
pub struct ReadUrl {
    proxy: Option<SocketAddr>,
    dns: Dns,
}

impl Default for ReadUrl {
    fn default() -> Self {
        Self::with(None, Dns::System)
    }
}

/// One fetched page, before rendering.
struct Page {
    final_url: String,
    status: u16,
    content_type: String,
    extracted: Extracted,
    truncated: bool,
}

#[derive(Default)]
struct Extracted {
    title: Option<String>,
    description: Option<String>,
    text: String,
}

impl ReadUrl {
    pub fn new() -> Self {
        Self::default()
    }

    /// `proxy`: send every request through this plain-HTTP proxy (tests); `None` = direct, and
    /// system proxy env vars are ignored.
    pub fn with(proxy: Option<SocketAddr>, dns: Dns) -> Self {
        Self { proxy, dns }
    }

    /// The tool result for `url`: success JSON in a fixed key order, or `{"url","errorMessage"}`.
    pub async fn read(&self, url: &str, max_chars: usize) -> String {
        let started = Instant::now();
        // Host only: a full URL can carry tokens in its path or query.
        let host = host_of(url);
        log(
            Level::Info,
            "read_url: start",
            json!({"host": host, "max_chars": max_chars}),
        );
        let result = tokio::time::timeout(FETCH_TIMEOUT, self.fetch(url, max_chars))
            .await
            .unwrap_or_else(|_| Err(format!("Timed out after {} ms", FETCH_TIMEOUT.as_millis())));
        let ms = started.elapsed().as_millis() as u64;
        match result {
            Ok(page) => {
                log(
                    Level::Info,
                    "read_url: done",
                    json!({"host": host, "finalHost": host_of(&page.final_url), "status": page.status,
                           "chars": page.extracted.text.chars().count(),
                           "truncated": page.truncated, "ms": ms}),
                );
                render(url, &page)
            }
            Err(error) => {
                log(
                    Level::Warn,
                    "read_url: failed",
                    json!({"host": host, "error": error, "ms": ms}),
                );
                format!(
                    r#"{{"url":{},"errorMessage":{}}}"#,
                    quote(url),
                    quote(&error)
                )
            }
        }
    }

    /// One page for `web_search` passages (`surf`): the same SSRF guard, redirect and byte caps
    /// as `read_url`, cut at `timeout`. Ok = (content type, body); Err = the reason it was skipped.
    pub async fn fetch_page(
        &self,
        url: &str,
        timeout: Duration,
    ) -> Result<(String, String), String> {
        match tokio::time::timeout(timeout, self.fetch_body(url)).await {
            Ok(found) => found.map(|(_, _, content_type, body)| (content_type, body)),
            Err(_) => Err("timed out".into()), // silent-ok: the elapsed timer becomes the skip reason
        }
    }

    async fn fetch(&self, url: &str, max_chars: usize) -> Result<Page, String> {
        let (current, status, content_type, body) = self.fetch_body(url).await?;
        let mut extracted = extract_by_content_type(&content_type, &body);
        let truncated = extracted.text.chars().count() > max_chars;
        if truncated {
            let cut: String = extracted.text.chars().take(max_chars).collect();
            extracted.text = format!("{}\n\n[Content truncated]", cut.trim_end());
        }
        if extracted.text.is_empty() {
            return Err("No readable text found at URL".into());
        }
        Ok(Page {
            final_url: current.to_string(),
            status,
            content_type,
            extracted,
            truncated,
        })
    }

    /// Guarded GET: (final URL, status, content type, body without BOM).
    async fn fetch_body(&self, url: &str) -> Result<(Url, u16, String, String), String> {
        let mut current = Url::parse(url).map_err(|_| "Invalid URL".to_string())?;
        let mut redirects = 0;
        // Redirects are followed by hand so every hop passes the SSRF check again; each hop's
        // client is pinned to the addresses that passed it (no second lookup to rebind).
        let mut response = loop {
            let pinned = self.assert_allowed(&current).await?;
            let response = self
                .client(current.host_str(), &pinned)?
                .get(current.clone())
                .header(header::ACCEPT, ACCEPT)
                .header(header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
                .send()
                .await
                .map_err(|e| describe(&e))?;
            if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                break response;
            }
            let Some(location) = header_text(&response, header::LOCATION).filter(|l| !l.is_empty())
            else {
                break response;
            };
            if redirects >= MAX_REDIRECTS {
                return Err(format!("Too many redirects (>{MAX_REDIRECTS})"));
            }
            current = current
                .join(&location)
                .map_err(|_| format!("Invalid redirect location: {location}"))?;
            redirects += 1;
        };

        let status = response.status();
        if !status.is_success() {
            return Err(format!(
                "Failed to fetch URL: {} {}",
                status.as_u16(),
                status.canonical_reason().unwrap_or("")
            ));
        }
        let content_type = header_text(&response, header::CONTENT_TYPE).unwrap_or_default(); // silent-ok: absent Content-Type is a normal case, empty skips the type check
        if !content_type.is_empty() && !SUPPORTED_TYPE.is_match(&content_type) {
            return Err(format!("Unsupported content type: {content_type}"));
        }
        if let Some(length) = header_text(&response, header::CONTENT_LENGTH)
            && length
                .trim()
                .parse::<f64>()
                .is_ok_and(|n| n > MAX_RESPONSE_BYTES as f64)
        {
            return Err(format!("Response is too large ({length} bytes)"));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| describe(&e))? {
            if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(format!("Response exceeded {MAX_RESPONSE_BYTES} bytes"));
            }
            body.extend_from_slice(&chunk);
        }
        let body = String::from_utf8_lossy(&body);
        let body = body.strip_prefix('\u{feff}').unwrap_or(&body).to_string();
        Ok((current, status.as_u16(), content_type, body))
    }

    /// `pinned` non-empty: `host` resolves to exactly these addresses (DNS-rebinding guard).
    fn client(&self, host: Option<&str>, pinned: &[SocketAddr]) -> Result<reqwest::Client, String> {
        let mut builder = reqwest::Client::builder()
            .redirect(Policy::none())
            .user_agent(USER_AGENT)
            .no_proxy();
        if let Some(host) = host
            && !pinned.is_empty()
        {
            builder = builder.resolve_to_addrs(host, pinned);
        }
        if let Some(addr) = self.proxy {
            let proxy = reqwest::Proxy::http(format!("http://{addr}")).map_err(|e| describe(&e))?;
            builder = builder.proxy(proxy);
        }
        builder.build().map_err(|e| describe(&e))
    }

    /// URL allow check, plus the checked addresses for pinning (pinning closes DNS
    /// rebinding between the check and the fetch). Empty = nothing to pin: an
    /// IP-literal host or `Dns::Skip`.
    async fn assert_allowed(&self, url: &Url) -> Result<Vec<SocketAddr>, String> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err("Only http:// and https:// URLs are supported".into());
        }
        let raw = url.host_str().unwrap_or("");
        let host = raw
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(raw);
        if host.parse::<IpAddr>().is_ok() {
            if is_blocked_address(host) {
                return Err(format!(
                    "Refusing to fetch private or reserved address: {host}"
                ));
            }
            return Ok(Vec::new());
        }
        let addresses = match &self.dns {
            Dns::Skip => return Ok(Vec::new()),
            Dns::Fixed(ips) => ips.clone(),
            Dns::System => tokio::net::lookup_host((host, 0))
                .await
                .map_err(|e| format!("Could not resolve host \"{host}\": {e}"))?
                .map(|a| a.ip().to_string())
                .collect(),
        };
        if addresses.is_empty() {
            return Err(format!("Could not resolve host \"{host}\""));
        }
        match addresses.iter().find(|ip| is_blocked_address(ip)) {
            Some(ip) => Err(format!(
                "Host \"{host}\" resolves to a private or reserved address ({ip})"
            )),
            None => {
                let port = url.port_or_known_default().unwrap_or(80);
                Ok(addresses
                    .iter()
                    .filter_map(|ip| ip.parse::<IpAddr>().ok()) // silent-ok: resolver output; an unparseable address is dropped, so it can never be dialed
                    .map(|ip| SocketAddr::new(ip, port))
                    .collect())
            }
        }
    }
}

/// The URL's host for logs; `""` when it does not parse.
fn host_of(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default() // silent-ok: host is for log fields only; empty when the URL does not parse
}

/// Anything but a public unicast address (ipaddr.js 1.9.1 `range() !== 'unicast'`); IPv4-mapped
/// IPv6 is classified by its IPv4 part; unparseable input is blocked.
pub fn is_blocked_address(ip: &str) -> bool {
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4_blocked(v4),
        Ok(IpAddr::V6(v6)) => match v6.to_ipv4_mapped() {
            Some(v4) => v4_blocked(v4),
            None => v6_blocked(v6),
        },
        Err(_) => true, // silent-ok: unparseable address is blocked by design (doc above)
    }
}

fn v4_blocked(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    a == 0
        || a == 10
        || a == 127
        || a >= 224 // multicast 224/4, reserved 240/4, broadcast
        || (a == 169 && b == 254)
        || (a == 100 && (64..128).contains(&b))
        || (a == 172 && (16..32).contains(&b))
        || (a == 192 && b == 168)
        || matches!(
            (a, b, c),
            (192, 0, 0) | (192, 0, 2) | (192, 88, 99) | (198, 51, 100) | (203, 0, 113)
        )
}

fn v6_blocked(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    ip.is_unspecified()
        || ip.is_loopback()
        || s[0] & 0xffc0 == 0xfe80 // link-local
        || s[0] & 0xff00 == 0xff00 // multicast
        || s[0] & 0xfe00 == 0xfc00 // unique local
        || s[..6] == [0, 0, 0, 0, 0xffff, 0] // rfc6145
        || s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] // rfc6052
        || s[0] == 0x2002 // 6to4
        || (s[0] == 0x2001 && (s[1] == 0 || s[1] == 0xdb8)) // teredo, documentation
}

fn render(url: &str, page: &Page) -> String {
    let mut out = format!(
        r#"{{"url":{},"finalUrl":{},"status":{}"#,
        quote(url),
        quote(&page.final_url),
        page.status
    );
    let optional = [
        (
            "contentType",
            Some(page.content_type.as_str()).filter(|c| !c.is_empty()),
        ),
        ("title", page.extracted.title.as_deref()),
        ("description", page.extracted.description.as_deref()),
    ];
    for (key, value) in optional {
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            out.push_str(&format!(r#","{key}":{}"#, quote(value)));
        }
    }
    out.push_str(&format!(
        r#","text":{},"truncated":{}}}"#,
        quote(&page.extracted.text),
        page.truncated
    ));
    out
}

fn quote(text: &str) -> String {
    Value::from(text).to_string()
}

fn header_text(response: &reqwest::Response, name: header::HeaderName) -> Option<String> {
    let value = response.headers().get(name)?;
    Some(String::from_utf8_lossy(value.as_bytes()).into_owned())
}

/// The error and its source chain: reqwest's own text alone hides the cause.
fn describe(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    text
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static regex")
}

static SUPPORTED_TYPE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)^(text/|application/(json|[^;\s/]+\+json|xhtml\+xml|xml|rss\+xml|atom\+xml)\b)")
});
static ENTITY: LazyLock<Regex> = LazyLock::new(|| re(r"&(#x?[0-9a-fA-F]+|[a-zA-Z]+);"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| re(r"[ \t\x0C\x0B]+"));
static ANY_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"<[^>]*>"));
static TITLE: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<title\b[^>]*>(.*?)</title>"));
static META: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)<meta\b[^>]*>"));
static CONTENT: LazyLock<Regex> = LazyLock::new(|| re(r#"(?i)content=["']([^"']*)["']"#));
static COMMENT: LazyLock<Regex> = LazyLock::new(|| re(r"(?s)<!--.*?-->"));
static DOCTYPE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)<!doctype[^>]*>"));
static NOISE: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        "script", "style", "svg", "canvas", "iframe", "noscript", "nav", "header", "footer",
        "form", "button", "select",
    ]
    .iter()
    .map(|tag| re(&format!(r"(?is)<{tag}\b[^>]*>.*?</{tag}>")))
    .collect()
});
static ARTICLE: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<article\b[^>]*>(.*?)</article>"));
static MAIN: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<main\b[^>]*>(.*?)</main>"));
static BR: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)<br\s*/?>"));
static BLOCK_CLOSE: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(?i)</(p|div|section|article|main|aside|li|tr|td|th|h[1-6]|blockquote|pre)>")
});
static ROW_OPEN: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)<(li|tr|h[1-6])\b[^>]*>"));
static FRONTMATTER: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?s)\A---\s*\r?\n(.*?)\r?\n---\s*\r?\n?"));

fn extract_by_content_type(content_type: &str, body: &str) -> Extracted {
    let lower = content_type.to_lowercase();
    let plain = || Extracted {
        text: normalize(body),
        ..Default::default()
    };
    if lower.contains("text/html") || lower.contains("application/xhtml") {
        return extract_html(body);
    }
    if lower.contains("application/json") || lower.contains("+json") {
        return match serde_json::from_str::<Value>(body) {
            Ok(parsed) => Extracted {
                text: serde_json::to_string_pretty(&parsed).unwrap_or_default(), // silent-ok: Value always serializes
                ..Default::default()
            },
            Err(_) => plain(), // silent-ok: body that is not valid JSON falls back to plain text by design
        };
    }
    if lower.contains("text/markdown") {
        return extract_markdown(body);
    }
    plain()
}

fn extract_html(html: &str) -> Extracted {
    let title = TITLE
        .captures(html)
        .map(|c| c[1].to_string())
        .filter(|t| !t.is_empty())
        .map(|t| normalize(&decode_entities(&ANY_TAG.replace_all(&t, " "))));
    let description =
        meta_content(html, "description").or_else(|| meta_content(html, "og:description"));

    let mut readable = COMMENT.replace_all(html, "\n").into_owned();
    readable = DOCTYPE.replace_all(&readable, "\n").into_owned();
    for element in NOISE.iter() {
        readable = element.replace_all(&readable, "\n").into_owned();
    }
    let readable = select_readable(&readable);
    let readable = BR.replace_all(&readable, "\n");
    let readable = BLOCK_CLOSE.replace_all(&readable, "\n");
    let readable = ROW_OPEN.replace_all(&readable, "\n");
    let readable = ANY_TAG.replace_all(&readable, "");
    Extracted {
        title,
        description,
        text: normalize(&decode_entities(&readable)),
    }
}

/// The longest (by stripped text) `<article>`, else `<main>`, else the whole page.
fn select_readable(html: &str) -> String {
    for element in [&*ARTICLE, &*MAIN] {
        let mut best: Option<(&str, usize)> = None;
        for capture in element.captures_iter(html) {
            let inner = capture.get(1).map_or("", |m| m.as_str());
            if inner.is_empty() {
                continue;
            }
            let len = ANY_TAG.replace_all(inner, " ").chars().count();
            if best.is_none_or(|(_, best_len)| len > best_len) {
                best = Some((inner, len));
            }
        }
        if let Some((inner, _)) = best {
            return inner.to_string();
        }
    }
    html.to_string()
}

/// `content` of the first `<meta>` carrying both `name|property="<name>"` and a `content`.
fn meta_content(html: &str, name: &str) -> Option<String> {
    let named = re(&format!(
        r#"(?i)(?:name|property)=["']{}["']"#,
        regex::escape(name)
    ));
    let content = META
        .find_iter(html)
        .map(|tag| tag.as_str())
        .filter(|tag| named.is_match(tag))
        .find_map(|tag| CONTENT.captures_iter(tag).last())?;
    let value = &content[1];
    (!value.is_empty()).then(|| normalize(&decode_entities(value)))
}

fn extract_markdown(body: &str) -> Extracted {
    let Some(front) = FRONTMATTER.captures(body) else {
        return Extracted {
            text: normalize(&decode_entities(body)),
            ..Default::default()
        };
    };
    let fields = &front[1];
    let value = |key: &str| {
        let pattern = re(&format!(
            r#"(?mR)^{key}:\s*(?:"([^"]*)"|'([^']*)'|(.+))\s*$"#
        ));
        let found = pattern.captures(fields).and_then(|c| {
            c.get(1)
                .or_else(|| c.get(2))
                .or_else(|| c.get(3))
                .map(|m| m.as_str().to_string())
        });
        Some(normalize(&decode_entities(&found.unwrap_or_default()))).filter(|v| !v.is_empty()) // silent-ok: attribute not present is the normal case, filtered to None below
    };
    Extracted {
        title: value("title"),
        description: value("description"),
        text: normalize(&decode_entities(&body[front[0].len()..])),
    }
}

/// Decode HTML entities: numeric (`&#..;` / `&#x..;`) and a small named set; an out-of-range
/// number keeps the entity; a surrogate code point becomes U+FFFD.
fn decode_entities(text: &str) -> String {
    ENTITY
        .replace_all(text, |c: &Captures| {
            let body = &c[1];
            let decoded = match body.strip_prefix('#') {
                Some(number) => {
                    let (digits, radix) = match number.strip_prefix('x') {
                        Some(hex) => (hex, 16),
                        None => (number, 10),
                    };
                    let end = digits
                        .find(|ch: char| !ch.is_digit(radix))
                        .unwrap_or(digits.len());
                    u32::from_str_radix(&digits[..end], radix)
                        .ok()
                        .filter(|v| *v <= 0x10ffff)
                        .map(|v| char::from_u32(v).unwrap_or('\u{fffd}').to_string())
                }
                None => named_entity(body).map(str::to_string),
            };
            decoded.unwrap_or_else(|| c[0].to_string())
        })
        .into_owned()
}

fn named_entity(name: &str) -> Option<&'static str> {
    Some(match name {
        "amp" => "&",
        "apos" | "rsquo" => "'",
        "copy" => "(c)",
        "hellip" => "...",
        "gt" => ">",
        "lt" => "<",
        "mdash" | "ndash" => "-",
        "middot" => "*",
        "nbsp" => " ",
        "quot" => "\"",
        _ => return None,
    })
}

/// No `\r`, runs of blanks to one space, every line trimmed, empty lines dropped.
fn normalize(text: &str) -> String {
    let text = text.replace('\r', "");
    let text = SPACES.replace_all(&text, " ");
    text.split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Zod issues for the read_url input, or the trimmed URL and the clamped `max_chars`.
fn read_url_args(input: &Value) -> Result<(String, usize), Vec<(String, String)>> {
    let mut issues: Vec<(String, String)> = Vec::new();
    let mut issue = |path: &str, message: String| issues.push((path.into(), message));
    let url = match input.get("url") {
        Some(Value::String(raw)) => {
            let url = raw.trim().to_string();
            match Url::parse(&url) {
                Ok(parsed) if matches!(parsed.scheme(), "http" | "https") => {}
                Ok(_) => issue("url", HTTP_ONLY.into()),
                // silent-ok: reported to the model as an Invalid URL issue
                Err(_) => {
                    issue("url", "Invalid URL".into());
                    issue("url", HTTP_ONLY.into());
                }
            }
            url
        }
        other => {
            issue("url", expected("string", other));
            String::new()
        }
    };
    // Out-of-range limits are clamped, not rejected; fractions are rejected.
    let max_chars = match input.get("max_chars") {
        None => DEFAULT_MAX_CHARS,
        Some(Value::Number(n)) => {
            let value = n.as_f64().unwrap_or(0.0).clamp(1_000.0, 50_000.0);
            if value.fract() != 0.0 {
                issue(
                    "max_chars",
                    "Invalid input: expected int, received number".into(),
                );
            }
            value as usize
        }
        other => {
            issue("max_chars", expected("number", other));
            DEFAULT_MAX_CHARS
        }
    };
    if issues.is_empty() {
        Ok((url, max_chars))
    } else {
        Err(issues)
    }
}

impl Tool for ReadUrl {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: READ_URL.into(),
            description: Some(READ_URL_DESCRIPTION.into()),
            parameters: json!({
                "type": "object",
                "description": "Fetch a URL and extract readable text from the page.",
                "properties": {
                    "url": {
                        "type": "string",
                        "format": "uri",
                        "description": "The full http:// or https:// URL to fetch and extract readable text from."
                    },
                    "max_chars": {
                        "type": "integer",
                        "minimum": 1000,
                        "maximum": 50000,
                        "default": 20000,
                        "description": "Maximum number of extracted text characters to return. Defaults to 20000."
                    }
                },
                "required": ["url"]
            }),
        }
    }

    fn call<'a>(
        &'a self,
        input: Value,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<String, ToolError>> {
        Box::pin(async move {
            let (url, max_chars) =
                read_url_args(&input).map_err(|issues| invalid(READ_URL, &issues, None))?;
            Ok(self.read(&url, max_chars).await)
        })
    }
}
