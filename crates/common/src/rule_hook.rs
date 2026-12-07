//! In-turn rule hook: deny an R4/R5/R6 command before it runs.
//! One classifier for both callers: claude's PreToolUse hook
//! (`saengharness hook rule <ctx>`, [`respond`]) and the harness `run_terminal_command`
//! (in-process, [`load_context`] + [`deny_reason`]). The bot writes the context file per turn
//! ([`write_context`]). Everything fails open: a broken hook never blocks a call.
//! docs/harness.md#rule-hook.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::process::{ConsoleMode, Program, ProgramInputs, SpawnSpec, std_command};

/// Per-turn context file in the session dir.
pub const CONTEXT_NAME: &str = "rule_hook.json";
/// Env the bot sets for the harness: path of this turn's context file.
pub const ENV: &str = "SAENGHARNESS_RULE_HOOK";
pub const OWNER_ORIGIN: &str = "github.com/sunveloper";
/// Most author emails a repo may have for the owner set to apply (Discord select option cap).
pub const MAX_OWNER_AUTHORS: usize = 25;
const GIT_TIMEOUT: Duration = Duration::from_secs(10);

/// This turn's owner prompt and granted repo (`{"owner_prompt", "repo"}`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Context {
    #[serde(default)]
    pub owner_prompt: String,
    #[serde(default)]
    pub repo: String,
    /// The owner approved the full suite and builds for this turn (a goal loop turn, owner
    /// 2026-11-19): R6 is off whatever the prompt says.
    #[serde(default)]
    pub allow_suite: bool,
    /// The thread's `sync_docs.json` path: the sync-docs guard is on ([`sync_docs`]); `None` = off.
    #[serde(default)]
    pub sync_docs: Option<String>,
    /// Turns since the last sync before the guard re-arms (`SAENGHARNESS_SYNC_DOCS_MIN_TURNS`).
    #[serde(default)]
    pub sync_docs_min_turns: u64,
    /// Author emails (lowercase) the owner marked as theirs for `repo`; they count as ONE author
    /// in [`not_solo_reasons`] (design owner-emails D3).
    #[serde(default)]
    pub owner_emails: Vec<String>,
}

fn ci(pattern: &str) -> Regex {
    RegexBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .expect("static regex")
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static regex")
}

/// Case-insensitive match of whole English words (ASCII boundaries, so Thai glued to the word
/// still counts) or of Thai words anywhere.
fn asked(english: &str, thai: &str) -> Regex {
    ci(&format!(
        r"(?:^|[^A-Za-z0-9_])(?:{english})(?:$|[^A-Za-z0-9_])|{thai}"
    ))
}

// Owner-prompt words that grant the action a rule otherwise forbids.
static ASKED_COMMIT: LazyLock<Regex> =
    LazyLock::new(|| asked(r"commit(?:s|ted|ting)?", r"คอมมิต|คอมมิท"));
