//! agy-fast auto-update: newest GitHub release, SHA256SUMS check, MCP smoke test, switch.
//! Any failure keeps the current copy. Doc: `docs/agy.md#agy-fast`, `docs/designs/agy-fast.md`.

use super::fast::{ENTRY, RULES, VERSION};
use common::process::{ConsoleMode, Program, plain_command};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

const REPO: &str = "INK-Q/agy-fast";
const FILE_CAP: usize = 5 << 20;
const SUMS_CAP: usize = 256 << 10;
const TOOLS: [&str; 5] = [
    "batch_search",
    "apply_edits",
    "quick_outline",
    "read_slices",
    "run_checks",
];

/// Base URLs, injectable for tests.
#[derive(Clone, Debug)]
pub struct Source {
    /// `https://api.github.com`
    pub api: String,
    /// `https://raw.githubusercontent.com`
    pub raw: String,
    /// `https://github.com`
    pub download: String,
}

impl Source {
    pub fn github() -> Self {
        Self {
            api: "https://api.github.com".into(),
            raw: "https://raw.githubusercontent.com".into(),
            download: "https://github.com".into(),
        }
    }
}

/// Smoke test of a staged dir (blocking): Err = why the server is unusable.
pub type Smoke = Arc<dyn Fn(&Path) -> Result<(), String> + Send + Sync>;

/// A refused update: which step, which tag, why.
#[derive(Debug)]
pub struct UpdateError {
    pub step: &'static str,
    pub tag: String,
    pub error: String,
}

fn fail(step: &'static str, tag: &str, error: impl ToString) -> UpdateError {
    UpdateError {
        step,
        tag: tag.to_string(),
        error: error.to_string(),
    }
}

/// `<hex>  <path>` lines of a SHA256SUMS file; `#` lines and malformed lines are skipped.
pub fn parse_sums(text: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((hash, path)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let path = path.trim().trim_start_matches('*').trim_start_matches("./");
        if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && !path.is_empty() {
            map.insert(path.to_string(), hash.to_ascii_lowercase());
        }
    }
    map
}

/// The `# commit:` header of a SHA256SUMS file.
pub fn sums_commit(text: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.trim().strip_prefix("# commit:"))
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty())
}

fn parse_ver(v: &str) -> Option<[u64; 3]> {
    let mut it = v.trim().trim_start_matches('v').split('.');
    let out = [
        // silent-ok: unparsable version = None, the caller treats it as not newer
        it.next()?.parse().ok()?,
        // silent-ok: same
        it.next()?.parse().ok()?,
        // silent-ok: same
        it.next()?.parse().ok()?,
    ];
    it.next().is_none().then_some(out)
}

/// `tag` (`vX.Y.Z`) is numerically newer than `installed`; unparsable = false.
pub fn newer(tag: &str, installed: &str) -> bool {
    match (parse_ver(tag), parse_ver(installed)) {
        (Some(t), Some(i)) => t > i,
        _ => false,
    }
}

fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn short(hash: &str) -> &str {
    &hash[..hash.len().min(12)]
}

/// Version named by `<data>/agy-fast/current.json`, if the file parses.
pub fn current_version(data_dir: &Path) -> Option<String> {
    // silent-ok: no or unreadable current.json = embedded copy in use
    let text = std::fs::read_to_string(data_dir.join("agy-fast/current.json")).ok()?;
    // silent-ok: corrupt current.json = embedded copy in use
    let v: Value = serde_json::from_str(&text).ok()?;
    let ver = v["version"].as_str()?.to_string();
    parse_ver(&ver).map(|_| ver)
}

async fn get(client: &reqwest::Client, url: &str, cap: usize) -> Result<Vec<u8>, String> {
    let mut resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("http {status}"));
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        body.extend_from_slice(&chunk);
        if body.len() > cap {
            return Err(format!("body over {cap} bytes"));
        }
    }
    Ok(body)
}

