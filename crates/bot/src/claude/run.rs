//! One claude turn (M3): argv, the ping
//! probe, warm `--resume` vs cold-cache restart, size / push rollover with a handoff summary, the
//! stale-resume retry, per-turn inject-block dedupe, the rollover state update and the owner
//! notices. Pure orchestration: every side effect (spawn, session id, transcript, memory, hooks)
//! goes through [`TurnEnv`]; the production adapter runs [`crate::runner::run_cli`].

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use common::config::Settings;
use common::config::keys;
use regex::Regex;
use sha2::{Digest, Sha256};

use crate::claude::profile::{CapHit, Failover, account_tag, model_allowed, model_spec};
use crate::claude::rollover::{
    CLAUDE_STATE_FILE, Limits, REPO_RULES_FILES, REPO_RULES_INLINE_MAX_CHARS, RolloverReason,
    RolloverState, SeedInput, fit_seed, handoff_prompt, load_state, repo_reread_directive,
    save_state, seed_digest, should_rollover,
};
use crate::claude::stream::{
    ClaudeResult, claude_resume_rejected, compact_notice, compacted, is_error_result,
    last_call_prefix_tokens, parse_claude_result, scan_stream_json_result, turn_pushed,
};
use crate::kill_job::owner_killed_result;
use crate::model_resolve::{CLAUDE, Models, Pick};
use crate::t;

/// Shown when a stale `--resume` forced a seeded fresh session.
pub fn rollover_notice_resume() -> &'static str {
    t!(
        th: "🔄 session เดิม resume ไม่ได้ — เปิด session ใหม่พร้อมบริบทย่อ (transcript + git diff --stat)",
        en: "🔄 The old session could not be resumed — opened a new session with a short context (transcript + git diff --stat)"
    )
}
/// Size rollover; `{reason}` = turns / tokens, `{summary}` = summary / transcript.
pub fn rollover_notice_size() -> &'static str {
    t!(
        th: "🔄 session ยาวเกิน ({reason}) — ส่งต่อด้วย {summary} แล้วเปิด session ใหม่",
        en: "🔄 The session is too long ({reason}) — handed over with the {summary} and opened a new session"
    )
}
/// Push rollover (the previous turn finished a `git push`).
pub fn rollover_notice_push() -> &'static str {
    t!(
        th: "🔄 push เสร็จแล้ว — ส่งต่อด้วย {summary} แล้วเปิด session ใหม่",
        en: "🔄 Push done — handed over with the {summary} and opened a new session"
    )
}
/// Replaces the marker-contracts block (`goal_contracts`) on a resumed turn when it is
/// byte-identical to the one the session last received in full (hashes in the rollover state).
pub const INJECT_UNCHANGED_STUB: &str = "[Goal, gate and preference marker contracts: unchanged since an earlier turn of this session — still in force.]";

/// The one-line stand-in for static block `name` (design prompt-injections step 2): names the
/// block, so the model knows its rule still holds.
pub fn inject_stub(name: &str) -> String {
    let label = match name {
        "goal_contracts" => return INJECT_UNCHANGED_STUB.to_owned(),
        "owner_emails" => "Owner-email line",
        "keeper" => "Keeper hint",
        "send_file" => "<send_file> hint",
        other => other,
    };
    format!("[{label}: unchanged since an earlier turn of this session — still in force.]")
}
/// Joins a context block to the prompt.
pub const SEPARATOR: &str = "\n\n---\n\n";

/// `seed` then `prompt`, joined by [`SEPARATOR`]; a `[Gate resolved …]` block in `prompt`
/// ([`crate::gate::resume_block`]) goes before the seed, so a fresh session reads the owner's
/// decision before the handoff it depends on (feedback theme 9, L#53). Empty `seed` = `prompt`.
pub fn seed_then_prompt(seed: &str, prompt: &str) -> String {
    if seed.is_empty() {
        return prompt.to_string();
    }
    let Some((gate, rest)) = lift_gate_answer(prompt) else {
        return format!("{seed}{SEPARATOR}{prompt}");
    };
    tracing::info!(
        len = gate.chars().count(),
        "rollover: gate answer placed before the seed"
    );
    if rest.trim().is_empty() {
        format!("{gate}{SEPARATOR}{seed}")
    } else {
        format!("{gate}{SEPARATOR}{seed}{SEPARATOR}{rest}")
    }
}

/// The resolved-gate block of `prompt` and `prompt` without it; `None` = no complete block.
fn lift_gate_answer(prompt: &str) -> Option<(&str, String)> {
    use crate::gate::{RESUME_END, RESUME_HEADER};
    let start = prompt.find(RESUME_HEADER)?;
    let end = start + prompt[start..].find(RESUME_END)? + RESUME_END.len();
    let rest = format!("{}{}", &prompt[..start], prompt[end..].trim_start());
    Some((&prompt[start..end], rest))
}

