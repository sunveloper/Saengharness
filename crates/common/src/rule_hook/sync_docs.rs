//! Sync-docs guard (owner 2026-12-03, docs/sync-docs.md): the first git `commit`/`merge`/`push`
//! of an armed thread is refused once with [`PROMPT`]; the refusal disarms the thread, so the
//! retried command runs. Armed = a code file changed since the sync point AND (first sync, or at
//! least `min_turns` turns started since it). State: [`STATE_NAME`] in the thread session dir.
//! Everything fails open: a broken state file or git never blocks a command.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::{Context, GIT, git};
use crate::config::{Settings, keys};
use crate::policy::{Class, ClassCtx};

/// The owner's text, sent verbatim (English: it goes to a backend LLM).
pub const PROMPT: &str = "Review our entire session from start to finish and update all relevant project documentation with everything useful we learned and built. Follow these steps:\nInspect existing documentation files first so you update the right places instead of creating duplicate docs.\nCapture key takeaways from this session: new features/architecture changes, key technical decisions (and why), bugs encountered with their root causes and fixes (troubleshooting/gotchas), and any new setup, commands, or configuration steps.\nKeep updates concise and actionable, and remove or update any existing documentation that is now outdated due to our changes.\nProvide a brief summary of which files were updated and what knowledge was added.";

/// Per-thread state file in the session dir (next to `rule_hook.json`).
pub const STATE_NAME: &str = "sync_docs.json";

/// Git paths fingerprinted per `hash-object` call (keeps the command line short on Windows).
const HASH_CHUNK: usize = 100;

/// `sync_docs.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// A sync happened in this thread (guard fired or `!sync-docs`).
    #[serde(default)]
    pub synced: bool,
    /// Repo HEAD at the sync point (first turn before any sync); "" = no repo or no commit.
    #[serde(default)]
    pub sync_head: String,
    /// `turn` at the sync point.
    #[serde(default)]
    pub sync_turn: u64,
    /// Turns started in this thread (the bot bumps it per turn).
    #[serde(default)]
    pub turn: u64,
    /// Code files already dirty (vs `sync_head`) at the sync point, path -> blob hash ("" =
    /// deleted). Unchanged since, they do not re-arm: the sync covered them, even when the
    /// retried commit lands them after `sync_head`.
    #[serde(default)]
    pub sync_dirty: BTreeMap<String, String>,
}

pub fn load(path: &Path) -> Result<State, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

pub fn save(path: &Path, state: &State) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string(state).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| e.to_string())
}

/// `[saengharness] sync_docs_guard` / `sync_docs_min_turns`: the guard's `min_turns`, `None` = off.
pub fn min_turns(settings: &Settings) -> Option<u64> {
    resolve(
        &settings.str(keys::SAENGHARNESS_SYNC_DOCS_GUARD),
        settings.int(keys::SAENGHARNESS_SYNC_DOCS_MIN_TURNS, 0, 10_000),
    )
}

/// [`min_turns`] at the `config.example.toml` defaults (a caller with no `Settings`).
pub fn default_min_turns() -> Option<u64> {
    resolve(
        keys::SAENGHARNESS_SYNC_DOCS_GUARD.default,
        keys::SAENGHARNESS_SYNC_DOCS_MIN_TURNS.default,
    )
}

fn resolve(guard: &str, turns: i64) -> Option<u64> {
    let off = crate::config::FALSY.contains(&guard.trim().to_lowercase().as_str());
    // silent-ok: a negative count (only from the unclamped default path) means no wait
    (!off).then(|| u64::try_from(turns).unwrap_or(0))
}

/// The `commit`/`merge`/`push` verb a command segment runs; `None` for anything else
/// (`merge --abort|--quit`, `--dry-run`, `commit-tree`, `merge-base`, `git log`).
pub fn landing(segment: &str) -> Option<&'static str> {
    static LANDING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"{GIT}(commit|merge|push)(?:\s|$)")).expect("static regex")
    });
    let caps = LANDING.captures(segment)?;
    let rest = &segment[caps.get(0).map_or(0, |m| m.end())..];
    if rest
        .split_whitespace()
        .any(|a| matches!(a, "--abort" | "--quit" | "--dry-run"))
    {
        return None;
    }
    match caps.get(1).map(|m| m.as_str()) {
        Some("commit") => Some("commit"),
        Some("merge") => Some("merge"),
        Some("push") => Some("push"),
        _ => None,
    }
}

