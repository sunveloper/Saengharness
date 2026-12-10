//! Read gate: `saengharness hook read-gate <context>` on PreToolUse `Read`. A whole-file read of a
//! big source file that repo memory has newer notes about is denied with the folded outline and
//! those notes. Fails open: any doubt lets the read through. docs/memory-api.md.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::mcp_memory::{Folds, MAX_SOURCE_BYTES};
use crate::memory_api::Endpoint;

/// The context file in the session dir, written per turn by the Claude backend.
pub const CONTEXT_NAME: &str = "read_gate.json";
pub const MIN_BYTES: u64 = 1500;
pub const MAX_OUTLINE_CHARS: usize = 6000;
const NOTES_LIMIT: usize = 5;
const NOTES_SHOWN: usize = 3;
const MAX_NOTE_CHARS: usize = 120;
/// Per request and for a whole batch: N paths still wait at most this long.
const NOTES_TIMEOUT: Duration = Duration::from_secs(3);

/// What one turn's gate knows. Empty/0 fields = unset (defaults apply).
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Context {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub repo_root: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub project: String,
    /// Memory API base URL; empty = no notes, so every read passes.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub worker_url: String,
    /// `Bearer <token>`; never in the file: the hook gets the token from env
    /// [`crate::mcp_memory::TOKEN_ENV`] (see [`hook_env`]).
    #[serde(skip)]
    pub authorization: String,
    /// 0 = [`MIN_BYTES`].
    #[serde(skip_serializing_if = "is_zero")]
    pub min_bytes: u64,
    /// 0 = [`MAX_OUTLINE_CHARS`].
    #[serde(skip_serializing_if = "is_zero")]
    pub max_outline_chars: usize,
}

fn is_zero<T: Default + PartialEq>(n: &T) -> bool {
    *n == T::default()
}

impl Context {
    /// The context file, or the default (gate inert) when missing or unreadable.
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| {
                serde_json::from_str(&text)
                    .inspect_err(|e| {
                        tracing::warn!(error = %e, reason = "gate inert", "read-gate: context file unparsable");
                    })
                    .ok()
            })
            .unwrap_or_default() // silent-ok: missing file is the inert gate; a parse error is logged above
    }
}

/// `[memory] read_gate_min_bytes`: size floor of a gated file; 0 (or negative) = [`MIN_BYTES`].
pub fn min_bytes_setting(settings: &common::config::Settings) -> u64 {
    settings
        .int(
            common::config::keys::MEMORY_READ_GATE_MIN_BYTES,
            0,
            i64::MAX,
        )
        .max(0) as u64
}

/// `true` when `[memory] exclude_projects` matches this repo: no gate, so no memory notes.
pub fn excluded(settings: &common::config::Settings, project: &str, repo: Option<&Path>) -> bool {
    let globs = settings.list(common::config::keys::MEMORY_EXCLUDE_PROJECTS);
    let path = repo.map(|r| r.to_string_lossy());
    let hit = memory::obs::project_excluded(&globs, project, path.as_deref());
    if hit {
        tracing::info!(op = "memory.exclude", project = %project, r#where = "read_gate", "read-gate: project excluded");
    }
    hit
}

/// Writes `session_dir/read_gate.json` for this turn (no token: see [`hook_env`]); returns its
/// path, or `""` (no gate) when there is no repo dir or the write failed.
pub fn write_context(
    session_dir: &Path,
    repo: Option<&Path>,
    project: &str,
    endpoint: Option<&Endpoint>,
) -> String {
    write_context_with(session_dir, repo, project, endpoint, 0)
}

/// [`write_context`] with the `min_bytes` floor ([`min_bytes_setting`]; 0 = [`MIN_BYTES`]).
pub fn write_context_with(
    session_dir: &Path,
    repo: Option<&Path>,
    project: &str,
    endpoint: Option<&Endpoint>,
    min_bytes: u64,
) -> String {
    let Some(repo) = repo.filter(|r| r.is_dir()) else {
        return String::new();
    };
    let ctx = Context {
        repo_root: repo.to_string_lossy().into_owned(),
        project: project.to_string(),
        worker_url: endpoint.map(|e| e.url.clone()).unwrap_or_default(), // silent-ok: no endpoint means empty worker url, gate inert
        min_bytes,
        ..Context::default()
    };
    let path = session_dir.join(CONTEXT_NAME);
    let body = serde_json::to_string(&ctx).unwrap_or_default();
    match std::fs::write(&path, body) {
        Ok(()) => path.to_string_lossy().into_owned(),
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                outcome = "skipped",
                "read-gate: context write failed"
            );
            String::new()
        }
    }
}