/// Per-turn static-block dedupe (claude and Anvil, design prompt-injections step 2):
/// `(prompt to send, hashes to record)`. `blocks` are `(name, text)`; each one `prompt` carries
/// gets its sha256 hex recorded as `name=hash`, `;`-joined (`None` = no block present). On a
/// `resumed` session a block whose hash equals its entry in `last` is replaced by
/// [`inject_stub`]; the last occurrence is replaced, since the blocks sit after the owner's
/// text. An old single-hash `last` (no `=`) matches nothing: everything is sent whole once.
/// The caller records the hashes only when no compaction could have summarised a block away.
pub fn dedupe_inject(
    mut prompt: String,
    blocks: &[(&str, String)],
    resumed: bool,
    last: Option<&str>,
    backend: &str,
) -> (String, Option<String>) {
    let recorded: std::collections::HashMap<&str, &str> = last
        .unwrap_or_default() // silent-ok: no recorded hashes = nothing to stub
        .split(';')
        .filter_map(|pair| pair.split_once('='))
        .collect();
    let (mut hashes, mut stubbed) = (Vec::new(), Vec::new());
    for (name, block) in blocks {
        let Some(at) = (!block.is_empty())
            .then(|| prompt.rfind(block.as_str()))
            .flatten()
        else {
            continue;
        };
        let hash = format!("{:x}", Sha256::digest(block.as_bytes()));
        if resumed && recorded.get(name) == Some(&hash.as_str()) {
            prompt.replace_range(at..at + block.len(), &inject_stub(name));
            stubbed.push(*name);
        }
        hashes.push(format!("{name}={hash}"));
    }
    if !stubbed.is_empty() {
        tracing::info!(
            op = "turn.inject.stubbed",
            backend,
            blocks = %stubbed.join(","),
            reason = "unchanged since the resumed session last got them",
            "inject: blocks stubbed"
        );
    }
    (prompt, (!hashes.is_empty()).then(|| hashes.join(";")))
}

/// `CLAUDE_SESSION_ID_RE` default; a stored id that fails it is never resumed.
static SESSION_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[a-f0-9\-]+$").unwrap());

/// `[claude]` settings a turn reads (see docs/claude.md).
#[derive(Clone, Debug, PartialEq)]
pub struct ClaudeSettings {
    /// `--autocompact` tokens; 0 = flag omitted.
    pub autocompact: i64,
    /// Idle minutes after which the prompt cache counts as cold; 0 = never cold.
    pub cache_ttl_min: f64,
    /// Newest transcript turns kept verbatim in a cold / rollover seed.
    pub cold_verbatim_turns: usize,
    /// Extra CLI args, whitespace-split.
    pub flags: String,
    /// Char cap the handoff prompt asks for, and the rollover seed's char cap (both backends).
    pub handoff_max_chars: usize,
    pub seed_max_chars: usize,
    pub limits: Limits,
    /// `CLAUDE_TRANSPORT`: true = SDK stream-json process (`claude::sdk`), false = one-shot `-p`.
    pub sdk: bool,
    /// `CLAUDE_DISALLOWED_TOOLS`: `--disallowedTools` entries (`Tool` / `Tool(arg)`); empty = no flag.
    pub disallowed_tools: Vec<String>,
    /// `CLAUDE_TOOLS`: `--tools` allow-list of built-in tools; empty = no flag (CLI default set).
    pub tools: Vec<String>,
}

impl Default for ClaudeSettings {
    fn default() -> Self {
        Self {
            autocompact: keys::CLAUDE_AUTOCOMPACT.default,
            cache_ttl_min: keys::CLAUDE_CACHE_TTL_MIN.default,
            cold_verbatim_turns: keys::CLAUDE_COLD_VERBATIM_TURNS.default as usize,
            flags: keys::CLAUDE_FLAGS.default.to_owned(),
            handoff_max_chars: keys::CLAUDE_HANDOFF_MAX_CHARS.default as usize,
            seed_max_chars: keys::CLAUDE_SEED_MAX_CHARS.default as usize,
            limits: Limits {
                max_turns: keys::CLAUDE_ROLLOVER_TURNS.default,
                max_tokens: keys::CLAUDE_ROLLOVER_TOKENS.default,
                push_min_tokens: keys::CLAUDE_ROLLOVER_PUSH_TOKENS.default,
            },
            sdk: transport_is_sdk(keys::CLAUDE_TRANSPORT.default),
            disallowed_tools: keys::CLAUDE_DISALLOWED_TOOLS
                .default
                .iter()
                .map(|t| t.to_string())
                .collect(),
            tools: keys::CLAUDE_TOOLS
                .default
                .iter()
                .map(|t| t.to_string())
                .collect(),
        }
    }
}

/// `CLAUDE_TRANSPORT`: `print` = the one-shot `-p` run; `sdk`, blank or anything else (WARN) =
/// the SDK process.
fn transport_is_sdk(raw: &str) -> bool {
    match raw.trim().to_ascii_lowercase().as_str() {
        "print" => false,
        "" | "sdk" => true,
        other => {
            tracing::warn!(value = other, next = "sdk", "claude: transport unknown");
            true
        }
    }
}

