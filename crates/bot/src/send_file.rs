//! `<send_file>` for every backend (docs/designs/send-file-all-backends.md, docs/out.md#file-uploads):
//! [`collect`] reads the markers (and, opt-in, `file:///` links) out of an answer and checks each
//! file; [`stash_files`] queues them for `Jobs::post_sent_files`; [`tier_cap`] is the upload cap
//! of a server; a file over it gets a LAN download link ([`mint`], [`routes`], [`over_cap_line`]).

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::Path as UrlPath;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use common::send_file::{HARD_MAX_BYTES, PROMPT_LINE, Spec, check_path};
use regex::Regex;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

use crate::t;

pub const MB: u64 = 1024 * 1024;
/// Files one answer may send (the prompt line says 10).
pub const MAX_FILES: usize = 10;
/// How long a guild's tier is trusted.
const TIER_TTL: Duration = Duration::from_secs(3600);

/// The upload settings the job consumer and the web route read (set once at boot).
#[derive(Clone, Debug)]
pub struct Config {
    /// `SEND_FILE_MAX_MB`; 0 = the server's tier.
    pub max_mb: u64,
    /// `SEND_FILE_LINK_TTL_MIN`.
    pub ttl: Duration,
    /// A LAN password is set: only then is a link offered.
    pub lan_password: bool,
    /// The bound web port.
    pub port: u16,
}

static CONFIG: OnceLock<Config> = OnceLock::new();

/// Publish the config (first call wins).
pub fn install(config: Config) {
    // silent-ok: OnceLock::set only fails when already set; one server per process
    let _ = CONFIG.set(config);
}

pub fn config() -> Option<&'static Config> {
    CONFIG.get()
}

/// The prompt line for `backend`: appended for every non-harness backend (the harness prompt
/// already carries the marker).
pub fn prompt_with_line(prompt: String, backend: &str) -> String {
    if crate::harness::backend_profile(backend).is_some() {
        prompt
    } else {
        format!("{prompt}\n\n{PROMPT_LINE}")
    }
}

/// Discord's per-file cap for a guild at `tier` (`None` = a DM or unknown).
pub fn tier_cap(tier: Option<u8>) -> u64 {
    match tier {
        Some(2) => 50 * MB,
        Some(3) => 100 * MB,
        _ => 10 * MB,
    }
}

/// `SEND_FILE_MAX_MB` (> 0) pins the cap, else the tier decides.
pub fn cap_bytes(max_mb: u64, tier: Option<u8>) -> u64 {
    if max_mb > 0 {
        max_mb * MB
    } else {
        tier_cap(tier)
    }
}

static TIERS: LazyLock<Mutex<HashMap<u64, (Option<u8>, Instant)>>> = LazyLock::new(Mutex::default);

/// The tier cached for `channel` within the last hour (`Some(None)` = cached "unknown").
pub fn cached_tier(channel: u64) -> Option<Option<u8>> {
    let map = TIERS.lock().unwrap_or_else(PoisonError::into_inner);
    map.get(&channel)
        .filter(|(_, at)| at.elapsed() < TIER_TTL)
        .map(|(tier, _)| *tier)
}

pub fn store_tier(channel: u64, tier: Option<u8>) {
    TIERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(channel, (tier, Instant::now()));
}

/// A Discord upload answer that means "file too large" (413, or code 40005).
pub fn is_too_large(error: &crate::out::Error) -> bool {
    matches!(
        error,
        crate::out::Error::Http { status: 413, .. }
            | crate::out::Error::Http {
                code: Some(40005),
                ..
            }
    )
}

/// What [`collect`] found in one answer.
#[derive(Debug, Default, PartialEq)]
pub struct Collected {
    /// The answer without the markers, plus one line per refused file.
    pub text: String,
    /// (canonical path, caption) of every file that passed the check.
    pub accepted: Vec<(String, String)>,
    /// (name, reason, given path) of every refused file.
    pub refused: Vec<(String, String, String)>,
    /// Markers and links read.
    pub found: usize,
}