/// Env for the claude CLI so its read-gate hook (a child of the CLI) gets the API token without
/// a file on disk.
pub fn hook_env(endpoint: Option<&Endpoint>) -> Vec<(String, String)> {
    endpoint
        .map(|e| (crate::mcp_memory::TOKEN_ENV.to_string(), e.token.clone()))
        .into_iter()
        .collect()
}

/// The hook: stdin payload in, one JSON line (or `""` = allow) out. `token` = the memory API
/// token from the hook's env (`""` = none). Never fails.
pub fn respond(stdin: &str, context_path: &Path, token: &str, folds: &dyn Folds) -> String {
    let Ok(payload @ Value::Object(_)) = serde_json::from_str::<Value>(stdin) else {
        return String::new();
    };
    if !context_path.is_file() {
        return String::new();
    }
    let mut ctx = Context::load(context_path);
    if !token.is_empty() {
        ctx.authorization = format!("Bearer {token}");
    }
    let batch = payload
        .get("tool_input")
        .is_some_and(|i| i.get("file_paths").is_some());
    let decision = catch_unwind(AssertUnwindSafe(|| {
        if batch {
            decide_many(&payload, &ctx, folds)
        } else {
            decide(&payload, &ctx, folds)
        }
    }))
    .unwrap_or_else(|_| {
        tracing::warn!(
            reason = "gate panicked, fail open",
            "read-gate: decision panicked"
        );
        None
    });
    decision.map(|d| d.to_string()).unwrap_or_default() // silent-ok: no decision means empty answer, gate allows
}

/// Env the bot sets for the harness: path of this turn's context file (the bin's read_files gate
/// reads it with the token from [`crate::mcp_memory::TOKEN_ENV`]).
pub const HARNESS_ENV: &str = "SAENGHARNESS_READ_GATE";

/// The harness `read_files` gate: `{absolute path: note}` for the whole-file reads in `paths`
/// worth gating (batch [`respond`]). Fails open: any error = empty map.
pub fn harness_notes(
    paths: &[String],
    context_path: &Path,
    token: &str,
    folds: &(dyn Folds + Sync),
) -> HashMap<String, String> {
    if paths.is_empty() {
        return HashMap::new();
    }
    let payload = json!({"tool_name": "Read", "tool_input": {"file_paths": paths}}).to_string();
    // The gate builds its own runtime; the harness calls this from inside one (nesting panics).
    let out = std::thread::scope(|s| {
        s.spawn(|| respond(&payload, context_path, token, folds))
            .join()
            .unwrap_or_else(|_| {
                tracing::warn!(
                    reason = "gate thread panicked, fail open",
                    "read-gate: respond thread panicked"
                );
                String::new()
            })
    });
    if out.is_empty() {
        return HashMap::new();
    }
    let Some(notes) = serde_json::from_str::<Value>(&out)
        .ok()
        .and_then(|v| v.get("notes").and_then(Value::as_object).cloned())
    else {
        tracing::warn!(
            outcome = "skipped",
            reason = "no notes object, fail open",
            "read-gate: harness answer unreadable"
        );
        return HashMap::new();
    };
    notes
        .into_iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
        .collect()
}

/// Deny JSON for a whole-file `Read` worth gating, else `None`.
pub fn decide(payload: &Value, ctx: &Context, folds: &dyn Folds) -> Option<Value> {
    let input = read_input(payload)?;
    let path = ["file_path", "path"]
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str))
        .filter(|p| !p.is_empty())?;
    let file = candidate(Path::new(path), ctx)?;
    if !covers_whole_file(input, &file.abs) {
        return None;
    }
    let notes = fetch_notes(std::slice::from_ref(&file), ctx).pop()?;
    let reason = outline_reason(&file, notes, ctx, folds)?;
    tracing::info!(path, "read-gate: denied");
    Some(json!({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": "deny",
        "permissionDecisionReason": reason,
    }}))
}