fn is_code(repo: &Path, path: &str) -> bool {
    let ctx = ClassCtx {
        state_dirs: &[],
        ignored: None,
        first_line: None,
    };
    matches!(
        Class::of(repo, Path::new(path), &ctx),
        Class::Source | Class::Test | Class::Script | Class::Build
    )
}

fn nul_list(out: &str) -> impl Iterator<Item = &str> {
    out.split(['\0', '\n']).filter(|p| !p.is_empty())
}

/// Code files that differ from `head` in the work tree (staged, unstaged, committed since) plus
/// untracked ones; `head` "" = every tracked file. `None` = `head` is not a commit here.
fn changed_code(repo: &Path, head: &str) -> Option<Vec<String>> {
    let tracked = if head.is_empty() {
        git(&["ls-files", "-z"], repo)
    } else {
        let spec = format!("{head}^{{commit}}");
        if git(&["rev-parse", "--verify", "--quiet", &spec], repo)
            .trim()
            .is_empty()
        {
            return None;
        }
        git(&["diff", "--name-only", "-z", head], repo)
    };
    let untracked = git(&["ls-files", "-z", "--others", "--exclude-standard"], repo);
    let mut paths: Vec<String> = nul_list(&tracked)
        .chain(nul_list(&untracked))
        .filter(|p| is_code(repo, p))
        .map(str::to_string)
        .collect();
    paths.sort();
    paths.dedup();
    Some(paths)
}

/// Blob hash of each path ("" = missing file); `None` = git failed.
fn fingerprints(repo: &Path, paths: &[String]) -> Option<BTreeMap<String, String>> {
    let mut out: BTreeMap<String, String> = paths
        .iter()
        .filter(|p| !repo.join(p).is_file())
        .map(|p| (p.clone(), String::new()))
        .collect();
    let present: Vec<&String> = paths.iter().filter(|p| !out.contains_key(*p)).collect();
    for chunk in present.chunks(HASH_CHUNK) {
        let mut args = vec!["hash-object", "--"];
        args.extend(chunk.iter().map(|p| p.as_str()));
        let text = git(&args, repo);
        let hashes: Vec<&str> = text.lines().map(str::trim).collect();
        if hashes.len() != chunk.len() {
            return None;
        }
        out.extend(
            chunk
                .iter()
                .map(|p| (*p).clone())
                .zip(hashes.into_iter().map(str::to_string)),
        );
    }
    Some(out)
}

/// A code file changed since the sync point; `None` = git could not tell (fail open).
pub fn code_changed_since(repo: &Path, state: &State) -> Option<bool> {
    let changed = changed_code(repo, &state.sync_head)?;
    let known: Vec<String> = changed
        .iter()
        .filter(|p| state.sync_dirty.contains_key(*p))
        .cloned()
        .collect();
    if changed.len() > known.len() {
        return Some(true);
    }
    let now = fingerprints(repo, &known)?;
    Some(now.iter().any(|(p, h)| state.sync_dirty.get(p) != Some(h)))
}

/// The thread is armed: see the module doc. Git failure = not armed, WARN.
pub fn armed(state: &State, repo: &Path, min_turns: u64) -> bool {
    if state.synced && state.turn.saturating_sub(state.sync_turn) < min_turns {
        return false;
    }
    match code_changed_since(repo, state) {
        Some(changed) => changed,
        None => {
            tracing::warn!(
                op = "sync_docs.git",
                repo = %repo.display(),
                sync_head = %state.sync_head,
                error = "sync_head not a commit or git failed",
                next = "allow",
                "sync-docs: not armed"
            );
            false
        }
    }
}