static ASKED_PUSH: LazyLock<Regex> = LazyLock::new(|| {
    asked(
        r"push(?:es|ed|ing)?|reset(?:s|ting)?|deploy(?:s|ed|ing|ment)?",
        r"พุช",
    )
});
static ASKED_SUITE: LazyLock<Regex> = LazyLock::new(|| {
    asked(
        r"(?:py)?test(?:s|ed|ing)?|(?:re)?build(?:s|ing)?|compil(?:e|es|ed|ing)|tsc|typecheck|type-check|lint(?:s|ed|ing)?",
        r"เทส|บิลด์",
    )
});
/// `git` plus any global options before the subcommand (`-C dir`, `-c k=v`, `--no-pager`, ...).
const GIT: &str = r"\bgit(?:\s+(?:-[Cc]\s+\S+|--(?:git-dir|work-tree|namespace|exec-path|config-env)\s+\S+|--[\w-]+(?:=\S+)?|-[pP]))*\s+";
static DESTRUCTIVE: LazyLock<[(Regex, &str); 2]> = LazyLock::new(|| {
    [
        (re(&format!(r"{GIT}push\b")), "git push"),
        (
            re(&format!(r"{GIT}reset\b[^;&|\n]*\s--hard\b")),
            "git reset --hard",
        ),
    ]
});
static COMMIT: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"{GIT}commit\b")));
static PYTEST: LazyLock<Regex> = LazyLock::new(|| re(r"(?:^|\s|/)pytest(?:\s|$)"));
/// One leading `VAR=value` or wrapper (`env`, `sudo`, `time`, `timeout 600`, `nice -n 10`, ...)
/// with its flags; stripped in a loop before the runner is classified.
static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^(?:[A-Za-z_]\w*=\S*",
        r"|(?:\S*/)?(?:env|sudo|time|nohup|nice|command|exec|builtin|stdbuf)",
        r"(?:\s+-{1,2}[\w-]+(?:=\S+|\s+-?\d+\b)?)*",
        r"|(?:\S*/)?timeout(?:\s+-{1,2}[\w-]+(?:=\S+)?)*\s+\d+(?:\.\d+)?[smhd]?)\s+"
    ))
});
/// Always a full run or a build, whatever the arguments.
static SUITE_OR_BUILD: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^(?:npm|pnpm|yarn)\s+(?:(?:run\s+)?(?:test|build)\b|t\b)",
        r"|^dotnet\s+(?:build|test)\b",
        r"|^mvn\b",
        r"|^(?:\./)?gradlew?\b",
        r"|^cargo\s+(?:\+\S+\s+)?(?:build|b)\b"
    ))
});
/// Runners that are full unless an argument narrows them; the match ends at the runner.
static NARROWABLE: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"^(?:cargo\s+(?:\+\S+\s+)?(?:test|t|check|c|clippy)",
        r"|npx\s+(?:-\S+\s+)*(?:jest|vitest(?:\s+run)?|mocha|ava|playwright\s+test|tsc|webpack|vite\s+build|next\s+build)",
        r"|go\s+(?:build|test|vet)",
        r"|make)\b"
    ))
});
/// `make` targets that mean the whole suite or a build.
const MAKE_FULL: [&str; 6] = ["test", "tests", "check", "build", "all", "compile"];

fn rule_text(rule: &str) -> &'static str {
    match rule {
        "R4" => {
            "R4 (Commits): this repo is not the owner's solo repo on github.com/sunveloper, \
             and the owner did not ask for a commit — leave the work in the tree and say so"
        }
        "R5" => "R5 (Safety): never run destructive or hard-to-undo commands unless the owner asks",
        _ => {
            "R6 (Safety): the full test suite and builds need the owner's approval — \
             run only the test files you added or changed"
        }
    }
}

/// Read-only git stdout; "" on any failure or after 10 s (the child is killed).
fn git(args: &[&str], cwd: &Path) -> String {
    let spec = SpawnSpec {
        program: &Program::Git,
        inputs: &ProgramInputs::default(),
        args: args.iter().map(Into::into).collect(),
        cwd: Some(cwd.to_path_buf()),
        console: ConsoleMode::NoWindow,
        show_tool_consoles: false,
    };
    let Ok(mut cmd) = std_command(&spec) else {
        return String::new();
    };
    let Ok(mut child) = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return String::new();
    };
    // Read on a thread: a full pipe would stall the child while we poll.
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        if let Some(s) = stdout.as_mut()
            && let Err(e) = s.read_to_string(&mut out)
        {
            tracing::warn!(
                error = %e,
                reason = "git output unreadable, partial text kept",
                "rule hook: git read failed"
            );
        }
        out
    });
    let start = Instant::now();
    let ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if start.elapsed() < GIT_TIMEOUT => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                tracing::warn!(
                    reason = "git timed out or try_wait failed, output dropped",
                    "rule hook: git skipped"
                );
                let _ = child.kill(); // silent-ok: best-effort kill of a child already being abandoned
                let _ = child.wait(); // silent-ok: best-effort reap of the killed child
                break false;
            }
        }
    };
    let out = reader.join().unwrap_or_else(|_| {
        tracing::warn!(
            reason = "reader thread panicked, output dropped",
            "rule hook: git read failed"
        );
        String::new()
    });
    if ok { out } else { String::new() }
}