/// Batch payload (`tool_input.file_paths`): `{"notes": {absolute path: reason}}`, or `None`.
/// One runtime and client for the batch; lookups overlap under one [`NOTES_TIMEOUT`].
pub fn decide_many(payload: &Value, ctx: &Context, folds: &dyn Folds) -> Option<Value> {
    let paths = read_input(payload)?.get("file_paths")?.as_array()?;
    let started = Instant::now();
    let files: Vec<File> = paths
        .iter()
        .filter_map(Value::as_str)
        .filter(|p| !p.is_empty())
        .filter_map(|p| candidate(Path::new(p), ctx))
        .collect();
    let mut notes = Map::new();
    for (file, found) in files.iter().zip(fetch_notes(&files, ctx)) {
        if let Some(reason) = outline_reason(file, found, ctx, folds) {
            notes.insert(absolute_text(&file.raw), reason.into());
        }
    }
    tracing::info!(
        count = paths.len(),
        checked = files.len(),
        noted = notes.len(),
        ms = started.elapsed().as_millis() as u64,
        "read-gate: batch checked"
    );
    (!notes.is_empty()).then(|| json!({ "notes": notes }))
}

/// `tool_input` of a `Read` call (a payload without `tool_name` counts as one).
fn read_input(payload: &Value) -> Option<&Map<String, Value>> {
    match payload.get("tool_name").and_then(Value::as_str) {
        Some(name) if !name.is_empty() && name != "Read" => None,
        _ => payload.get("tool_input")?.as_object(),
    }
}

/// A file worth asking memory about: inside the repo (links resolved), size in range.
struct File {
    raw: PathBuf,
    abs: PathBuf,
    rel: String,
    len: u64,
    mtime_ms: f64,
}

/// Extensions whose outline is always blank (no parser): never worth a notes lookup.
const UNGATED_EXTENSIONS: [&str; 5] = ["md", "toml", "yaml", "yml", "json"];

/// `true` when the Read has no real range: `offset` absent/null or <= 1 and `limit` absent/null or
/// >= the file's line count (P29). A non-integer offset/limit counts as a real range.
fn covers_whole_file(input: &Map<String, Value>, abs: &Path) -> bool {
    let num = |k: &str| input.get(k).filter(|v| !v.is_null());
    let (offset, limit) = (num("offset"), num("limit"));
    if offset.is_none() && limit.is_none() {
        return true;
    }
    if offset.is_some_and(|v| v.as_i64().is_none_or(|n| n > 1)) {
        return false;
    }
    let Some(limit) = limit else {
        return true;
    };
    let Some(limit) = limit.as_i64() else {
        return false;
    };
    match count_lines(abs) {
        Ok(lines) => limit >= lines as i64,
        Err(e) => {
            tracing::warn!(path = %abs.display(), error = %e, outcome = "allowed", "read-gate: line count failed");
            false
        }
    }
}

/// Lines of a file, streamed in 64 KB chunks (a last line without `\n` counts).
fn count_lines(path: &Path) -> std::io::Result<usize> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut buf = vec![0u8; 64 * 1024];
    let (mut lines, mut last) = (0, b'\n');
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        lines += buf[..n].iter().filter(|b| **b == b'\n').count();
        last = buf[n - 1];
    }
    Ok(lines + usize::from(last != b'\n'))
}