/// One update check. `Ok(Some((from, to)))` = switched, `Ok(None)` = nothing newer.
pub async fn check(
    src: &Source,
    client: &reqwest::Client,
    data_dir: &Path,
    smoke: &Smoke,
) -> Result<Option<(String, String)>, UpdateError> {
    let root = data_dir.join("agy-fast");
    let embedded = VERSION.to_string();
    let installed = current_version(data_dir)
        .filter(|c| newer(c, &embedded))
        .unwrap_or_else(|| embedded.clone());

    let url = format!("{}/repos/{REPO}/releases/latest", src.api);
    let body = get(client, &url, SUMS_CAP)
        .await
        .map_err(|e| fail("latest", "", e))?;
    let tag = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|v| v["tag_name"].as_str().map(str::to_string))
        .ok_or_else(|| fail("latest", "", "no tag_name"))?;
    if !newer(&tag, &installed) {
        tracing::info!(op = "agy_fast.update", tag = %tag, installed = %installed, "agy-fast: up to date");
        return Ok(None);
    }
    let ver = tag.trim_start_matches('v').to_string();

    let url = format!(
        "{}/{REPO}/releases/download/{tag}/SHA256SUMS.txt",
        src.download
    );
    let sums_raw = get(client, &url, SUMS_CAP)
        .await
        .map_err(|e| fail("sums", &tag, e))?;
    let sums_text = String::from_utf8_lossy(&sums_raw).into_owned();
    let sums = parse_sums(&sums_text);

    let staging = root.join(format!("{ver}.staging"));
    // silent-ok: stale staging dir may not exist
    let _ = std::fs::remove_dir_all(&staging);
    let result = stage_and_switch(
        src, client, data_dir, smoke, &tag, &ver, &sums, &sums_text, &staging,
    )
    .await;
    if result.is_err() {
        // silent-ok: cleanup after a refusal that is already logged by the caller
        let _ = std::fs::remove_dir_all(&staging);
    }
    result?;
    prune(&root, &[&ver, &installed]);
    Ok(Some((installed, ver)))
}

#[allow(clippy::too_many_arguments)]
async fn stage_and_switch(
    src: &Source,
    client: &reqwest::Client,
    data_dir: &Path,
    smoke: &Smoke,
    tag: &str,
    ver: &str,
    sums: &HashMap<String, String>,
    sums_text: &str,
    staging: &Path,
) -> Result<(), UpdateError> {
    let root = data_dir.join("agy-fast");
    for rel in [ENTRY, RULES] {
        let want = sums
            .get(rel)
            .ok_or_else(|| fail("sums", tag, format!("no entry for {rel}")))?;
        let url = format!("{}/{REPO}/{tag}/{rel}", src.raw);
        let bytes = get(client, &url, FILE_CAP)
            .await
            .map_err(|e| fail("download", tag, format!("{rel}: {e}")))?;
        let have = sha_hex(&bytes);
        if &have != want {
            return Err(fail(
                "checksum",
                tag,
                format!("{rel}: want {} have {}", short(want), short(&have)),
            ));
        }
        tracing::info!(op = "agy_fast.download", tag = %tag, file = rel, bytes = bytes.len(), sha = short(&have), "agy-fast: file verified");
        let path = staging.join(rel);
        std::fs::create_dir_all(path.parent().unwrap_or(staging))
            .and_then(|()| std::fs::write(&path, &bytes))
            .map_err(|e| fail("stage", tag, format!("{}: {e}", path.display())))?;
    }
    let (smoke_fn, dir) = (smoke.clone(), staging.to_path_buf());
    tokio::task::spawn_blocking(move || smoke_fn(&dir))
        .await
        .map_err(|e| fail("smoke", tag, e))?
        .map_err(|e| fail("smoke", tag, e))?;

    let dest = root.join(ver);
    // silent-ok: the target dir normally does not exist
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::rename(staging, &dest).map_err(|e| fail("install", tag, format!("rename: {e}")))?;
    let current = json!({
        "version": ver,
        "commit": sums_commit(sums_text),
        "checked_at": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
    });
    std::fs::write(root.join("current.json"), current.to_string())
        .map_err(|e| fail("install", tag, format!("current.json: {e}")))?;
    Ok(())
}