static FILE_LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[[^\]]*\]\(file:///([^)\s]+)\)").unwrap());

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%' && i + 2 < b.len())
            .then(|| std::str::from_utf8(&b[i + 1..i + 3]).ok())
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `[x](file:///<path>)` links as specs (`SEND_FILE_FROM_LINKS`); `file:///F:/a` = `F:/a`,
/// `file:///home/a` = `/home/a`.
pub fn link_specs(text: &str) -> Vec<Spec> {
    FILE_LINK
        .captures_iter(text)
        .map(|c| {
            let raw = percent_decode(&c[1]);
            let drive = raw.as_bytes().get(1) == Some(&b':');
            let path = if drive { raw } else { format!("/{raw}") };
            Spec {
                block: c[0].to_string(),
                raw: path.clone(),
                spec: Some(serde_json::json!({ "path": path })),
            }
        })
        .collect()
}

/// The folders a non-harness answer may send from: the thread's repo, its `<repo>-wt` sibling,
/// the session dir, and the backend's scratch dir (agy brain).
pub fn roots(repo: Option<&str>, session: &Path, scratch: Option<PathBuf>) -> Vec<PathBuf> {
    let mut roots = vec![session.to_path_buf()];
    if let Some(repo) = repo.map(Path::new) {
        roots.push(repo.to_path_buf());
        if let (Some(parent), Some(name)) = (repo.parent(), repo.file_name()) {
            roots.push(parent.join(format!("{}-wt", name.to_string_lossy())));
        }
    }
    roots.extend(scratch);
    roots
}

fn name_of(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned())
}

/// Parse and check every file `text` names (see module doc). A relative path tries `repo`, then
/// `cwd`; the first that passes wins, else the first error that is not NotFound.
pub fn collect(
    text: &str,
    from_links: bool,
    repo: Option<&Path>,
    cwd: &Path,
    roots: &[PathBuf],
) -> Collected {
    let (shown, mut specs) = common::send_file::extract(text);
    if from_links {
        for link in link_specs(text) {
            if !specs.iter().any(|s| s.path() == link.path()) {
                specs.push(link);
            }
        }
    }
    let mut out = Collected {
        found: specs.len(),
        ..Collected::default()
    };
    for (i, spec) in specs.iter().enumerate() {
        let Some(path) = spec.path() else {
            out.refused.push((
                "send_file".into(),
                "expected {\"path\": \"...\", \"caption\": \"...\"}".into(),
                String::new(),
            ));
            continue;
        };
        if i >= MAX_FILES {
            out.refused.push((
                name_of(path),
                format!("more than {MAX_FILES} files"),
                path.to_string(),
            ));
            continue;
        }
        let mut tried = repo
            .into_iter()
            .chain([cwd])
            .map(|base| check_path(path, base, roots, HARD_MAX_BYTES));
        let mut first_err = None;
        let mut found = None;
        for r in tried.by_ref() {
            match r {
                Ok(ok) => {
                    found = Some(ok);
                    break;
                }
                Err(common::send_file::Refusal::NotFound) => {}
                Err(e) => {
                    first_err.get_or_insert(e);
                }
            }
        }
        let checked =
            found.ok_or_else(|| first_err.unwrap_or(common::send_file::Refusal::NotFound));
        match checked {
            Ok((canon, _)) => {
                let shown_path = dunce::simplified(&canon).to_string_lossy().into_owned();
                if !out.accepted.iter().any(|(p, _)| *p == shown_path) {
                    out.accepted.push((shown_path, spec.caption()));
                }
            }
            Err(why) => out
                .refused
                .push((name_of(path), why.to_string(), path.to_string())),
        }
    }
    let mut text = shown;
    for (name, why, _) in &out.refused {
        let line = t!(
            th: format!("⚠️ `{name}`: ไม่ได้ส่ง ({why})"),
            en: format!("⚠️ `{name}`: not sent ({why})")
        );
        text = format!("{text}\n{line}").trim().to_string();
    }
    if text.is_empty() && !out.accepted.is_empty() {
        text = t!(th: "📎 ไฟล์แนบ", en: "📎 Attached file(s)").to_string();
    }
    out.text = text;
    out
}

/// Queue `files` for `channel`; skipped (false) when a stash is already there (the harness's own
/// `send_file` events: no double upload).
pub fn stash_files(
    stash: &Mutex<HashMap<u64, Vec<(String, String)>>>,
    channel: u64,
    files: Vec<(String, String)>,
) -> bool {
    let mut map = stash.lock().unwrap_or_else(PoisonError::into_inner);
    if files.is_empty() || map.contains_key(&channel) {
        return false;
    }
    map.insert(channel, files);
    true
}

// ---- LAN download links (F5) ----

static LINKS: LazyLock<Mutex<HashMap<String, (PathBuf, Instant)>>> = LazyLock::new(Mutex::default);

/// A short, non-reversible id of a token for logs.
pub fn token_hash(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    digest[..4].iter().map(|b| format!("{b:02x}")).collect()
}