impl ClaudeSettings {
    pub fn from_settings(s: &Settings) -> Self {
        let autocompact = s.int(keys::CLAUDE_AUTOCOMPACT, i64::MIN, i64::MAX);
        let limit = |key| s.int(key, 0, i64::MAX);
        Self {
            autocompact: if autocompact > 0 {
                autocompact.clamp(100_000, 1_000_000)
            } else {
                0
            },
            cache_ttl_min: s.float(keys::CLAUDE_CACHE_TTL_MIN, 0.0),
            cold_verbatim_turns: s.int(keys::CLAUDE_COLD_VERBATIM_TURNS, 1, i64::MAX) as usize,
            flags: s.str(keys::CLAUDE_FLAGS),
            handoff_max_chars: s.int(keys::CLAUDE_HANDOFF_MAX_CHARS, 1_000, i64::MAX) as usize,
            seed_max_chars: s.int(keys::CLAUDE_SEED_MAX_CHARS, 1_000, i64::MAX) as usize,
            limits: Limits {
                max_turns: limit(keys::CLAUDE_ROLLOVER_TURNS),
                max_tokens: limit(keys::CLAUDE_ROLLOVER_TOKENS),
                push_min_tokens: limit(keys::CLAUDE_ROLLOVER_PUSH_TOKENS),
            },
            sdk: transport_is_sdk(&s.str(keys::CLAUDE_TRANSPORT)),
            disallowed_tools: s.list(keys::CLAUDE_DISALLOWED_TOOLS),
            tools: s.list(keys::CLAUDE_TOOLS),
        }
    }
}

/// What one CLI run printed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CliOutput {
    pub stdout: String,
    pub stderr: String,
}

/// Every side effect of a turn. Owners: session store / transcript / memory = M3.9, account env
/// and rules sync = M3.5, MCP and settings hooks = M3.8, spawn = the runner adapter.
pub trait TurnEnv {
    /// The thread's session dir (the CLI cwd); `Err` = the reply.
    fn session_dir(&mut self) -> Result<PathBuf, String>;
    /// Use `account`'s config dir for every run of this turn (env + global rules sync).
    fn use_account(&mut self, account: Option<&str>);
    /// Owner-facing name of an account dir.
    fn account_label(&self, dir: &str) -> String;
    /// The stored claude session id.
    fn session_id(&self) -> Option<String>;
    fn save_session_id(&mut self, id: &str);
    /// Clear the stored id and mark it deliberately invalidated (thread name follows the new id).
    fn drop_session_id(&mut self);
    /// Seconds since the thread's last turn; `None` = no turn yet.
    fn last_turn_age_s(&self) -> Option<f64>;
    fn transcript_len(&self) -> usize;
    /// The transcript rendered compacted, newest `verbatim_turns` turns verbatim.
    fn transcript_compacted(&self, verbatim_turns: usize) -> String;
    /// The repo granted to this thread (may not exist; the turn checks).
    fn granted_repo(&self) -> Option<PathBuf>;
    /// `prompt` with the curated-memory snapshot of a fresh session.
    fn with_session_memory(&mut self, prompt: &str) -> String;
    /// Close the thread's memory session (a rollover seed starts a new one).
    fn end_memory_session(&mut self);
    /// The turn's static injected blocks `(name, text)` ([`dedupe_inject`]); empty = none.
    fn inject_blocks(&self, repo: Option<&Path>) -> Vec<(&'static str, String)>;
    /// `git diff HEAD --stat` in `repo`; "" on failure (production: [`git_diff_stat`]).
    fn git_diff_stat(&self, repo: &Path) -> String;
    /// `--mcp-config … --allowedTools …` for this session, or empty.
    fn mcp_args(&mut self, session_dir: &Path) -> Vec<String>;
    /// Dirs whose `.claude/skills/` the CLI should list (`--add-dir`), synced for this turn
    /// (production: `skills::sync_claude_dir`); empty = none.
    fn skill_dirs(&mut self) -> Vec<PathBuf>;
    /// `--settings …` hook args; `compact_context` = what the SessionStart "compact" hook prints.
    fn settings_args(
        &mut self,
        session_dir: &Path,
        repo: Option<&Path>,
        compact_context: &str,
    ) -> Vec<String>;
    /// Run the CLI with `args` (after the program) and `stdin`; `Err` = the reply (spawn
    /// failure, kill, timeout). `tag` suffixes the job log name ("" = main run).
    fn run(&mut self, args: Vec<String>, stdin: String, tag: &str) -> Result<CliOutput, String>;
    /// The owner killed this turn's job (`!kill` / 💀) during the `stage` run ("handoff" /
    /// "main"): the turn spawns nothing more.
    fn owner_killed(&self, stage: &str) -> bool;
}

/// A finished turn: the parsed result (reply with notices and plan hint) and the pick it ran.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnOutcome {
    pub result: ClaudeResult,
    pub pick: Pick,
}