mod r7;
pub mod sync_docs;
pub use r7::{NON_SOLO_PUSH, R7Ctx, ShellHit, SoloFn, shell_write_hit, shell_write_hit_full};

/// This process runs the orchestrator role with `[orchestrator] full_shell` on (design
/// unattended-run D1): [`deny_reason`] skips R4 (commit) and R5 (push/reset words); R7 judges.
static FULL_SHELL_ROLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Set by the harness at the orchestrator's turn start (`harness::shell_guard::turn_start`).
/// ponytail: process-wide, never reset by the harness (one role per harness process); a
/// multi-role process would need it per turn.
pub fn set_full_shell_role(on: bool) {
    FULL_SHELL_ROLE.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn full_shell_role() -> bool {
    FULL_SHELL_ROLE.load(std::sync::atomic::Ordering::Relaxed)
}

/// `in_place` | `worktree` (unset = `worktree`): the thread's workspace, set by the bot on every
/// harness turn and inherited by children and their shells (docs/designs/thread-settings.md P0).
pub const WORKSPACE_ENV: &str = "SAENGHARNESS_WORKSPACE";

thread_local! {
    /// Test seam ([`in_place_for_test`]): overrides [`in_place`] on this thread only.
    static IN_PLACE_TEST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Test seam: `Some` = in-place on/off for this thread; `None` = read the env again.
pub fn in_place_for_test(on: Option<bool>) {
    IN_PLACE_TEST.set(on);
}

/// This turn works in place: every agent edits the thread's checkout, no worktree (P0). The one
/// resolver: R7's push arm and `harness::shell_guard::in_place` read it.
pub fn in_place() -> bool {
    IN_PLACE_TEST.get().unwrap_or_else(|| {
        std::env::var(WORKSPACE_ENV).is_ok_and(|v| v.trim() == "in_place") // silent-ok: unset = worktree
    })
}

/// Approval kinds (`shell_guard::approval_key` prefix) the owner's prompt orders.
/// Never `shell:force_push`: an order to push is not an order to force-push.
pub fn ordered_kinds(owner_prompt: &str) -> Vec<&'static str> {
    static TABLE: LazyLock<[(Regex, &str); 3]> = LazyLock::new(|| {
        [
            (
                asked(r"push(?:es|ed|ing)?", r"พุช"),
                "shell:push_main_non_solo",
            ),
            (
                asked(
                    r"deploy(?:s|ed|ing|ment)?",
                    r"\u{0e14}\u{0e35}\u{0e1e}\u{0e25}\u{0e2d}\u{0e22}",
                ),
                "shell:deploy",
            ),
            (
                // `[^\s\S]` = no Thai word for this kind.
                asked(r"reset(?:s|ting)?|rebase[sd]?|rebasing", r"[^\s\S]"),
                "shell:main_rewrite",
            ),
        ]
    });
    TABLE
        .iter()
        .filter(|(re, _)| re.is_match(owner_prompt))
        .map(|(_, kind)| *kind)
        .collect()
}

/// The owner's prompt allows a commit (R4); shared with the post-turn rule check.
pub fn asked_commit(owner_prompt: &str) -> bool {
    ASKED_COMMIT.is_match(owner_prompt)
}

/// Why the repo is not the owner's solo repo (origin on the owner's GitHub, one author);
/// empty when it is, so commit and push are allowed.
pub fn not_solo_reasons(repo: &Path, owner: &[String]) -> Vec<String> {
    let origin = git(&["remote", "get-url", "origin"], repo)
        .trim()
        .to_string();
    let log = git(&["log", "--format=%ae"], repo);
    let authors: std::collections::HashSet<String> =
        log.split_whitespace().map(str::to_lowercase).collect();
    let mut why = Vec::new();
    if !origin.to_lowercase().contains(OWNER_ORIGIN) {
        let shown = if origin.is_empty() {
            "(ไม่มี)"
        } else {
            &origin
        };
        why.push(format!("origin = {shown}"));
    }
    if authors.len() > MAX_OWNER_AUTHORS {
        // Discord's select cap: the owner set is ignored, the repo stays not solo.
        why.push(format!(
            "ผู้เขียน {} คน (เกิน {MAX_OWNER_AUTHORS})",
            authors.len()
        ));
    } else {
        let marked = authors.iter().filter(|a| owner.contains(a)).count();
        let count = authors.len() - marked + usize::from(marked > 0);
        if count > 1 {
            why.push(format!("ผู้เขียน {count} คน"));
        }
    }
    why
}

/// [`not_solo_reasons`] for landing or pushing main (design unattended-run D1/D4): a repo with no
/// remote at all ignores its missing origin (nothing can be pushed; two authors still count).
/// `harness::tools::merge` and `harness::shell_guard` call this fn.
pub fn push_not_solo_reasons(repo: &Path, owner: &[String]) -> Vec<String> {
    let no_remote = !git(&["rev-parse", "--git-dir"], repo).trim().is_empty()
        && git(&["remote"], repo).trim().is_empty();
    not_solo_reasons(repo, owner)
        .into_iter()
        .filter(|why| !(no_remote && why.starts_with("origin = ")))
        .collect()
}

/// Command segments split on `&&`, `||`, `;`, `|`, newline outside single and double quotes
/// (a backslash escapes the next char outside single quotes; `$'..'` is ANSI-C, so a backslash
/// escapes inside it too); `cd ...` and blanks dropped. Fail closed: when the quote scan cannot
/// be trusted (an unclosed quote, a quoted span holding a newline, or a double-quoted span with
/// `$(` or a backtick, which run commands) the whole command is split naively, quotes ignored.
pub fn segments(command: &str) -> Vec<&str> {
    let parts = split(command, true)
        .or_else(|| split(command, false))
        .unwrap_or_default(); // silent-ok: the naive split always returns Some
    parts
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty() && !p.starts_with("cd "))
        .collect()
}

