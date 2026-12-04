//! `saengharness ctx run|file|search`: keep big tool output out of a backend's context.
//! Output at or under `SAENGHARNESS_CTX_INTENT_BYTES` is printed raw; bigger output
//! is indexed into `ctx.db` and the model gets the chunks matching `--intent`, or head + tail +
//! a source id it can `search` later. Each function returns `(exit code, stdout text)`; the
//! caller prints the text through [`finish`]. See docs/ctx.md.

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE;
use common::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};

use super::store::{Hit, SEARCH_CAP, SEARCH_WINDOW_S, Store};
use super::{
    DB_ENV, EXE_ENV, INTENT_BYTES_DEFAULT, INTENT_BYTES_KEY, INTENT_BYTES_MIN, SESSION_ENV,
};

pub const HEAD_BYTES: usize = 1000;
pub const TAIL_BYTES: usize = 1000;
/// `search` output cap, in chars.
pub const SEARCH_TOTAL_CHARS: usize = 40_000;
/// `run`'s exit code after a timeout kill.
pub const TIMEOUT_EXIT: i32 = 124;
/// `run`'s exit code when no shell could be spawned at all.
pub const SPAWN_FAILED_EXIT: i32 = 127;
/// `ctx.db` file name in the temp dir when `SAENGHARNESS_CTX_DB` is unset.
pub const FALLBACK_DB_NAME: &str = "saengharness_ctx.db";
/// Session used when `SAENGHARNESS_CTX_SESSION` is unset.
pub const FALLBACK_SESSION: &str = "default";
/// A non-interactive `bash -c` sources `$BASH_ENV` (and sh `$ENV`) before the command: an
/// injection path the original command never had.
const STRIP_ENV: [&str; 2] = ["BASH_ENV", "ENV"];

/// What the CLI reads from its env (set by `bot::ctx::ctx_env` for backend children).
#[derive(Clone, Debug)]
pub struct CliEnv {
    pub db: PathBuf,
    pub session: String,
    pub intent_bytes: usize,
    /// The saengharness exe named in the "More:" note, slashed.
    pub exe: String,
}

impl CliEnv {
    pub fn from_process() -> CliEnv {
        CliEnv::from_lookup(&|key| std::env::var(key).ok())
    }

    /// [`CliEnv::from_process`] over `lookup` (env var name to value) instead of the process env.
    pub fn from_lookup(lookup: &dyn Fn(&str) -> Option<String>) -> CliEnv {
        let var = |key: &str| lookup(key).filter(|v| !v.trim().is_empty());
        let intent = var(INTENT_BYTES_KEY.name)
            .and_then(|v| v.trim().parse::<i64>().ok())
            .unwrap_or(INTENT_BYTES_DEFAULT)
            .max(INTENT_BYTES_MIN);
        if var(DB_ENV).is_none() || var(SESSION_ENV).is_none() {
            tracing::warn!(
                reason = "SAENGHARNESS_CTX_DB or SAENGHARNESS_CTX_SESSION unset",
                "ctx: env fallback"
            );
        }
        CliEnv {
            db: var(DB_ENV)
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::temp_dir().join(FALLBACK_DB_NAME)),
            session: var(SESSION_ENV).unwrap_or_else(|| FALLBACK_SESSION.into()),
            intent_bytes: usize::try_from(intent).unwrap_or(usize::MAX),
            exe: exe_from(var(EXE_ENV)),
        }
    }
}

/// `SAENGHARNESS_CTX_EXE`, else this exe; slashed.
pub fn self_exe() -> String {
    exe_from(std::env::var(EXE_ENV).ok().filter(|v| !v.trim().is_empty()))
}

/// `exe` (a non-blank `SAENGHARNESS_CTX_EXE`), else this exe; slashed.
fn exe_from(exe: Option<String>) -> String {
    let exe = exe
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .map(|p| p.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "saengharness".into());
    super::slashed(&exe)
}

/// The text with a trailing newline added when non-empty and missing one.
pub fn finish(text: &str) -> String {
    if text.is_empty() || text.ends_with('\n') {
        text.to_string()
    } else {
        format!("{text}\n")
    }
}