/// Base argv: stream-json flags (SDK or print transport), model, effort, autocompact,
/// `--tools` (comma-joined `CLAUDE_TOOLS`), `--disallowedTools` (comma-joined
/// `CLAUDE_DISALLOWED_TOOLS`), `CLAUDE_FLAGS`.
pub fn claude_args(
    settings: &ClaudeSettings,
    model: Option<&str>,
    effort: Option<&str>,
) -> Vec<String> {
    let mut args: Vec<String> = if settings.sdk {
        crate::claude::sdk::SDK_ARGS.map(String::from).to_vec()
    } else {
        ["-p", "--output-format", "stream-json", "--verbose"]
            .map(String::from)
            .to_vec()
    };
    if let Some(m) = model.filter(|m| !m.is_empty()) {
        args.extend(["--model".into(), m.into()]);
    }
    if let Some(e) = effort.filter(|e| !e.is_empty()) {
        args.extend(["--effort".into(), e.into()]);
    }
    if settings.autocompact != 0 {
        args.extend(["--autocompact".into(), settings.autocompact.to_string()]);
    }
    if !settings.tools.is_empty() {
        args.extend(["--tools".into(), settings.tools.join(",")]);
    }
    if !settings.disallowed_tools.is_empty() {
        args.extend([
            "--disallowedTools".into(),
            settings.disallowed_tools.join(","),
        ]);
    }
    args.extend(settings.flags.split_whitespace().map(String::from));
    args
}

/// `rollover_notice_size()` filled.
pub fn size_notice(reason: &str, summary: &str) -> String {
    rollover_notice_size()
        .replace("{reason}", reason)
        .replace("{summary}", summary)
}

/// `notice` before `result`, except an error result keeps its prefix first (error
/// classification reads the leading characters).
pub fn with_rollover_notice(notice: &str, result: &str) -> String {
    if is_error_result(result) {
        format!("{result}\n\n{notice}")
    } else {
        format!("{notice}\n\n{result}")
    }
}

/// One 🔒 line on an ERROR result when `model` needs a plan the account (`label`, `plan`) lacks.
pub fn with_plan_hint(result: &str, model: &str, label: &str, plan: &str) -> String {
    if !is_error_result(result)
        || result.contains('🔒')
        || model.is_empty()
        || model_allowed(model, plan)
    {
        return result.to_string();
    }
    // silent-ok: Option plan requirement: model without a plan gate renders an empty plan name
    let needed = model_spec(model).and_then(|s| s.plan).unwrap_or_default();
    t!(
        th: format!(
            "{result}\n🔒 `{model}` ต้องใช้ plan `{needed}` — account `{label}` เป็น `{plan}`: \
             เปลี่ยน model (ดรอปดาวน์ `Claude Model` / `!model`) หรือ account (`!account`)"
        ),
        en: format!(
            "{result}\n🔒 `{model}` needs plan `{needed}` — account `{label}` is `{plan}`: \
             change the model (`Claude Model` dropdown / `!model`) or the account (`!account`)"
        )
    )
}

/// The repo's root `REPO_RULES_FILES` as `### <name>` sections sharing
/// `REPO_RULES_INLINE_MAX_CHARS`; a file identical to an earlier one is sent once.
/// `skip_first`: the first existing file is already in the system prompt (Anvil fences the root
/// `AGENTS.md`, else `CLAUDE.md`), so it and any copy of it are left out (feedback theme 8).
/// ponytail: exact upper-case names; the harness also matches `agents.md` in any case, which
/// only differs on a case-sensitive file system.
pub fn repo_rules_inline(repo: &Path, skip_first: bool) -> String {
    let mut budget = REPO_RULES_INLINE_MAX_CHARS;
    let mut seen: Vec<String> = Vec::new();
    let mut parts = Vec::new();
    for name in REPO_RULES_FILES {
        if budget == 0 {
            break;
        }
        let Ok(bytes) = std::fs::read(repo.join(name)) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes).trim().to_string();
        if skip_first && seen.is_empty() {
            tracing::info!(
                file = name,
                reason = "in the harness system prompt",
                "rollover: repo rules file not inlined"
            );
            seen.push(text);
            continue;
        }
        if text.is_empty() || seen.contains(&text) {
            continue;
        }
        seen.push(text.clone());
        let text = if text.chars().count() > budget {
            let head: String = text.chars().take(budget).collect();
            format!(
                "{}\n… [cut — read the rest of {name} from disk]",
                head.trim_end()
            )
        } else {
            text
        };
        budget = budget.saturating_sub(text.chars().count());
        parts.push(format!("### {name}\n\n{text}"));
    }
    parts.join("\n\n")
}

/// The re-read directive plus the inlined rule files; "" without a repo. Also what the
/// SessionStart "compact" hook prints.
pub fn repo_rules_context(repo: Option<&Path>) -> String {
    repo_rules_context_with(repo, false)
}

/// [`repo_rules_context`]; `skip_first` as [`repo_rules_inline`] (the Anvil rollover).
pub fn repo_rules_context_with(repo: Option<&Path>, skip_first: bool) -> String {
    let Some(repo) = repo else {
        return String::new();
    };
    let directive = repo_reread_directive(&repo.display().to_string());
    let rules = repo_rules_inline(repo, skip_first);
    if rules.is_empty() {
        directive
    } else {
        format!("{directive}\n\n{rules}")
    }
}