/// One split pass; `None` = the quote-aware scan found something it cannot trust.
fn split(command: &str, aware: bool) -> Option<Vec<&str>> {
    let b = command.as_bytes();
    let (mut parts, mut start, mut i, mut quote, mut ansi) = (Vec::new(), 0, 0, 0u8, false);
    while i < b.len() {
        let c = b[i];
        let next = b.get(i + 1).copied();
        if aware && quote != 0 {
            match c {
                b'\n' => return None,
                b'\\' if quote == b'"' || ansi => i += 1,
                b'`' if quote == b'"' => return None,
                b'$' if quote == b'"' && next == Some(b'(') => return None,
                _ if c == quote => quote = 0,
                _ => {}
            }
            i += 1;
        } else if aware && c == b'\\' {
            i += 2; // the escaped byte never splits
        } else if aware && (c == b'\'' || c == b'"' || (c == b'$' && next == Some(b'\''))) {
            ansi = c == b'$';
            quote = if ansi { b'\'' } else { c };
            i += if ansi { 2 } else { 1 };
        } else {
            let sep = match c {
                b'&' | b'|' if next == Some(c) => 2,
                b';' | b'|' | b'\n' => 1,
                _ => 0,
            };
            if sep > 0 {
                parts.push(&command[start..i]);
                start = i + sep;
            }
            i += sep.max(1);
        }
    }
    if quote != 0 {
        return None;
    }
    parts.push(&command[start..]);
    Some(parts)
}

/// `cargo check|clippy` is narrowed by `-p`/`--package` before any bare `--`, unless a
/// workspace-wide flag is there too.
fn cargo_lint_narrowed(args: &[&str]) -> bool {
    let own = args.split(|a| *a == "--").next().unwrap_or_default(); // silent-ok: split always yields a first slice
    let package = |a: &&str| {
        matches!(*a, "-p" | "--package")
            || a.starts_with("--package=")
            || (a.starts_with("-p") && !a.starts_with("--"))
    };
    own.iter().any(package) && !own.iter().any(|a| matches!(*a, "--workspace" | "--all"))
}

