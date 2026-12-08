//! claude session rollover and handoff (M3).
//!
//! Pure decision (`should_rollover`) and seed building (`fit_seed`, `seed_digest`) plus the
//! per-session rollover state file (`load_state` / `save_state`). All lengths are counted in
//! chars, never bytes.

use std::path::Path;

use serde_json::{Map, Value};

use crate::t;

pub const ROLLOVER_TURNS_DEFAULT: i64 = 100;
pub const ROLLOVER_TOKENS_DEFAULT: i64 = 256_000;

/// State file of a claude session, inside the session dir.
pub const CLAUDE_STATE_FILE: &str = "claude_rollover.json";
/// State file of a harness session, inside the session dir.
pub const HARNESS_STATE_FILE: &str = "harness_rollover.json";

/// Repo rule files inlined after the reread directive, and their total char budget.
pub const REPO_RULES_FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];
pub const REPO_RULES_INLINE_MAX_CHARS: usize = 6000;

/// [`handoff_prompt`] before its `{max_chars}` is filled.
pub const HANDOFF_PROMPT_TEMPLATE: &str = "\
We are about to roll this conversation over into a fresh session. Write a
handoff summary of THIS conversation for the session that will continue the
work. Use EXACTLY these markdown headings, in this order:

## Latest owner instruction
## Goal
## User messages
## Decisions
## Files touched
## Errors and Fixes
## Shell snippets
## Current state
## Where work stopped
## Unfinished work
## Risks
## Next step
## Open questions

Rules:
- Under `## Latest owner instruction` quote the owner's most recent instruction verbatim
  (the last request or gate answer before THIS handoff request; this request and any
  bot-added block are not owner instructions), then one line: whether it
  is done, and if not, the task to continue immediately as the first action of the new
  session. An instruction to go into a folder, read only its rule files and wait for
  instructions expires with the owner's next message: never quote it as the latest
  instruction, never carry it over as a standing rule or gate.
- Stay under {max_chars} characters. Terse bullets, no prose padding.
- Keep every heading. Write (none) under one with nothing to say.
- Copy paths, commands, error strings and identifiers exact, never paraphrased.
- Under `## User messages` quote every user request briefly, in order, and
  record every correction the user made to how the work is done.
- Under `## Errors and Fixes` list each error hit and what fixed it.
- Under `## Shell snippets` copy verbatim, in fenced blocks, every shell command or
  snippet used 3 or more times in this conversation (env prefixes, branch and worktree
  names, test filters, one-liners), then the last 20 command lines you ran, oldest first.
- Under `## Where work stopped` quote the last action. Under `## Unfinished
  work` list anything half-done or awaiting verification. Under `## Risks`
  list what could break next or needs care.
- If an earlier handoff summary appears in this conversation, fold into yours
  whatever from it is still true and drop what is stale — a rollover chain
  must not lose old decisions.
Do NOT run any tools and do NOT change any files — answer with the summary text only.";

/// Sent with `--resume <id> --max-turns 1` to make the old session write its own handoff of
/// at most `max_chars` characters (`[claude] handoff_max_chars`, both backends).
pub fn handoff_prompt(max_chars: usize) -> String {
    HANDOFF_PROMPT_TEMPLATE.replace("{max_chars}", &max_chars.to_string())
}

const DISK_SENTENCE: &str = "This is a fresh session continuing an earlier one, not a new thread. Trust this summary for intent, but check the files on disk before acting — the disk is the truth. Unless the prompt below gives a new order, continue at once with the owner's latest instruction (`## Latest owner instruction`, else the last turn below); do not wait for instructions.";

pub const SUMMARY_TITLE: &str = "## Handoff summary";
pub const GOAL_TITLE: &str = "## Repo goal";
pub const GATES_TITLE: &str = "## Open owner gates";
pub const DIFF_TITLE: &str = "## Uncommitted changes (git diff --stat)";
pub const TRANSCRIPT_TITLE: &str = "## Earlier conversation (compacted)";
const DROP_ORDER: [&str; 3] = [TRANSCRIPT_TITLE, DIFF_TITLE, GATES_TITLE];

/// Prepended to a fresh session that replaces one which had a repo granted.
pub fn repo_reread_directive(repo: &str) -> String {
    format!(
        "[Fresh session] The granted repo is {repo}. Before acting, re-read its root README.md, AGENTS.md and CLAUDE.md (whichever exist) and follow their rules — the earlier session's reads did not carry over."
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RolloverReason {
    Turns,
    Tokens,
    Pushed,
}

impl RolloverReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Turns => "turns",
            Self::Tokens => "tokens",
            Self::Pushed => "pushed",
        }
    }
}