fn reread_prefix(context: &str) -> String {
    if context.is_empty() {
        String::new()
    } else {
        format!("{context}{SEPARATOR}")
    }
}

fn existing_repo(env: &dyn TurnEnv) -> Option<PathBuf> {
    env.granted_repo().filter(|r| r.is_dir())
}

/// `git diff HEAD --stat` in `repo`; "" when git fails or exits non-zero.
pub fn git_diff_stat(repo: &Path) -> String {
    // ponytail: no timeout; set `GitOpts::timeout` if git ever hangs.
    match common::process::git(repo, &["diff", "HEAD", "--stat"], &Default::default()) {
        Ok(run) if run.exit_code == Some(0) => run.stdout,
        Ok(run) => {
            tracing::warn!(path = %repo.display(), code = ?run.exit_code, reason = "seed carries no diff", "claude: git diff stat failed");
            String::new()
        }
        Err(e) => {
            tracing::warn!(path = %repo.display(), error = %e, reason = "seed carries no diff", "claude: git diff stat failed");
            String::new()
        }
    }
}

/// The seed for a fresh session replacing a lost one, plus its owner digest; ("", "") when
/// there is nothing to carry. Ends the thread's memory session.
pub fn rollover_seed(
    env: &mut dyn TurnEnv,
    settings: &ClaudeSettings,
    reason: &str,
    summary: Option<&str>,
) -> (String, String) {
    env.end_memory_session();
    let entries = env.transcript_len();
    let transcript = env.transcript_compacted(settings.cold_verbatim_turns);
    let diff = existing_repo(env)
        .map(|repo| env.git_diff_stat(&repo))
        // silent-ok: Option: no existing repo means an empty diff stat in the seed
        .unwrap_or_default();
    seed_from(
        reason,
        summary,
        entries,
        &transcript,
        &diff,
        settings.seed_max_chars,
    )
}

/// [`rollover_seed`]'s pure half (also the harness rollover): the fitted seed plus its digest
/// from the handoff `summary`, the compacted `transcript` of `entries` turns and the repo `diff`
/// stat, at most `max_chars` chars; ("", "") when all three are empty.
pub fn seed_from(
    reason: &str,
    summary: Option<&str>,
    entries: usize,
    transcript: &str,
    diff: &str,
    max_chars: usize,
) -> (String, String) {
    if transcript.is_empty() && diff.is_empty() && summary.is_none() {
        tracing::info!(reason, "claude: rollover seed empty; nothing to carry");
        return (String::new(), String::new());
    }
    let (seed, sections) = fit_seed(&SeedInput {
        summary,
        transcript,
        diff_stat: diff,
        max_chars,
        ..SeedInput::new(reason)
    });
    let digest = seed_digest(&sections, entries);
    (seed, digest)
}

fn save(path: &Path, state: &RolloverState) {
    if let Err(e) = save_state(path, state) {
        tracing::warn!(path = %path.display(), error = %e, "claude: rollover state save failed");
    }
}

fn fresh_state(entries: usize) -> RolloverState {
    RolloverState {
        turn_base: entries as i64,
        ..Default::default()
    }
}

/// At most 120 chars of `text` on one line, for a log `preview` field.
pub fn log_preview(text: &str) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(120)
        .collect();
    flat.trim().to_string()
}

/// argv for the log: flag names, plus the value of a flag that never holds a secret, a path or
/// inline JSON (`--model`, `--effort`, `--resume`, `--autocompact`, `--max-turns`).
pub fn argv_summary(args: &[String]) -> String {
    const SHOWN: [&str; 5] = [
        "--model",
        "--effort",
        "--resume",
        "--autocompact",
        "--max-turns",
    ];
    let mut parts = Vec::new();
    let mut show_next = false;
    for arg in args {
        if show_next {
            parts.push(arg.clone());
            show_next = false;
        } else if arg.starts_with('-') {
            parts.push(arg.clone());
            show_next = SHOWN.contains(&arg.as_str());
        }
    }
    parts.join(" ")
}