/// Quoted form of a str: single quotes unless it holds `'` and no `"`.
pub fn quote_repr(s: &str) -> String {
    let quote = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::from(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

fn format_hits(hits: &[Hit]) -> String {
    hits.iter()
        .map(|h| {
            format!(
                "--- #{} {} :: {}\n{}",
                h.source, h.label, h.title, h.snippet
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// First [`HEAD_BYTES`] and last [`TAIL_BYTES`], cut on char boundaries.
fn head_tail(text: &str) -> (&str, &str) {
    let head = &text[..text.floor_char_boundary(HEAD_BYTES)];
    let tail = &text[text.ceil_char_boundary(text.len().saturating_sub(TAIL_BYTES))..];
    (head, tail)
}

/// Raw text when small; otherwise index it and return what the model needs.
pub fn sandbox(env: &CliEnv, label: &str, text: &str, intent: Option<&str>) -> String {
    let size = text.len();
    let session = env.session.as_str();
    if size <= env.intent_bytes {
        tracing::info!(
            session,
            len = size,
            outcome = "raw",
            "ctx: output sandboxed"
        );
        return text.to_string();
    }
    let (head, tail) = head_tail(text);
    let note = match index(env, label, text, intent) {
        Ok(Indexed::Matched(out)) => {
            tracing::info!(
                session,
                len = size,
                outcome = "matched",
                "ctx: output sandboxed"
            );
            return out;
        }
        Ok(Indexed::Note(note)) => {
            tracing::info!(
                session,
                len = size,
                outcome = "head-tail",
                "ctx: output sandboxed"
            );
            note
        }
        // Never crash here; the head and tail still beat no output at all.
        Err(err) => {
            tracing::warn!(session, len = size, error = %err, "ctx: index failed");
            format!("[ctx] {size} bytes not indexed: {err}\n")
        }
    };
    format!("{head}\n…\n{note}…\n{tail}")
}

enum Indexed {
    Matched(String),
    Note(String),
}

fn index(
    env: &CliEnv,
    label: &str,
    text: &str,
    intent: Option<&str>,
) -> Result<Indexed, Box<dyn std::error::Error>> {
    let mut store = Store::open(&env.db, &env.session)?;
    store.cleanup()?;
    let sid = store.index(label, text)?;
    let terms = store.terms(sid, 10)?.join(", ");
    let mut note = format!(
        "[ctx] {} bytes ({} lines) indexed as source #{sid}. More: \"{}\" ctx search \"query\" --source {sid}\n[ctx] terms: {terms}\n",
        text.len(),
        text.matches('\n').count(),
        env.exe,
    );
    if let Some(intent) = intent.filter(|i| !i.is_empty()) {
        let hits = store.search(intent, Some(sid), 4)?;
        if !hits.is_empty() {
            return Ok(Indexed::Matched(format!("{note}{}\n", format_hits(&hits))));
        }
        note.push_str(&format!(
            "[ctx] no section matched intent {}; head and tail follow\n",
            quote_repr(intent)
        ));
    }
    Ok(Indexed::Note(note))
}

/// `ctx run`: the command from `--b64` (URL-safe) or the trailing parts (one part verbatim,
/// several shlex-joined), run through bash with stderr merged, exit code passed through.
pub fn run(
    env: &CliEnv,
    intent: Option<&str>,
    timeout_s: f64,
    b64: Option<&str>,
    parts: &[String],
) -> (i32, String) {
    let command = match b64 {
        Some(b64) => match URL_SAFE
            .decode(b64.trim())
            .map_err(|e| e.to_string())
            .and_then(|b| String::from_utf8(b).map_err(|e| e.to_string()))
        {
            Ok(command) => command,
            Err(err) => {
                tracing::warn!(error = %err, "ctx: run bad b64");
                return (2, format!("[ctx] run: bad --b64: {err}"));
            }
        },
        None => {
            let parts = match parts.first() {
                Some(first) if first == "--" => &parts[1..],
                _ => parts,
            };
            match parts {
                [one] => one.clone(),
                _ => shlex::try_join(parts.iter().map(String::as_str))
                    .unwrap_or_else(|_| parts.join(" ")),
            }
        }
    };
    if command.trim().is_empty() {
        tracing::warn!(reason = "no command given", "ctx: run skipped");
        return (2, "[ctx] run: no command given".into());
    }
    tracing::info!(
        session = %env.session,
        len = command.len(),
        preview = %crate::log_preview(&command),
        timeout_s,
        "ctx: run start"
    );
    let started = std::time::Instant::now();
    let (code, out) = execute(&command, timeout_s);
    tracing::info!(
        session = %env.session,
        code,
        len = out.len(),
        ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "ctx: run done"
    );
    let label: String = command.chars().take(120).collect();
    (code, sandbox(env, &format!("run: {label}"), &out, intent))
}

/// Run `command` through Git Bash (Windows) with stderr merged; no bash = the platform shell
/// (`cmd /D /S /C` on Windows, `sh -c` else).
fn execute(command: &str, timeout_s: f64) -> (i32, String) {
    let inputs = ProgramInputs::default();
    let spec = |program: &Program, args: Vec<std::ffi::OsString>| {
        std_command(&SpawnSpec {
            program,
            inputs: &inputs,
            args,
            cwd: None,
            console: ConsoleMode::Inherit,
            show_tool_consoles: false,
        })
    };
    let cmd = spec(&Program::GitBash, vec!["-c".into(), command.into()]).or_else(|e| {
        tracing::warn!(error = %e, reason = "no git bash", "ctx: run falls back to platform shell");
        spec(&Program::RepoTestCommand(command.to_string()), Vec::new())
    });
    let mut cmd = match cmd {
        Ok(cmd) => cmd,
        Err(err) => {
            tracing::warn!(error = %err, outcome = "error", "ctx: run spawn failed");
            return (SPAWN_FAILED_EXIT, format!("[ctx] run: {err}"));
        }
    };
    for key in STRIP_ENV {
        cmd.env_remove(key);
    }
    let timeout = Duration::try_from_secs_f64(timeout_s.max(0.0)).unwrap_or(Duration::MAX);
    match super::exec::capture(cmd, None, true, timeout) {
        Ok(got) => {
            let text = String::from_utf8_lossy(&got.stdout).into_owned();
            if got.timed_out {
                tracing::warn!(timeout_s, outcome = "killed", "ctx: run timed out");
                (
                    TIMEOUT_EXIT,
                    format!(
                        "{text}\n[ctx] command timed out after {timeout_s}s; process tree killed\n"
                    ),
                )
            } else {
                (got.code.unwrap_or(1), text)
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, outcome = "error", "ctx: run spawn failed");
            (SPAWN_FAILED_EXIT, format!("[ctx] run: {err}"))
        }
    }
}

/// `ctx file <path> --intent`: a file through the sandbox. Unreadable = exit 1.
pub fn file(env: &CliEnv, path: &Path, intent: &str) -> (i32, String) {
    tracing::info!(session = %env.session, path = %path.display(), "ctx: file start");
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, "ctx: file unreadable");
            return (1, format!("[ctx] file: {}: {err}", path.display()));
        }
    };
    let text = String::from_utf8_lossy(&bytes);
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let label = format!("file: {}", abs.display());
    (0, sandbox(env, &label, &text, Some(intent)))
}

/// `ctx search "q" ["q" ...] [--source N]`: two best chunks per query, throttled per session.
pub fn search(env: &CliEnv, queries: &[String], source: Option<i64>) -> (i32, String) {
    tracing::info!(session = %env.session, count = queries.len(), source = ?source, "ctx: search start");
    let result = (|| -> Result<(i32, String), Box<dyn std::error::Error>> {
        let mut store = Store::open(&env.db, &env.session)?;
        if !store.throttle()? {
            return Ok((
                2,
                format!(
                    "[ctx] search throttled: over {SEARCH_CAP} calls in {SEARCH_WINDOW_S}s. \
                     Batch several queries into one call, or read the file directly."
                ),
            ));
        }
        let mut blocks = Vec::new();
        let mut used = 0;
        for query in queries {
            let hits = store.search(query, source, 2)?;
            let body = if hits.is_empty() {
                "(no match)".to_string()
            } else {
                format_hits(&hits)
            };
            let block = format!("## {query}\n{body}");
            let len = block.chars().count();
            if used + len > SEARCH_TOTAL_CHARS {
                tracing::warn!(
                    len = used,
                    reason = "output cap",
                    "ctx: search queries skipped"
                );
                blocks.push(format!(
                    "[ctx] output cap {SEARCH_TOTAL_CHARS} chars reached; remaining queries skipped"
                ));
                break;
            }
            blocks.push(block);
            used += len;
        }
        let out = blocks.join("\n\n");
        tracing::info!(count = blocks.len(), len = out.len(), "ctx: search done");
        Ok((0, out))
    })();
    result.unwrap_or_else(|err| {
        tracing::warn!(error = %err, outcome = "error", "ctx: search failed");
        (1, format!("[ctx] search: {err}"))
    })
}