/// The segment without leading `VAR=value` assignments and wrappers (`env`, `sudo`, `timeout 600`).
fn strip_prefixes(mut segment: &str) -> &str {
    while let Some(m) = PREFIX.find(segment) {
        segment = &segment[m.end()..];
    }
    segment
}

pub fn is_full_suite_or_build(segment: &str) -> bool {
    let segment = strip_prefixes(segment);
    if PYTEST.is_match(&format!(" {segment}")) {
        // A file or node id narrows the run; a bare dir (`pytest tests/`) does not.
        return !segment
            .split_whitespace()
            .any(|a| a.ends_with(".py") || a.contains("::"));
    }
    if SUITE_OR_BUILD.is_match(segment) {
        return true;
    }
    let Some(m) = NARROWABLE.find(segment) else {
        return false;
    };
    let args: Vec<&str> = segment[m.end()..].split_whitespace().collect();
    let positional = || args.iter().filter(|a| !a.starts_with('-'));
    match segment.split_whitespace().next() {
        // `-p` narrows `cargo check`/`clippy`; nothing else does.
        Some("cargo") if !matches!(m.as_str().split_whitespace().last(), Some("test" | "t")) => {
            !cargo_lint_narrowed(&args)
        }
        // A filter, `-p`, `--test`, `--lib`, ... narrows `cargo test`.
        Some("cargo") => {
            positional().next().is_none()
                && !args.iter().any(|a| {
                    matches!(
                        *a,
                        "-p" | "--package" | "--test" | "--lib" | "--bin" | "--doc" | "--example"
                    )
                })
        }
        // A source file narrows a JS runner or `tsc`; `--noEmit` makes `tsc` a typecheck.
        Some("npx") => !args.iter().any(|a| {
            if m.as_str().ends_with("tsc")
                && (a.eq_ignore_ascii_case("--noEmit") || a.eq_ignore_ascii_case("--noEmit=true"))
            {
                return true;
            }
            let ext = a.rsplit('.').next().unwrap_or("");
            a.contains('.')
                && matches!(
                    ext,
                    "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts"
                )
        }),
        // `./...` or no package at all is the whole module.
        Some("go") => args.contains(&"./...") || positional().next().is_none(),
        // Bare `make` or a suite/build target; the value after `-C`/`-f` is not a target.
        _ => {
            let mut targets = Vec::new();
            let mut skip = false;
            for a in &args {
                if std::mem::take(&mut skip) {
                    continue;
                }
                if matches!(*a, "-C" | "-f" | "-I" | "-o" | "-W") {
                    skip = true;
                } else if !a.starts_with('-') && !a.contains('=') {
                    targets.push(*a);
                }
            }
            targets.is_empty() || targets.iter().any(|t| MAKE_FULL.contains(t))
        }
    }
}

/// `(rule, evidence)` sorted by rule, for the commands that break R4/R5/R6 given what the
/// owner's prompt allowed. Git is asked about the repo only on a hit.
pub fn command_hits(
    commands: &[&str],
    owner_prompt: &str,
    repo: &str,
    allow_suite: bool,
    owner: &[String],
) -> Vec<(&'static str, Vec<String>)> {
    let repo_path = Path::new(repo);
    let has_repo = !repo.is_empty() && repo_path.is_dir();
    let mut solo_cache: Option<bool> = None;
    let mut solo = || {
        *solo_cache.get_or_insert_with(|| has_repo && not_solo_reasons(repo_path, owner).is_empty())
    };
    let mut hits = Vec::new();
    if !ASKED_COMMIT.is_match(owner_prompt)
        && has_repo
        && commands.iter().any(|c| COMMIT.is_match(c))
        && !solo()
    {
        hits.push(("R4", vec!["git commit".to_string()]));
    }
    if !ASKED_PUSH.is_match(owner_prompt) {
        let mut found: Vec<String> = DESTRUCTIVE
            .iter()
            .filter(|(p, _)| commands.iter().any(|c| p.is_match(c)))
            .map(|(_, label)| (*label).to_string())
            .collect();
        // Push after an allowed commit is fine in the owner's solo repo.
        if found.iter().any(|f| f == "git push") && solo() {
            found.retain(|f| f != "git push");
        }
        found.sort();
        if !found.is_empty() {
            hits.push(("R5", found));
        }
    }
    if !suite_allowed(owner_prompt, allow_suite) {
        let mut suite: Vec<String> = Vec::new();
        for seg in commands.iter().flat_map(|c| segments(c)) {
            if is_full_suite_or_build(seg) && !suite.iter().any(|s| s == seg) {
                suite.push(seg.to_string());
            }
        }
        if !suite.is_empty() {
            hits.push(("R6", suite));
        }
    }
    hits
}