fn candidate(path: &Path, ctx: &Context) -> Option<File> {
    if ctx.repo_root.is_empty() || ctx.worker_url.is_empty() {
        return None;
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or(""); // silent-ok: no extension means gated like any file
    if UNGATED_EXTENSIONS
        .iter()
        .any(|u| ext.eq_ignore_ascii_case(u))
    {
        return None;
    }
    let rel = relative(path, Path::new(&ctx.repo_root))?;
    let abs = normalize(path);
    let meta = std::fs::metadata(&abs).ok().filter(|m| m.is_file())?;
    let min_bytes = if ctx.min_bytes == 0 {
        MIN_BYTES
    } else {
        ctx.min_bytes
    };
    if meta.len() < min_bytes || meta.len() > MAX_SOURCE_BYTES {
        return None;
    }
    let mtime_ms = meta
        .modified()
        .ok()? // silent-ok: filesystem without mtime, no fresh-note check possible
        .duration_since(UNIX_EPOCH)
        .ok()? // silent-ok: mtime before the epoch, no fresh-note check possible
        .as_secs_f64()
        * 1000.0;
    Some(File {
        raw: path.to_path_buf(),
        abs,
        rel,
        len: meta.len(),
        mtime_ms,
    })
}

/// The deny reason for `file` given its fresh `notes`, or `None` when the read should pass.
fn outline_reason(
    file: &File,
    notes: Vec<String>,
    ctx: &Context,
    folds: &dyn Folds,
) -> Option<String> {
    if notes.is_empty() {
        return None;
    }
    let source = String::from_utf8_lossy(&std::fs::read(&file.abs)
        .inspect_err(|e| {
            tracing::warn!(path = %file.abs.display(), error = %e, reason = "no outline", "read-gate: source unreadable");
        })
        .ok()?).into_owned();
    let max = if ctx.max_outline_chars == 0 {
        MAX_OUTLINE_CHARS
    } else {
        ctx.max_outline_chars
    };
    let rel = file.rel.as_str();
    let outline = match catch_unwind(AssertUnwindSafe(|| folds.outline(rel, &source, max))) {
        Ok(outline) => outline.filter(|o| !o.trim().is_empty())?,
        Err(_) => {
            tracing::warn!(path = rel, outcome = "allowed", "read-gate: outline failed");
            return None;
        }
    };
    let mut reason = format!(
        "Read of the whole file is gated: it is {:.1} KB ({} lines). Here is its folded outline \
         instead — pick the region you actually need and read that with offset/limit (the \
         `Lfirst-last` ranges are this file's own line numbers).\n\n{outline}",
        file.len as f64 / 1024.0,
        source.lines().count(),
    );
    reason.push_str(&format!(
        "\n\nRepo memory has {} note(s) about this file written after the file itself:\n{}\n\
         Search them with mem_search before reading the body.",
        notes.len(),
        notes.join("\n"),
    ));
    Some(reason)
}

/// The by-file notes URL for `file`, asking for every path spelling the store may hold.
fn notes_url(file: &File, ctx: &Context) -> String {
    let abs_text = absolute_text(&file.raw);
    let mut spellings: Vec<String> = Vec::new();
    for s in [
        abs_text.clone(),
        abs_text.replace('\\', "/"),
        file.abs.to_string_lossy().into_owned(),
        file.rel.clone(),
        file.rel.replace('/', std::path::MAIN_SEPARATOR_STR),
    ] {
        if !spellings.contains(&s) {
            spellings.push(s);
        }
    }
    let mut query = form_urlencoded::Serializer::new(String::new());
    for s in &spellings {
        query.append_pair("path", s);
    }
    if !ctx.project.is_empty() {
        query.append_pair("projects", &ctx.project);
    }
    query.append_pair("limit", &NOTES_LIMIT.to_string());
    format!(
        "{}/api/memory/observations/by-file?{}",
        ctx.worker_url.trim_end_matches('/'),
        query.finish()
    )
}

/// Per file, up to [`NOTES_SHOWN`] note lines written after its mtime; empty on any failure
/// (no API, timeout, bad answer). One runtime and client; lookups run concurrently and the
/// whole call waits at most [`NOTES_TIMEOUT`].
fn fetch_notes(files: &[File], ctx: &Context) -> Vec<Vec<String>> {
    let mut out = vec![Vec::new(); files.len()];
    if files.is_empty() {
        return out;
    }
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            tracing::warn!(error = %err, outcome = "allowed", "read-gate: notes failed");
            return out;
        }
    };
    rt.block_on(async {
        let client = match crate::memory_api::client(NOTES_TIMEOUT) {
            Ok(client) => client,
            Err(err) => {
                tracing::warn!(error = %err, outcome = "allowed", "read-gate: notes failed");
                return;
            }
        };
        let mut set = tokio::task::JoinSet::new();
        for (i, file) in files.iter().enumerate() {
            let (client, url) = (client.clone(), notes_url(file, ctx));
            let (auth, mtime_ms) = (ctx.authorization.clone(), file.mtime_ms);
            set.spawn(async move {
                let answer = crate::memory_api::send(&client, &url, &auth, None).await;
                (i, fresh_lines(answer, mtime_ms))
            });
        }
        let collect = async {
            while let Some(done) = set.join_next().await {
                match done {
                    Ok((i, lines)) => out[i] = lines,
                    Err(e) => tracing::warn!(error = %e, reason = "notes lookup task lost", "read-gate: notes task failed"),
                }
            }
        };
        if tokio::time::timeout(NOTES_TIMEOUT, collect).await.is_err() {
            tracing::warn!(
                count = files.len(),
                ms = NOTES_TIMEOUT.as_millis() as u64,
                outcome = "allowed",
                "read-gate: notes timed out"
            );
        }
    });
    out
}