/// Rollover thresholds; a value <= 0 disables that trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_turns: i64,
    pub max_tokens: i64,
    /// `pushed` trigger floor; <= 0 (the default) disables it.
    pub push_min_tokens: i64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_turns: ROLLOVER_TURNS_DEFAULT,
            max_tokens: ROLLOVER_TOKENS_DEFAULT,
            push_min_tokens: 0,
        }
    }
}

/// Why the session should roll over, or `None`. Priority: turns, tokens, pushed.
pub fn should_rollover(
    turn_count: i64,
    prefix_tokens: Option<i64>,
    pushed: bool,
    limits: &Limits,
) -> Option<RolloverReason> {
    if limits.max_turns > 0 && turn_count >= limits.max_turns {
        return Some(RolloverReason::Turns);
    }
    if limits.max_tokens > 0 && prefix_tokens.is_some_and(|p| p >= limits.max_tokens) {
        return Some(RolloverReason::Tokens);
    }
    if pushed
        && limits.push_min_tokens > 0
        && prefix_tokens.is_some_and(|p| p >= limits.push_min_tokens)
    {
        return Some(RolloverReason::Pushed);
    }
    None
}

/// Inputs of `fit_seed`. Start from `SeedInput::new(reason)` and override fields.
#[derive(Debug, Clone, Copy)]
pub struct SeedInput<'a> {
    pub reason: &'a str,
    pub summary: Option<&'a str>,
    pub transcript: &'a str,
    pub goal_block: Option<&'a str>,
    pub gates: &'a [String],
    pub diff_stat: &'a str,
    pub max_chars: usize,
}

impl<'a> SeedInput<'a> {
    pub fn new(reason: &'a str) -> Self {
        Self {
            reason,
            summary: None,
            transcript: "",
            goal_block: None,
            gates: &[],
            diff_stat: "",
            max_chars: common::config::keys::CLAUDE_SEED_MAX_CHARS.default as usize,
        }
    }
}

/// (title, body) sections that survived fitting.
pub type Sections = Vec<(&'static str, String)>;

fn clen(s: &str) -> usize {
    s.chars().count()
}

fn char_head(s: &str, n: usize) -> String {
    common::text::clip_chars(s, n).to_owned()
}

fn char_tail(s: &str, n: usize) -> String {
    common::text::clip_tail(s, n).to_owned()
}

/// The seed text, always <= `max_chars` chars, plus the sections that survived. The compacted
/// transcript goes in only without a summary.
/// Shrink order: transcript cut from its start (at a line boundary), then whole
/// sections dropped bottom-up (transcript, diff, gates), then the summary's middle.
pub fn fit_seed(input: &SeedInput) -> (String, Sections) {
    let max = input.max_chars;
    let header = format!(
        "[Session rollover — reason: {}]\n{DISK_SENTENCE}",
        input.reason
    );
    let mut sections: Sections = Vec::new();
    let mut push = |title: &'static str, body: Option<&str>| {
        if let Some(body) = body.map(str::trim).filter(|b| !b.is_empty()) {
            sections.push((title, body.to_string()));
        }
    };
    let summary = input.summary.map(str::trim).filter(|s| !s.is_empty());
    push(SUMMARY_TITLE, summary);
    push(GOAL_TITLE, input.goal_block);
    let bullets: Vec<String> = input
        .gates
        .iter()
        .map(|g| g.trim())
        .filter(|g| !g.is_empty())
        .map(|g| format!("- {g}"))
        .collect();
    push(GATES_TITLE, Some(&bullets.join("\n")));
    push(DIFF_TITLE, Some(input.diff_stat));
    // The summary or the replayed turns, never both (feedback theme 8, #15): the handoff already
    // quotes the owner's messages and the latest instruction verbatim.
    if summary.is_none() {
        push(TRANSCRIPT_TITLE, Some(input.transcript));
    }

    let render = |parts: &Sections| {
        let mut out = header.clone();
        for (title, body) in parts {
            out.push_str("\n\n");
            out.push_str(title);
            out.push('\n');
            out.push_str(body);
        }
        out
    };
    let mut text = render(&sections);

    // 1) Keep the transcript's tail.
    if clen(&text) > max
        && let Some(idx) = sections.iter().position(|(t, _)| *t == TRANSCRIPT_TITLE)
    {
        let body_len = clen(&sections[idx].1);
        let room = max as i64 - (clen(&text) - body_len) as i64 - 1;
        if room >= 1 {
            let mut tail = char_tail(&sections[idx].1, room as usize);
            if let Some(at) = tail.find('\n') {
                tail = tail[at..].to_string();
            }
            sections[idx].1 = format!("…{tail}");
            text = render(&sections);
        }
    }
    // 2) Drop whole sections bottom-up.
    for title in DROP_ORDER {
        if clen(&text) <= max {
            break;
        }
        if sections.iter().any(|(t, _)| *t == title) {
            sections.retain(|(t, _)| *t != title);
            text = render(&sections);
        }
    }
    // 3) Cut the summary's middle.
    if clen(&text) > max
        && let Some(idx) = sections.iter().position(|(t, _)| *t == SUMMARY_TITLE)
    {
        let body = &sections[idx].1;
        let body_len = clen(body);
        let room = (max as i64 - (clen(&text) - body_len) as i64 - 3).max(0) as usize;
        let head = room / 3;
        let tail = char_tail(body, room - head);
        sections[idx].1 = format!("{}\n…\n{tail}", char_head(body, head));
        text = render(&sections);
    }
    if clen(&text) > max {
        text = char_head(&text, max);
    }
    (text, sections)
}