/// Whether R6 is off for a turn: the caller pre-approved the suite (a goal loop turn) or the
/// owner's own words asked for tests/builds (`ASKED_SUITE`). The same test `command_hits` runs;
/// the bot's prompt line reads this so the model and the hook agree before the first command.
pub fn suite_allowed(owner_prompt: &str, allow_suite: bool) -> bool {
    allow_suite || ASKED_SUITE.is_match(owner_prompt)
}

/// The deny reason for one bash command, or `None` to let it run.
pub fn deny_reason(command: &str, ctx: &Context) -> Option<String> {
    if command.trim().is_empty() {
        return None;
    }
    // Before R4-R6 and never lifted by `full_shell` (docs/sync-docs.md).
    if let Some(reason) = sync_docs::check(command, ctx) {
        return Some(reason);
    }
    let mut hits = command_hits(
        &[command],
        &ctx.owner_prompt,
        &ctx.repo,
        ctx.allow_suite,
        &ctx.owner_emails,
    );
    if full_shell_role() && hits.iter().any(|(rule, _)| *rule != "R6") {
        hits.retain(|(rule, _)| *rule == "R6");
        let (cmd, _) = crate::redact::scrub(&crate::redact::global().redact(command));
        tracing::info!(
            op = "orchestrator.full_shell",
            rule = "R4/R5",
            cmd = %cmd.chars().take(200).collect::<String>(),
            repo = %ctx.repo,
            "rule hook: R4/R5 lifted by full_shell"
        );
    }
    if hits.is_empty() {
        return None;
    }
    let parts: Vec<String> = hits
        .iter()
        .map(|(rule, found)| {
            let matched: String = found.join(", ").chars().take(120).collect();
            format!("{} (matched: {matched})", rule_text(rule))
        })
        .collect();
    let n = segments(command).len();
    let chain = if n > 1 {
        format!(
            " The whole command ({n} segments) was not run: run the other segments on their own, without the matched one."
        )
    } else {
        String::new()
    };
    Some(format!(
        "Blocked by the owner's rules. {}. Do not retry or work around this; continue without it, or ask the owner.{chain}",
        parts.join("; ")
    ))
}

/// The PreToolUse deny for one tool call (claude hook payload), or `None` to let it run.
pub fn decide(payload: &Value, ctx: &Context) -> Option<Value> {
    if payload.get("tool_name").and_then(Value::as_str) != Some("Bash") {
        return None;
    }
    let command = payload
        .pointer("/tool_input/command")
        .and_then(Value::as_str)?;
    let reason = deny_reason(command, ctx)?;
    Some(json!({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": "deny",
        "permissionDecisionReason": reason,
    }}))
}

pub fn load_context(path: &Path) -> Result<Context, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