/// One claude turn for `channel_id`. `account` forces the account (the pre-thread ping).
/// A prompt of "ping" is a connectivity probe: no resume, no session save, no hooks.
pub fn run_turn(
    models: &Models,
    settings: &ClaudeSettings,
    env: &mut dyn TurnEnv,
    channel_id: u64,
    prompt: &str,
    account: Option<&str>,
) -> TurnOutcome {
    let started = std::time::Instant::now();
    if account.is_none()
        && let Some(lost) = models.claude.accounts().lost_pin(channel_id)
    {
        tracing::warn!(
            channel = channel_id,
            account = %account_tag(&lost),
            reason = "thread pinned to a removed account; no fallback",
            "claude: turn refused"
        );
        return TurnOutcome {
            result: failed(account_gone_text(&lost)),
            pick: models.resolve(CLAUDE, channel_id, false, Some(&lost)),
        };
    }
    let moved = account
        .is_none()
        .then(|| models.claude.accounts().failback(channel_id))
        .flatten();
    // Owner 2026-11-04 (gate C): a pin at its real cap never moves by itself; the limit reply
    // makes the job post the session-limit card, where the owner picks.
    if account.is_none()
        && moved.is_none()
        && let Some(hit) = models.claude.accounts().cap_hit(channel_id)
    {
        tracing::warn!(
            channel = channel_id,
            account = %account_tag(&hit.dir),
            reset_at = ?hit.reset_at,
            reason = "pinned account at its cap; the limit card decides",
            "claude: turn refused"
        );
        return TurnOutcome {
            result: failed(cap_text(&hit, crate::lounge::now())),
            pick: models.resolve(CLAUDE, channel_id, false, Some(&hit.dir)),
        };
    }
    let session_dir = env.session_dir();
    let pick = models.resolve(CLAUDE, channel_id, true, account);
    tracing::info!(
        channel = channel_id,
        account = %pick.account.as_deref().map_or_else(|| "-".to_string(), account_tag),
        forced_account = account.is_some(),
        model = pick.model.as_deref().unwrap_or(""),
        effort = pick.effort.as_deref().unwrap_or(""),
        source = pick.source,
        ping = prompt.trim() == "ping",
        len = prompt.chars().count(),
        preview = %log_preview(prompt),
        "claude: turn start"
    );
    let reply = match session_dir {
        Ok(dir) => turn(settings, env, &pick, &dir, prompt),
        Err(e) => {
            tracing::warn!(channel = channel_id, error = %log_preview(&e), "claude: session dir failed");
            ClaudeResult {
                reply: e,
                ..Default::default()
            }
        }
    };
    let accounts = models.claude.accounts();
    let dir = pick
        .account
        .clone()
        .unwrap_or_else(|| accounts.effective_dir());
    let plan = accounts.plan_of(&dir);
    let hinted = with_plan_hint(
        &reply.reply,
        pick.model.as_deref().unwrap_or(""),
        &env.account_label(&dir),
        &plan,
    );
    if hinted.len() != reply.reply.len() {
        tracing::info!(
            channel = channel_id,
            model = pick.model.as_deref().unwrap_or(""),
            %plan,
            account = %account_tag(&dir),
            reason = "error result and the model needs another plan",
            "claude: plan hint added"
        );
    }
    // Appended: error detection reads the reply's prefix.
    let reply = ClaudeResult {
        reply: match &moved {
            Some(m) => format!("{hinted}\n\n{}", failover_text(m)),
            None => hinted,
        },
        ..reply
    };
    let error = is_error_result(&reply.reply);
    tracing::info!(
        channel = channel_id,
        ms = started.elapsed().as_millis() as u64,
        outcome = if error { "error" } else { "ok" },
        session = reply.session_id.as_deref().unwrap_or(""),
        len = reply.reply.chars().count(),
        count = reply.chips.len(),
        preview = %if error { log_preview(&reply.reply) } else { String::new() },
        "claude: turn done"
    );
    TurnOutcome {
        result: reply,
        pick,
    }
}

/// The notice of a thread moved off a capped account, or back home (`AccountSource::failover`).
pub fn failover_text(moved: &Failover) -> String {
    if moved.back {
        return t!(
            th: format!(
                "🔙 Claude account `{}` พ้น cap แล้ว — ย้าย thread กลับจาก `{}` ({})",
                account_tag(&moved.to),
                account_tag(&moved.from),
                if moved.resumed { "ต่อ session เดิม" } else { "เริ่ม session ใหม่" }
            ),
            en: format!(
                "🔙 Claude account `{}` is under its cap again — moved the thread back from `{}` ({})",
                account_tag(&moved.to),
                account_tag(&moved.from),
                if moved.resumed { "continuing the old session" } else { "starting a new session" }
            )
        );
    }
    t!(
        th: format!(
            "🔀 Claude account `{}` ชน cap — ย้าย thread ไป `{}` ({})",
            account_tag(&moved.from),
            account_tag(&moved.to),
            if moved.resumed {
                "ต่อ session เดิม"
            } else {
                "เริ่ม session ใหม่"
            }
        ),
        en: format!(
            "🔀 Claude account `{}` hit its cap — moved the thread to `{}` ({})",
            account_tag(&moved.from),
            account_tag(&moved.to),
            if moved.resumed {
                "continuing the old session"
            } else {
                "starting a new session"
            }
        )
    )
}

/// The reply of a turn refused because the thread's account is at its cap. Holds "session
/// limit" and "resets HH:MM" so the job posts the limit card (`is_session_limit_error`,
/// `quota::parse_reset_time`). Names the capped window (5-hour / 7-day) and, when the reset is
/// not on `now`'s local day, its date after the clock (owner 2026-11-16: `resets 02:59` on a
/// 7-day cap read as "tonight" for a week).
pub fn cap_text(hit: &CapHit, now: f64) -> String {
    let tag = account_tag(&hit.dir);
    let window = hit.window_text();
    let resets = hit.resets_text(now);
    t!(
        th: format!("⚠️ Claude account `{tag}` ติด session limit ({window}){resets} — เลือก account/backend ที่จะใช้ต่อในการ์ด"),
        en: format!("⚠️ Claude account `{tag}` hit its session limit ({window}){resets} — pick the account/backend to continue on the card")
    )
}