/// Moves `state`'s sync point to now: HEAD, the code files dirty against it, the current turn.
fn sync_now(state: &mut State, repo: Option<&Path>) {
    state.synced = true;
    state.sync_turn = state.turn;
    state.sync_head.clear();
    state.sync_dirty.clear();
    let Some(repo) = repo.filter(|r| r.is_dir()) else {
        return;
    };
    state.sync_head = git(&["rev-parse", "HEAD"], repo).trim().to_string();
    let dirty = changed_code(repo, &state.sync_head).unwrap_or_default(); // silent-ok: HEAD was just read; a failure only means nothing counts as covered
    match fingerprints(repo, &dirty) {
        Some(map) => state.sync_dirty = map,
        None => tracing::warn!(
            op = "sync_docs.git",
            repo = %repo.display(),
            error = "hash-object failed",
            next = "dirty files not covered",
            "sync-docs: fingerprints skipped"
        ),
    }
}

fn warn_state(path: &Path, error: &str) {
    tracing::warn!(
        op = "sync_docs.state",
        path = %path.display(),
        %error,
        next = "allow",
        "sync-docs: state unusable"
    );
}

/// The guard, called first by [`super::deny_reason`]; never lifted by `full_shell`.
pub fn check(command: &str, ctx: &Context) -> Option<String> {
    let path = Path::new(ctx.sync_docs.as_deref()?);
    let repo = Path::new(&ctx.repo);
    if ctx.repo.is_empty() || !repo.is_dir() {
        return None;
    }
    let verb = super::segments(command).into_iter().find_map(landing)?;
    let mut state = match load(path) {
        Ok(state) => state,
        Err(error) => {
            warn_state(path, &error);
            return None;
        }
    };
    if !armed(&state, repo, ctx.sync_docs_min_turns) {
        tracing::debug!(
            op = "sync_docs.guard",
            outcome = "not_armed",
            verb,
            "sync-docs: run on"
        );
        return None;
    }
    sync_now(&mut state, Some(repo));
    if let Err(error) = save(path, &state) {
        // Unsaved, a refusal would repeat forever: let the command run.
        warn_state(path, &error);
        return None;
    }
    let (cmd, _) = crate::redact::scrub(&crate::redact::global().redact(command));
    tracing::info!(
        op = "sync_docs.guard",
        outcome = "fired",
        verb,
        repo = %ctx.repo,
        turn = state.turn,
        cmd = %cmd.chars().take(200).collect::<String>(),
        "sync-docs: refused once"
    );
    Some(format!(
        "Before this {verb}, sync the docs:\n{PROMPT}\nThen re-run the same command."
    ))
}

/// Bot, per turn: `turn += 1`; a missing file is created with `sync_head` = the repo HEAD.
/// Best effort (WARN, the guard then fails open).
pub fn begin_turn(path: &Path, repo: Option<&str>) {
    let mut state = match load(path) {
        Ok(state) => state,
        // silent-ok: a missing file is the thread's first turn, not an error
        Err(_) if !path.exists() => State {
            sync_head: repo
                .map(Path::new)
                .filter(|r| r.is_dir())
                .map(|r| git(&["rev-parse", "HEAD"], r).trim().to_string())
                .unwrap_or_default(), // silent-ok: no repo bound = empty sync_head by design
            ..State::default()
        },
        Err(error) => {
            warn_state(path, &error);
            return;
        }
    };
    state.turn += 1;
    if let Err(error) = save(path, &state) {
        warn_state(path, &error);
    }
}

/// `!sync-docs`: the sync point moves to now (HEAD of `repo`, the current turn).
pub fn mark_synced(path: &Path, repo: Option<&str>) {
    let mut state = load(path).unwrap_or_default(); // silent-ok: missing or corrupt state restarts at turn 0; the sync is written fresh
    sync_now(&mut state, repo.map(Path::new));
    match save(path, &state) {
        Ok(()) => tracing::info!(
            op = "sync_docs.manual",
            path = %path.display(),
            sync_head = %state.sync_head,
            turn = state.turn,
            "sync-docs: synced"
        ),
        Err(error) => warn_state(path, &error),
    }
}