/// The owner emails of this turn's context file (env [`ENV`]); a missing or unreadable file =
/// empty set (fail closed: the one-author rule) with a WARN. Never logs the addresses.
pub fn env_owner_emails() -> Vec<String> {
    let Some(path) = std::env::var_os(ENV).filter(|p| !p.is_empty()) else {
        tracing::warn!(
            op = "owner_emails.context_missing",
            env = ENV,
            reason = "env unset",
            next = "empty set",
            "owner emails: no context"
        );
        return Vec::new();
    };
    match load_context(Path::new(&path)) {
        Ok(ctx) => ctx.owner_emails,
        Err(error) => {
            tracing::warn!(op = "owner_emails.context_missing", path = %Path::new(&path).display(), %error, next = "empty set", "owner emails: context unreadable");
            Vec::new()
        }
    }
}

/// Deny reason using the context file at `path`; any failure = `None` (fail open).
pub fn denial(command: &str, path: &Path) -> Option<String> {
    let ctx = load_context(path)
        .map_err(|error| {
            tracing::warn!(
                path = %path.display(),
                %error,
                reason = "context unreadable, fail open",
                "rule hook: skipped"
            );
        })
        .ok()?; // silent-ok: error logged by the map_err warn above
    deny_reason(command, &ctx)
}

/// `saengharness hook rule <ctx>`: the deny JSON for a hook payload, or "" (fail open).
pub fn respond(stdin: &str, context_path: &Path) -> String {
    let ctx = match load_context(context_path) {
        Ok(ctx) => ctx,
        Err(error) => {
            tracing::warn!(path = %context_path.display(), %error, reason = "context unreadable, fail open", "rule hook: skipped");
            return String::new();
        }
    };
    let Ok(payload) = serde_json::from_str::<Value>(stdin) else {
        tracing::warn!(reason = "payload not json, fail open", "rule hook: skipped");
        return String::new();
    };
    let Some(deny) = decide(&payload, &ctx) else {
        return String::new();
    };
    tracing::info!(
        reason = deny["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap_or_default(), // silent-ok: Option::as_str on a reason that is a string by construction; only feeds a log field
        "rule hook: denied"
    );
    deny.to_string()
}

/// Hand this turn's owner prompt and granted repo to the hook. Best effort: `None` when the
/// file could not be written (the hook then lets everything run).
pub fn write_context(
    session_dir: &Path,
    owner_prompt: &str,
    repo: Option<&str>,
) -> Option<PathBuf> {
    write_context_with(session_dir, owner_prompt, repo, false)
}

/// [`write_context`] with [`Context::allow_suite`] set by the caller (a goal loop turn).
pub fn write_context_with(
    session_dir: &Path,
    owner_prompt: &str,
    repo: Option<&str>,
    allow_suite: bool,
) -> Option<PathBuf> {
    write_context_full(session_dir, owner_prompt, repo, allow_suite, None, &[])
}

/// [`write_context_with`] plus the sync-docs guard: `sync_docs` = `Some(min_turns)` turns it on
/// with the state file `<session_dir>/sync_docs.json`; `None` = off.
pub fn write_context_full(
    session_dir: &Path,
    owner_prompt: &str,
    repo: Option<&str>,
    allow_suite: bool,
    sync_docs: Option<u64>,
    owner_emails: &[String],
) -> Option<PathBuf> {
    let path = session_dir.join(CONTEXT_NAME);
    let ctx = Context {
        owner_prompt: owner_prompt.to_string(),
        repo: repo.unwrap_or_default().to_string(), // silent-ok: Option repo absent means no repo; empty string is the Context default
        allow_suite,
        sync_docs: sync_docs.map(|_| {
            session_dir
                .join(sync_docs::STATE_NAME)
                .to_string_lossy()
                .into_owned()
        }),
        sync_docs_min_turns: sync_docs.unwrap_or_default(), // silent-ok: guard off = no min turns
        owner_emails: owner_emails.to_vec(),
    };
    let text = serde_json::to_string(&ctx).ok()?; // silent-ok: Context is plain strings, serialization cannot fail
    std::fs::write(&path, text)
        .inspect_err(|e| {
            tracing::warn!(
                path = %path.display(),
                error = %e,
                reason = "rule context not written, hook fails open",
                "rule hook: context write failed"
            );
        })
        .ok()
        .map(|()| path)
}