/// The reply of a turn on a thread whose pinned account dir is gone: no other account is used.
pub fn account_gone_text(dir: &str) -> String {
    t!(
        th: format!(
            "❌ Claude account ที่ผูกกับ thread นี้ (`{}`) ถูกลบไปแล้ว — thread ไม่ย้ายไป account อื่น: เปิด thread ใหม่แทน",
            account_tag(dir)
        ),
        en: format!(
            "❌ The Claude account pinned to this thread (`{}`) was deleted — the thread does not move to another account: open a new thread instead",
            account_tag(dir)
        )
    )
}

fn failed(reply: String) -> ClaudeResult {
    ClaudeResult {
        reply,
        ..Default::default()
    }
}

fn turn(
    settings: &ClaudeSettings,
    env: &mut dyn TurnEnv,
    pick: &Pick,
    session_dir: &Path,
    prompt: &str,
) -> ClaudeResult {
    env.use_account(pick.account.as_deref());
    let mut args = claude_args(settings, pick.model.as_deref(), pick.effort.as_deref());
    args.extend(env.mcp_args(session_dir));
    // Only the MCP servers passed above: account connectors would add ~2.1k tokens per call.
    args.push("--strict-mcp-config".into());

    // A probe, not a turn: the forced account's config dir does not hold this channel's
    // session, and saving the probe's id would cold-start the pinned account's next turn.
    if prompt.trim() == "ping" {
        tracing::info!(argv = %argv_summary(&args), reason = "probe: no resume, no session save, no hooks", "claude: ping argv");
        return match env.run(args, prompt.to_string(), "") {
            Ok(out) => parse_claude_result(&out.stdout, &out.stderr),
            Err(e) => {
                tracing::warn!(error = %log_preview(&e), "claude: ping run failed");
                failed(e)
            }
        };
    }

    let repo = existing_repo(env);
    if let Some(repo) = &repo {
        args.extend(["--add-dir".into(), repo.display().to_string()]);
    }
    // The bot's skills (docs/skills.md#claude-listing): after the repo, so a repo skill of the
    // same name keeps its plain name.
    for dir in env.skill_dirs() {
        args.extend(["--add-dir".into(), dir.display().to_string()]);
    }
    let context = repo_rules_context(repo.as_deref());
    args.extend(env.settings_args(session_dir, repo.as_deref(), &context));
    let reread = reread_prefix(&context);
    let state_path = session_dir.join(CLAUDE_STATE_FILE);

    let stored_id = env.session_id();
    if let Some(id) = stored_id.as_deref().filter(|id| !SESSION_ID.is_match(id)) {
        tracing::warn!(session = %log_preview(id), reason = "fails CLAUDE_SESSION_ID_RE; never resumed", "claude: stored session id invalid");
    }
    let resume_id = stored_id.filter(|id| SESSION_ID.is_match(id));
    let idle_s = env.last_turn_age_s();
    let cache_cold =
        settings.cache_ttl_min > 0.0 && idle_s.is_some_and(|s| s > settings.cache_ttl_min * 60.0);
    let mut resumed = resume_id.is_some() && !cache_cold;
    if resume_id.is_none() {
        tracing::info!(reason = "no stored session id", "claude: session fresh");
    }
    let mut prompt = prompt.to_string();
    let mut notice = String::new();
    if let Some(id) = resume_id.as_deref() {
        if resumed {
            let entries = env.transcript_len();
            let state = load_state(&state_path);
            let reason = should_rollover(
                entries as i64 - state.turn_base,
                state.prefix_tokens,
                state.pushed,
                &settings.limits,
            );
            match reason {
                None => {
                    tracing::info!(
                        session = id,
                        idle_s = idle_s.unwrap_or(-1.0),
                        turns = entries as i64 - state.turn_base,
                        prefix_tokens = state.prefix_tokens.unwrap_or(-1),
                        "claude: session resume"
                    );
                    args.extend(["--resume".into(), id.into()]);
                }
                Some(reason) => {
                    // Too large: ask the live session for a handoff summary, then restart seeded.
                    let mut handoff = args.clone();
                    handoff.extend(["--resume", id, "--max-turns", "1"].map(String::from));
                    tracing::info!(
                        session = id,
                        reason = reason.as_str(),
                        "claude: handoff summary requested"
                    );
                    let handoff = env.run(
                        handoff,
                        handoff_prompt(settings.handoff_max_chars),
                        ".handoff",
                    );
                    if env.owner_killed("handoff") {
                        // No seed: the session and state stay, so the next turn retries.
                        return failed(owner_killed_result().to_string());
                    }
                    let summary = handoff
                        .inspect_err(|e| {
                            tracing::warn!(session = id, error = %log_preview(e), reason = "seed falls back to the transcript", "claude: handoff summary failed");
                        })
                        .ok()
                        .and_then(|out| scan_stream_json_result(&out.stdout).result_text)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    let why = match reason {
                        RolloverReason::Pushed => "previous turn finished a git push".to_string(),
                        r => format!("session too large ({})", r.as_str()),
                    };
                    let (seed, digest) = rollover_seed(env, settings, &why, summary.as_deref());
                    env.drop_session_id();
                    save(&state_path, &fresh_state(entries));
                    resumed = false;
                    prompt = seed_then_prompt(&seed, &prompt);
                    prompt = format!("{reread}{prompt}");
                    let kind = if summary.is_some() {
                        "summary"
                    } else {
                        "transcript"
                    };
                    notice = match reason {
                        RolloverReason::Pushed => rollover_notice_push().replace("{summary}", kind),
                        r => size_notice(r.as_str(), kind),
                    };
                    if !digest.is_empty() {
                        notice = format!("{notice}\n{digest}");
                    }
                    tracing::info!(
                        session = id,
                        reason = reason.as_str(),
                        summary_len = summary.as_ref().map_or(0, |s| s.chars().count()),
                        seed_len = seed.chars().count(),
                        "claude: rollover; session id invalidated, starting fresh"
                    );
                }
            }
        } else {
            // Cold cache: a rewritten prefix costs nothing now; restart with the condensed history.
            let entries = env.transcript_len();
            let history = env.transcript_compacted(settings.cold_verbatim_turns);
            prompt = seed_then_prompt(&history, &prompt);
            prompt = format!("{reread}{prompt}");
            env.drop_session_id();
            save(&state_path, &fresh_state(entries));
            tracing::info!(
                session = id,
                idle_s = idle_s.unwrap_or(-1.0),
                count = entries,
                reason = "prompt cache assumed cold (idle > CLAUDE_CACHE_TTL_MIN)",
                "claude: session fresh; session id invalidated"
            );
        }
    }
    if !resumed {
        prompt = env.with_session_memory(&prompt);
    }
    let full_prompt = prompt.clone();
    let blocks = env.inject_blocks(repo.as_deref());
    let last = load_state(&state_path).inject_hash;
    let (prompt, inject_hash) = dedupe_inject(prompt, &blocks, resumed, last.as_deref(), CLAUDE);

    tracing::info!(argv = %argv_summary(&args), resumed, sdk = settings.sdk, len = prompt.chars().count(), "claude: argv");
    let mut out = match env.run(args.clone(), prompt, "") {
        Ok(out) => out,
        Err(e) => {
            tracing::warn!(error = %log_preview(&e), "claude: run failed");
            return failed(e);
        }
    };

    // Stale resume id: drop it and retry fresh once, unless the result confirms the resume.
    let mut resume_seed = None;
    if let Some(id) = resume_id.as_deref().filter(|_| resumed) {
        let confirmed = scan_stream_json_result(&out.stdout)
            .session_id
            .is_some_and(|sid| sid.eq_ignore_ascii_case(id));
        if !confirmed
            && claude_resume_rejected(&out.stdout, &out.stderr, id)
            && !env.owner_killed("main")
        {
            let (seed, digest) = rollover_seed(env, settings, "resume failed", None);
            tracing::warn!(
                session = id,
                stderr = %log_preview(&out.stderr),
                seed_len = seed.chars().count(),
                reason = "resume rejected (stale id); session id invalidated, retrying fresh once",
                "claude: resume rejected"
            );
            env.drop_session_id();
            save(&state_path, &fresh_state(env.transcript_len()));
            let fresh: Vec<String> = args
                .into_iter()
                .filter(|a| a != "--resume" && a != id)
                .collect();
            let body = seed_then_prompt(&seed, &full_prompt);
            let input = env.with_session_memory(&format!("{reread}{body}"));
            out = match env.run(fresh, input, ".retry") {
                Ok(out) => out,
                Err(e) => {
                    tracing::warn!(error = %log_preview(&e), "claude: retry run failed");
                    return failed(e);
                }
            };
            resume_seed = Some((seed, digest));
        }
    }

    let mut result = parse_claude_result(&out.stdout, &out.stderr);
    if let Some(id) = &result.session_id {
        env.save_session_id(id);
    }
    let prefix = last_call_prefix_tokens(&out.stdout);
    let current = load_state(&state_path);
    let was_compacted = compacted(&out.stdout);
    let updated = RolloverState {
        turn_base: current.turn_base,
        prefix_tokens: prefix.or(current.prefix_tokens),
        // Auto-compaction may have summarised the block away: re-send it in full next turn.
        inject_hash: inject_hash.filter(|_| !was_compacted),
        pushed: turn_pushed(&out.stdout),
    };
    if prefix.is_some() || updated != current {
        save(&state_path, &updated);
    }
    let mut notices = Vec::new();
    match resume_seed {
        Some((seed, digest)) if !seed.is_empty() => notices.push(if digest.is_empty() {
            rollover_notice_resume().to_string()
        } else {
            format!("{}\n{digest}", rollover_notice_resume())
        }),
        _ if !notice.is_empty() => notices.push(notice),
        _ => {}
    }
    if was_compacted {
        notices.push(compact_notice(&out.stdout));
    }
    if !notices.is_empty() {
        result.reply = with_rollover_notice(&notices.join("\n"), &result.reply);
    }
    result
}