/// Delete every dir under `root` except those in `keep` (new + previous) and the embedded version.
fn prune(root: &Path, keep: &[&str]) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if keep.contains(&name.as_str()) || name == VERSION || !e.path().is_dir() {
            continue;
        }
        match std::fs::remove_dir_all(e.path()) {
            Ok(()) => {
                tracing::info!(op = "agy_fast.prune", dir = %name, "agy-fast: old version removed")
            }
            Err(error) => {
                tracing::error!(op = "agy_fast.prune", dir = %name, %error, next = "left in place", "agy-fast: prune failed")
            }
        }
    }
}

struct KillOnDrop(Child);
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        // silent-ok: child may have exited already
        let _ = self.0.kill();
        // silent-ok: best-effort reap
        let _ = self.0.wait();
    }
}

/// Real smoke: node on `<dir>/dist/mcp-server.mjs`, MCP `initialize` + `tools/list`, all 5 tools in 15 s.
pub fn node_smoke(node: &str, dir: &Path) -> Result<(), String> {
    let mut child = plain_command(&Program::McpServer(node.to_string()), ConsoleMode::NoWindow)
        .map_err(|e| format!("resolve {node}: {e}"))?
        .arg(dir.join(ENTRY))
        .env("AGY_FAST_AUTO_UPDATE", "off")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("spawn {node}: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let _guard = KillOnDrop(child);
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        // silent-ok: a read error ends the stream; the smoke then times out with its own error
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let msgs = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"saengharness-smoke","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
    ];
    for m in msgs {
        writeln!(stdin, "{m}").map_err(|e| format!("write: {e}"))?;
    }
    stdin.flush().map_err(|e| format!("flush: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let line = rx
            .recv_timeout(left)
            .map_err(|_| "no tools/list reply in 15 s".to_string())?;
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if v["id"] != 2 {
            continue;
        }
        let names: Vec<&str> = v["result"]["tools"]
            .as_array()
            .map(|a| a.iter().filter_map(|t| t["name"].as_str()).collect())
            // silent-ok: no tools array = every tool missing, reported below
            .unwrap_or_default();
        let missing: Vec<&str> = TOOLS.into_iter().filter(|t| !names.contains(t)).collect();
        return if missing.is_empty() {
            Ok(())
        } else {
            Err(format!("tools missing: {}", missing.join(",")))
        };
    }
}

/// Run one check in its own task so a panic is logged (`step=panic`) and the caller's loop goes on.
pub async fn run_guarded<Fut>(check: Fut)
where
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    if let Err(e) = tokio::spawn(check).await {
        let error = match e.try_into_panic() {
            Ok(p) => p
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-string panic".into()),
            Err(e) => format!("task cancelled: {e}"),
        };
        tracing::error!(op = "agy_fast.update", step = "panic", %error, next = "retry next interval", "agy-fast: update check panicked");
    }
}

/// One real check with logging: the loop body.
pub async fn run_once(data_dir: PathBuf, node: String) {
    let client = match reqwest::Client::builder()
        .user_agent("saengharness-agy-fast-update")
        .timeout(Duration::from_secs(60))
        .build()
    {
        Ok(c) => c,
        Err(error) => {
            tracing::error!(op = "agy_fast.update", step = "client", %error, next = "retry next interval", "agy-fast: update failed");
            return;
        }
    };
    let smoke: Smoke = Arc::new(move |dir| node_smoke(&node, dir));
    match check(&Source::github(), &client, &data_dir, &smoke).await {
        Ok(Some((from, to))) => {
            tracing::info!(op = "agy_fast.update", from = %from, to = %to, "agy-fast: updated");
        }
        Ok(None) => {}
        Err(e) => {
            let cur = current_version(&data_dir).unwrap_or_else(|| VERSION.to_string());
            tracing::error!(op = "agy_fast.update", step = e.step, tag = %e.tag, error = %e.error, next = %format!("keep {cur}"), "agy-fast: update refused");
        }
    }
}