/// Note lines newer than `mtime_ms` from one by-file answer; empty (logged) on failure.
fn fresh_lines(answer: Result<(u16, String), String>, mtime_ms: f64) -> Vec<String> {
    let body = match answer {
        Ok((200, body)) => body,
        Ok((status, _)) => {
            tracing::warn!(status, outcome = "allowed", "read-gate: notes failed");
            return Vec::new();
        }
        Err(err) => {
            tracing::warn!(error = %err, outcome = "allowed", "read-gate: notes failed");
            return Vec::new();
        }
    };
    let rows = serde_json::from_str::<Value>(&body)
        .inspect_err(|e| {
            tracing::warn!(error = %e, outcome = "allowed", "read-gate: notes body unparsable");
        })
        .ok()
        .and_then(|v| v.get("observations").and_then(Value::as_array).cloned())
        .unwrap_or_default(); // silent-ok: parse error logged above; no observations means no notes
    rows.iter()
        .filter(|r| {
            r.get("created_at_epoch")
                .and_then(Value::as_f64)
                .is_some_and(|ms| ms > mtime_ms)
        })
        .take(NOTES_SHOWN)
        .map(note_line)
        .collect()
}

/// `- 2026-10-22 [decision] Title`.
fn note_line(row: &Value) -> String {
    use chrono::TimeZone;
    let text = |k: &str| {
        row.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let ms = row
        .get("created_at_epoch")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let day = chrono::Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|t| t.format("%Y-%m-%d").to_string())
        .unwrap_or_default(); // silent-ok: ambiguous local time gives an empty day label, Option
    let kind = text("type").unwrap_or("note");
    let title: String = text("title")
        .or_else(|| text("text"))
        .unwrap_or("")
        .chars()
        .take(MAX_NOTE_CHARS)
        .collect();
    format!("- {day} [{kind}] {title}")
}

fn absolute_text(path: &Path) -> String {
    std::path::absolute(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// Absolute and lexically clean (`.` dropped, `..` applied); no filesystem access.
pub fn normalize(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// [`normalize`]d, then links (symlinks, junctions) resolved: the deepest existing ancestor is
/// canonicalized (`dunce`: no `\\?\` prefix on Windows) and the not-yet-existing rest appended.
pub fn real(path: &Path) -> PathBuf {
    let clean = normalize(path);
    let mut base = clean.as_path();
    let mut rest = Vec::new();
    loop {
        // silent-ok: path not on disk yet, walk up to the nearest existing parent
        if let Ok(mut resolved) = dunce::canonicalize(base) {
            resolved.extend(rest.iter().rev());
            return resolved;
        }
        match (base.parent(), base.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                base = parent;
            }
            _ => return clean,
        }
    }
}

fn parts(path: &Path) -> Vec<String> {
    path.components()
        .map(|c| {
            let s = c.as_os_str().to_string_lossy();
            // Windows paths are case-insensitive (drive letter included).
            if cfg!(windows) {
                s.to_lowercase()
            } else {
                s.into_owned()
            }
        })
        .collect()
}

/// `path` is `root` or below it, both resolved with [`real`]: a link inside the repo that
/// points outside it is outside.
pub fn inside(path: &Path, root: &Path) -> bool {
    relative_parts(path, root).is_some()
}

/// `path` relative to `root` (both [`real`]), `/`-joined, on-disk case; `None` when outside or
/// equal.
pub fn relative(path: &Path, root: &Path) -> Option<String> {
    let rest = relative_parts(path, root)?;
    (!rest.is_empty()).then(|| rest.join("/"))
}

/// The components of real `path` below real `root`; `None` when outside.
fn relative_parts(path: &Path, root: &Path) -> Option<Vec<String>> {
    let (path, root) = (real(path), real(root));
    let (p, r) = (parts(&path), parts(&root));
    (p.len() >= r.len() && p[..r.len()] == r[..]).then(|| {
        path.components()
            .skip(r.len())
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect()
    })
}