/// The seed text alone; see `fit_seed`.
pub fn build_seed(input: &SeedInput) -> String {
    fit_seed(input).0
}

/// One Thai line naming what a fitted seed carries; "" when nothing worth naming survived.
pub fn seed_digest(sections: &[(&'static str, String)], transcript_turns: usize) -> String {
    let body = |title: &str| {
        sections
            .iter()
            .find(|(t, _)| *t == title)
            .map(|(_, b)| b.as_str())
    };
    let mut parts = Vec::new();
    if let Some(summary) = body(SUMMARY_TITLE) {
        let chars = clen(summary);
        parts.push(t!(
            th: format!("handoff {chars} ตัวอักษร"),
            en: format!("handoff {chars} chars")
        ));
    }
    if let Some(transcript) = body(TRANSCRIPT_TITLE) {
        parts.push(if transcript.starts_with('…') {
            t!(
                th: format!("transcript ท้าย {transcript_turns} เทิร์น (ตัดต้น)"),
                en: format!("transcript last {transcript_turns} turns (start cut)")
            )
        } else {
            t!(
                th: format!("transcript {transcript_turns} เทิร์น"),
                en: format!("transcript {transcript_turns} turns")
            )
        });
    }
    if let Some(diff) = body(DIFF_TITLE) {
        let files = diff.lines().filter(|l| l.contains('|')).count();
        parts.push(t!(
            th: format!("diff {files} ไฟล์"),
            en: format!("diff {files} files")
        ));
    }
    if parts.is_empty() {
        String::new()
    } else {
        t!(
            th: format!("📦 ส่งต่อ: {}", parts.join(" · ")),
            en: format!("📦 Handed over: {}", parts.join(" · "))
        )
    }
}

/// Per-session rollover state (`claude_rollover.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RolloverState {
    /// Transcript length when the current CLI session started. agy: turns since the session
    /// opened or was last compacted (a counter).
    pub turn_base: i64,
    /// Last-call prompt prefix of the previous turn.
    pub prefix_tokens: Option<i64>,
    /// sha256 hex of the inject block the session last received in full.
    pub inject_hash: Option<String>,
    /// The previous turn finished a successful `git push`.
    pub pushed: bool,
}

fn json_int(value: Option<&Value>) -> Option<i64> {
    // `as_i64` is None for bools and strings; a bool is not an int.
    value.and_then(Value::as_i64)
}

/// Load the state; defaults on a missing or corrupt file, never fails.
pub fn load_state(path: &Path) -> RolloverState {
    let mut state = RolloverState::default();
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(path = %path.display(), %error, reason = "read failed; defaults used", "claude: rollover state unreadable");
            }
            return state;
        }
    };
    let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&raw) else {
        tracing::warn!(path = %path.display(), len = raw.len(), reason = "not a JSON object; defaults used", "claude: rollover state unreadable");
        return state;
    };
    if let Some(turn_base) = json_int(data.get("turn_base")) {
        state.turn_base = turn_base;
    }
    state.prefix_tokens = json_int(data.get("prefix_tokens"));
    state.inject_hash = data
        .get("inject_hash")
        .and_then(Value::as_str)
        .map(str::to_string);
    state.pushed = data.get("pushed") == Some(&Value::Bool(true));
    state
}

/// Save the state atomically (`<path>.tmp`, then rename). Optional fields only when set.
pub fn save_state(path: &Path, state: &RolloverState) -> std::io::Result<()> {
    let mut map = Map::new();
    map.insert("turn_base".into(), state.turn_base.into());
    map.insert("prefix_tokens".into(), state.prefix_tokens.into());
    if let Some(hash) = &state.inject_hash {
        map.insert("inject_hash".into(), hash.clone().into());
    }
    if state.pushed {
        map.insert("pushed".into(), true.into());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, Value::Object(map).to_string())?;
    std::fs::rename(&tmp, path)
}