/// A new 256-bit token for `path`, valid for `ttl` (memory only; expired entries are purged).
pub fn mint(path: &Path, ttl: Duration) -> String {
    let token = crate::memory_api::new_token();
    let mut links = LINKS.lock().unwrap_or_else(PoisonError::into_inner);
    let now = Instant::now();
    links.retain(|_, (_, until)| *until > now);
    links.insert(token.clone(), (path.to_path_buf(), now + ttl));
    token
}

/// The file behind a live token.
pub fn resolve(token: &str) -> Option<PathBuf> {
    let links = LINKS.lock().unwrap_or_else(PoisonError::into_inner);
    links
        .get(token)
        .filter(|(_, until)| *until > Instant::now())
        .map(|(path, _)| path.clone())
}

fn ttl_text(ttl: Duration) -> String {
    let min = ttl.as_secs() / 60;
    if min >= 60 && min % 60 == 0 {
        format!("{} h", min / 60)
    } else {
        format!("{min} min")
    }
}

/// The thread line for a file over `cap`: a LAN link when a LAN password is set, else the local
/// path and the reason. `ip` = this machine's LAN address.
pub fn over_cap_line(
    path: &Path,
    size: u64,
    cap: u64,
    config: Option<&Config>,
    ip: IpAddr,
) -> String {
    let name = name_of(&path.to_string_lossy());
    let size_mb = format!("{:.1}", size as f64 / MB as f64);
    let cap_mb = cap / MB;
    match config {
        Some(c) if c.lan_password && !ip.is_loopback() => {
            let token = mint(path, c.ttl);
            tracing::info!(
                op = "send_file.link",
                name = %name,
                token_hash = %token_hash(&token),
                expires_s = c.ttl.as_secs(),
                "send_file: LAN link minted"
            );
            let url = format!("http://{ip}:{}/files/{token}", c.port);
            let left = ttl_text(c.ttl);
            t!(
                th: format!("📎 `{name}` ({size_mb} MB) เกินขีดจำกัด {cap_mb} MB ของ Discord: {url} (เฉพาะใน LAN, หมดอายุใน {left})"),
                en: format!("📎 `{name}` ({size_mb} MB) is over Discord's {cap_mb} MB limit: {url} (LAN only, expires in {left})")
            )
        }
        _ => {
            let shown = dunce::simplified(path).display().to_string();
            t!(
                th: format!("📎 `{name}` ({size_mb} MB) เกินขีดจำกัด {cap_mb} MB ของ Discord และไม่มีลิงก์ LAN (ตั้ง [saengharness] lan_password): {shown}"),
                en: format!("📎 `{name}` ({size_mb} MB) is over Discord's {cap_mb} MB limit and no LAN link is offered (set [saengharness] lan_password): {shown}")
            )
        }
    }
}

/// `GET /files/{token}`, mounted on the web server behind `lan::layer`.
pub fn routes() -> Router {
    Router::new().route("/files/{token}", get(serve_file))
}

async fn serve_file(UrlPath(token): UrlPath<String>) -> Response {
    let hash = token_hash(&token);
    let Some(path) = resolve(&token) else {
        tracing::info!(op = "send_file.serve", token_hash = %hash, outcome = "unknown or expired", "send_file: link refused");
        return StatusCode::NOT_FOUND.into_response();
    };
    let file = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(error) => {
            tracing::error!(op = "send_file.serve", token_hash = %hash, %error, "send_file: linked file not readable");
            return StatusCode::NOT_FOUND.into_response();
        }
    };
    // silent-ok: a missing length only drops the Content-Length header
    let len = file.metadata().await.map(|m| m.len()).ok();
    let name: String = name_of(&path.to_string_lossy())
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stream = futures_util::stream::unfold(file, |mut file| async move {
        let mut buf = vec![0u8; 64 * 1024];
        match file.read(&mut buf).await {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some((Ok::<Bytes, std::io::Error>(Bytes::from(buf)), file))
            }
            Err(e) => Some((Err(e), file)),
        }
    });
    tracing::info!(op = "send_file.serve", token_hash = %hash, bytes = len.unwrap_or(0), "send_file: link served");
    let mut response = Response::new(Body::from_stream(stream));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        "application/octet-stream".parse().unwrap(),
    );
    // silent-ok: the name is ASCII-graphic only, so the header value always parses
    if let Ok(v) = format!("attachment; filename=\"{name}\"").parse() {
        headers.insert(header::CONTENT_DISPOSITION, v);
    }
    if let Some(v) = len.and_then(|l| l.to_string().parse().ok()) {
        headers.insert(header::CONTENT_LENGTH, v);
    }
    response
}
