//! Repo goal (M6.3). Doc: `docs/goal.md`.
//!
//! ONE durable goal per repo (proposed | active | done), keyed by repo identity
//! (`memory_ui::project_of`), never by thread: a new thread on the same repo, any backend, reads
//! the same objective back. State is SQLite (`goal`, `goal_items`, `goal_history`), so a restart
//! loses nothing. The backend proposes, restates and ticks the goal with a `SAENGHARNESS_GOAL` line
//! the bot strips from the reply; the goal block and the marker contract are rebuilt from the
//! store every turn. [`Goals::get`] is the one resolver: the per-turn block, the sub-goal section
//! and the goal card (M6.4) all render from it. Every method is blocking (SQLite).

use common::store::Db;
use std::path::Path;
use std::sync::LazyLock;

use memory::curated::{MarkerAt, json_object_after, take_markers};
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const GOAL_MARKER: &str = "SAENGHARNESS_GOAL";

/// English only: it is sent to backends, next to a confirmed goal's block. A backend never sets
/// or changes a goal (owner 2026-10-29: only `!goal set`); it can only tick verified items.
pub const GOAL_CONTRACT: &str = r#"[Goal marker]
The owner sets the repo goal above with `!goal set`; never propose, change or
extend it yourself. After you have VERIFIED an acceptance item yourself (test
output, a diff you read), write one evidence line per item in your reply (the
command you ran and its decisive output), then add one line:
SAENGHARNESS_GOAL {"met": ["a1"]}
An item measured by a number that is not there yet: report where it stands with
SAENGHARNESS_GOAL {"progress": {"a2": "839/963 exact"}}
The bot removes these lines from your reply."#;

/// The contract next to a PROPOSED goal's block (owner 2026-11-18, gate E): a backend may draft
/// its acceptance items, which the owner reviews and confirms; objective and boundary stay the
/// owner's. Same header as [`GOAL_CONTRACT`] so the transcript strips either.
pub const GOAL_DRAFT_CONTRACT: &str = r#"[Goal marker]
The repo goal above is a proposal the owner has not confirmed yet. Only when asked
to draft its acceptance items, add one line with 3-8 short, verifiable items:
SAENGHARNESS_GOAL {"acceptance": ["tests for X pass", "docs/x.md updated"]}
It replaces the draft items; the owner reviews and confirms. Never change the
objective or the boundary. The bot removes the line from your reply."#;

/// The bot-typed turn `!goal set` queues when the owner gave no items (owner 2026-11-18, gate
/// E). English; the proposal's block and [`GOAL_DRAFT_CONTRACT`] ride in behind it.
pub const GOAL_DRAFT_PROMPT: &str = "Draft the acceptance items for the proposed repo goal \
below. Read the repo as needed to make them concrete, but change no file and run nothing that \
writes. Give 3-8 short items, each one checkable with evidence (a test, a command output, a \
file). The goal then runs as an unattended loop that may run the full test suite and builds, \
so every item must be reachable inside that loop: never an item about commits that already \
exist (history is not rewritten), one that waits for the owner, or one that needs hardware or \
access the agent cannot drive. Prefer items with a number the loop can report as progress \
(e.g. `839/963 fights exact`). Reply with one line per item for the owner, then one line: \
SAENGHARNESS_GOAL {\"acceptance\": [\"item 1\", \"item 2\"]}";

pub const OBJECTIVE_MAX_CHARS: usize = 500;
pub const BOUNDARY_MAX_CHARS: usize = 500;
pub const ACCEPTANCE_MAX_CHARS: usize = 300;
/// The card renders one select option per item (Discord caps a select at 25); 12 keeps the
/// per-turn block small as well.
pub const ACCEPTANCE_MAX_ITEMS: usize = 12;
/// Item text as shown in the per-turn block; the stored text is longer.
const BLOCK_ITEM_CHARS: usize = 160;

/// A step of [`crate::MIGRATIONS`]. `goal_items.pos` keeps the item order; `goal_history.goal`
/// is the archived goal as JSON.
pub const SCHEMA: &str = "CREATE TABLE goal (
    repo_key TEXT PRIMARY KEY,
    objective TEXT NOT NULL,
    boundary TEXT NOT NULL,
    status TEXT NOT NULL,
    source_channel INTEGER,
    card_channel INTEGER,
    card_message INTEGER,
    updated_at INTEGER NOT NULL
);
CREATE TABLE goal_items (
    repo_key TEXT NOT NULL,
    id TEXT NOT NULL,
    pos INTEGER NOT NULL,
    text TEXT NOT NULL,
    met INTEGER NOT NULL,
    met_at INTEGER,
    PRIMARY KEY (repo_key, id)
);
CREATE TABLE goal_history (
    id INTEGER PRIMARY KEY,
    repo_key TEXT NOT NULL,
    archived_at INTEGER NOT NULL,
    reason TEXT NOT NULL,
    goal TEXT NOT NULL
);
CREATE INDEX goal_history_repo ON goal_history (repo_key, id);";

/// The goal loop (Antigravity `/goal` study, doc `docs/spikes.md`): on top of the M6.3 tables,
/// tables, since an existing `bot.db` already ran [`SCHEMA`].
pub const LOOP_SCHEMA: &str = "ALTER TABLE goal ADD COLUMN loop INTEGER NOT NULL DEFAULT 0;
ALTER TABLE goal ADD COLUMN continuations INTEGER NOT NULL DEFAULT 0;
ALTER TABLE goal ADD COLUMN loop_cap INTEGER NOT NULL DEFAULT 30;";

/// Unattended runs (owner 2026-11-14): consecutive failed turns and the wall-clock end of a loop.
/// `loop_until` 0 = no deadline (a loop started before this step).
pub const RETRY_SCHEMA: &str = "ALTER TABLE goal ADD COLUMN loop_errors INTEGER NOT NULL DEFAULT 0;
ALTER TABLE goal ADD COLUMN loop_until INTEGER NOT NULL DEFAULT 0;";

/// Antigravity `/goal` behaviour (owner 2026-11-15): when the loop started (the proto's
/// `started_at`), so the per-turn block prints `Time spent so far`. Stored, not derived from
/// `loop_until - SAENGHARNESS_GOAL_MAX_HOURS`: that setting can change while a loop runs. 0 = a
/// loop started before this step: no time line.
pub const STARTED_SCHEMA: &str =
    "ALTER TABLE goal ADD COLUMN loop_started INTEGER NOT NULL DEFAULT 0;";

/// Owner 2026-11-19: an item's last reported progress (`{"progress": {..}}`) and the loop's
/// count of finished turns in a row that neither ticked nor moved an item.
pub const PROGRESS_SCHEMA: &str = "ALTER TABLE goal_items ADD COLUMN progress TEXT;
ALTER TABLE goal ADD COLUMN loop_stall INTEGER NOT NULL DEFAULT 0;";

/// Owner 2026-11-23 (ROADMAP §2): the thread that owns the loop. NULL = a loop started before this
/// step (the first thread that finishes a turn claims it, [`Goals::claim_loop`]).
pub const LOOP_CHANNEL_SCHEMA: &str = "ALTER TABLE goal ADD COLUMN loop_channel INTEGER;";

/// `SAENGHARNESS_GOAL_CONTINUATIONS`'s default: how many turns the loop may chain on its own;
/// 0 = no turn cap (owner 2026-11-24: 0, was 10000, before that 200).
pub const LOOP_CAP_DEFAULT: u32 = 0;
/// The clamp the settings read applies (0..=this; 0 = unlimited).
pub const LOOP_CAP_MAX: u32 = 10_000;
/// `SAENGHARNESS_GOAL_MAX_HOURS`'s default and clamp: how long a loop may run, wall clock; 0 = no
/// deadline (`loop_until` 0) (owner 2026-11-24: 0, was 72, before that 12).
pub const LOOP_HOURS_DEFAULT: u32 = 0;
pub const LOOP_HOURS_MAX: u32 = 168;
/// Owner 2026-11-24: the shortest total watchdog cap a goal-loop turn gets when its loop deadline
/// is (nearly) reached as it starts, so the turn still has time to end cleanly; 0 would mean "no
/// cap" to the watchdog. The turn's after-turn pass then stops the loop with [`loop_time_text`].
pub const TURN_DEADLINE_FLOOR_S: f64 = 60.0;

/// Owner 2026-11-24: the watchdog limits of a goal-loop turn started at `started` (epoch s).
/// `limits` are the long ones; their total cap becomes the time left until `goal`'s loop deadline
/// when that is shorter, floored at [`TURN_DEADLINE_FLOOR_S`]. Unchanged: no goal, the loop off,
/// no deadline (`loop_until` 0, an old row) or a deadline past the long cap. On a trip the
/// watchdog kills the turn as for any cap; the after-turn pass then stops the loop
/// (`loop_time_text`).
pub fn cap_turn_at_deadline(
    limits: crate::watch::Limits,
    goal: Option<&Goal>,
    started: f64,
    job: &str,
    channel: u64,
) -> crate::watch::Limits {
    let Some(goal) = goal.filter(|g| g.loop_on && g.loop_until > 0) else {
        return limits;
    };
    let left = (goal.loop_until as f64 - started).max(TURN_DEADLINE_FLOOR_S);
    if limits.max_total_s > 0.0 && left >= limits.max_total_s {
        return limits;
    }
    tracing::info!(
        op = "goal.turn_cap",
        job,
        channel,
        repo = %goal.repo_key,
        loop_until = goal.loop_until,
        remaining_s = (goal.loop_until as f64 - started) as i64,
        cap_s = left as i64,
        long_s = limits.max_total_s as i64,
        floor_s = TURN_DEADLINE_FLOOR_S as i64,
        "goal: loop turn watchdog capped at the loop deadline"
    );
    crate::watch::Limits {
        max_total_s: left,
        ..limits
    }
}
/// Consecutive failed turns a loop retries before it stops.
pub const LOOP_ERROR_MAX: u32 = 5;
/// `SAENGHARNESS_GOAL_STALL_TURNS`'s default and clamp: finished turns in a row without a tick or
/// a progress change before the loop stops (0 = never).
pub const STALL_TURNS_DEFAULT: u32 = 3;
pub const STALL_TURNS_MAX: u32 = 50;
/// `SAENGHARNESS_GOAL_TOKEN_CAP`'s default and clamp: billed ledger tokens one loop may spend
/// (0 = no cap). 20M = about 100 loop turns at the ledger's 2026-11 p90 of ~230k per turn.
pub const TOKEN_CAP_DEFAULT: u64 = 20_000_000;
pub const TOKEN_CAP_MAX: u64 = 1_000_000_000;
/// A progress value as stored and shown.
pub const PROGRESS_MAX_CHARS: usize = 80;
/// Retry backoff: 2, 4, 8 .. minutes, at most 30; a parsed limit reset waits for the reset + 60 s.
const RETRY_BASE_S: i64 = 120;
const RETRY_MAX_S: i64 = 1800;
const RESET_GRACE_S: i64 = 60;

/// The turn text that starts the loop once the owner confirms the goal. English: a backend reads
/// it as the owner's message (the goal block rides in behind it).
pub const GOAL_START_PROMPT: &str = "Start working on the repo goal now. Work through the open \
acceptance items one by one, and mark each item you verified with a SAENGHARNESS_GOAL {\"met\": [...]} \
line, after one evidence line per item (the command and its decisive output). Do not stop \
while any item is open. The owner approved running the full test suite and builds for this \
goal run. This is an unattended run: the owner is away and will not answer questions in chat. Do not ask \
for approval of a design or a plan; pick the most reasonable option, state it in one line, and \
keep going. Ask the owner only with a SAENGHARNESS_GATE line, and only when the work cannot go on \
without a decision only the owner can make.";

/// The turn text after a turn that left items open: mirrors Antigravity's goal stop hook
/// (`goal_stop_hook.go`, "You are still working toward the user's goal"; its five-step verify
/// checklist verbatim, owner 2026-11-15). English, like the start prompt. A constant: the
/// scheduler's retry rows and `watch::long_turn` match it exactly, so the hook's per-turn
/// values (`Time spent so far`, `Continuation: #n`) ride the goal block ([`goal_block`]). No
/// cancel line: a backend never changes a goal (owner 2026-10-29).
pub const GOAL_LOOP_PROMPT: &str = "You are still working toward the user's goal. Do not stop \
until the task is fully complete. The goal block below holds the objective, the open acceptance \
items, the time spent so far and the continuation number.\n\
Before concluding, verify your work:\n\
1. Re-read the original request (the objective and every acceptance item) and identify every concrete deliverable.\n\
2. Build a checklist that maps every explicit requirement and deliverable to concrete evidence.\n\
3. For each deliverable, confirm it is done by checking actual output: file contents, test results, build logs, the repo's existing tests.\n\
4. Wanting to be done or having spent effort is not the same as being done. Only real evidence counts.\n\
5. If anything is unfinished or unverified, keep going. If anything is uncertain, spend more time to validate.\n\
Mark each item you verified with a SAENGHARNESS_GOAL {\"met\": [...]} line, after one evidence line \
per item (the command and its decisive output); the loop ends on its own once every item is met. \
For an item measured by a number, report where it stands with a SAENGHARNESS_GOAL \
{\"progress\": {\"a2\": \"839/963\"}} line: the loop stops after a few turns in a row that tick \
nothing and move no progress. The owner approved running the full test suite and builds for \
this goal run. This is an unattended run: do not ask for approval in chat; pick the most \
reasonable option and keep going. Use a SAENGHARNESS_GATE line only for a decision only the owner can \
make. If there is still work to do, take the next step now.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Proposed,
    Active,
    Done,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Proposed => "proposed",
            Status::Active => "active",
            Status::Done => "done",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "proposed" => Some(Status::Proposed),
            "active" => Some(Status::Active),
            "done" => Some(Status::Done),
            _ => None,
        }
    }
}

/// One acceptance item; `met_at` (unix s) is the daily report's "progress".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub text: String,
    pub met: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub met_at: Option<i64>,
    /// Where the item stands, as the backend last reported it (`{"progress": {"a2": ".."}}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<String>,
}

/// The Discord message that is this goal's card (edited in place, M6.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardRef {
    pub channel_id: u64,
    pub message_id: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Goal {
    pub repo_key: String,
    pub objective: String,
    pub acceptance: Vec<Item>,
    pub boundary: String,
    pub status: Status,
    pub source_channel: Option<u64>,
    #[serde(default)]
    pub card: Option<CardRef>,
    /// The loop runs (Antigravity's stop-hook half): the bot chains turns until every item is met,
    /// the owner stops it, or [`Goal::continuations`] reaches [`Goal::loop_cap`].
    #[serde(default)]
    pub loop_on: bool,
    /// Turns the loop chained on its own since it started; the proto's `continuation_count`.
    #[serde(default)]
    pub continuations: u32,
    /// The cap this loop was started with (the config's value at start time); 0 = no cap.
    #[serde(default = "cap_default")]
    pub loop_cap: u32,
    /// Consecutive failed loop turns; a chained turn resets it.
    #[serde(default)]
    pub loop_errors: u32,
    /// Unix s the loop stops at (`SAENGHARNESS_GOAL_MAX_HOURS` from its start); 0 = no deadline.
    #[serde(default)]
    pub loop_until: i64,
    /// Unix s the loop started (`start_loop`); 0 = unknown (an older loop).
    #[serde(default)]
    pub loop_started: i64,
    /// Finished turns in a row that neither ticked an item nor changed a progress value.
    #[serde(default)]
    pub loop_stall: u32,
    /// The thread that owns the running loop (ROADMAP §2: one repo goal, many threads): only its
    /// finished turns chain, retry or count a stall. `None` = not claimed yet. Kept after a stop
    /// so `!goal stop` can still drop that thread's scheduled retry.
    #[serde(default)]
    pub loop_channel: Option<u64>,
    pub updated_at: i64,
}

fn cap_default() -> u32 {
    LOOP_CAP_DEFAULT
}

impl Goal {
    /// Items not yet met, in order.
    pub fn open_items(&self) -> impl Iterator<Item = &Item> {
        self.acceptance.iter().filter(|a| !a.met)
    }

    /// `channel` may drive the loop: it owns it, or nobody claimed it yet. Read-only twin of
    /// [`Goals::claim_loop`].
    pub fn loop_owned_by(&self, channel: u64) -> bool {
        self.loop_channel.is_none_or(|owner| owner == channel)
    }

    /// Ids of the met items, in order.
    pub fn met_ids(&self) -> Vec<&str> {
        self.acceptance
            .iter()
            .filter(|a| a.met)
            .map(|a| a.id.as_str())
            .collect()
    }

    /// All items met: nothing is left for the loop (an item-less goal never counts).
    pub fn complete(&self) -> bool {
        !self.acceptance.is_empty() && self.acceptance.iter().all(|a| a.met)
    }

    /// Whole seconds the loop has run at `now`; 0 when it never started or `now` is before it.
    pub fn loop_elapsed(&self, now: i64) -> i64 {
        if self.loop_started > 0 {
            (now - self.loop_started).max(0)
        } else {
            0
        }
    }

    /// The loop chained its turn cap (`loop_cap` 0 = no cap, never spent).
    pub fn cap_spent(&self) -> bool {
        self.loop_cap > 0 && self.continuations >= self.loop_cap
    }

    /// The cap as every renderer shows it (the per-turn block, the card, the `!goal` reply): the
    /// number, or `∞` for 0 (no cap, owner 2026-11-24). The one resolver of that fact.
    pub fn cap_text(&self) -> String {
        if self.loop_cap == 0 {
            "∞".to_owned()
        } else {
            self.loop_cap.to_string()
        }
    }

    /// The loop's wall-clock deadline passed at `now` (unix s); `loop_until` 0 = no deadline.
    pub fn timed_out(&self, now: i64) -> bool {
        self.loop_until > 0 && now >= self.loop_until
    }

    /// A confirmed goal is done exactly when every item is met; a proposal stays a proposal.
    fn settle_status(&mut self) {
        if self.status == Status::Proposed {
            return;
        }
        let done = self.complete();
        self.status = if done { Status::Done } else { Status::Active };
    }
}

/// An archived goal (replaced or cleared), oldest first in [`Goals::history`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRecord {
    pub archived_at: i64,
    pub reason: String,
    pub goal: Goal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Proposed,
    Updated,
    Met,
    /// A backend drafted the items of a proposal (owner 2026-11-18, gate E).
    Drafted,
    /// A backend reported an item's progress (owner 2026-11-19).
    Progress,
    /// A progress value changed without advancing (a reworded string, a lower number): shown like
    /// [`EventKind::Progress`] but no movement for the stall check (ROADMAP §2).
    Reported,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EventKind::Proposed => "proposed",
            EventKind::Updated => "updated",
            EventKind::Met => "met",
            EventKind::Drafted => "drafted",
            EventKind::Progress => "progress",
            EventKind::Reported => "reported",
        }
    }
}

/// What one `!goal set` message holds (owner 2026-11-18): see [`parse_goal_set`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GoalDraft {
    pub objective: String,
    pub acceptance: Vec<String>,
    pub boundary: String,
}

/// The text after a list bullet (`-`, `*`, `•`, `1.`, `2)`) followed by a space; `None` = no
/// bullet (`-v flag` is not one).
fn bullet(line: &str) -> Option<&str> {
    let rest = line.strip_prefix(['-', '*', '•']).or_else(|| {
        let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        (digits > 0)
            .then(|| line[digits..].strip_prefix(['.', ')']))
            .flatten()
    })?;
    rest.starts_with(char::is_whitespace).then(|| rest.trim())
}

/// `!goal set` text: lines before the first bullet join into the objective; each bullet starts
/// an item (an indented line without a bullet continues it); a `boundary:` / `ขอบเขต:` line is
/// the boundary. Blank lines are skipped. Caps apply later, in [`Goals::propose`].
pub fn parse_goal_set(text: &str) -> GoalDraft {
    let mut draft = GoalDraft::default();
    let mut objective: Vec<&str> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_lowercase();
        // lang-ok: matches the owner's Thai `!goal set` input; never Discord text
        if let Some(prefix) = ["boundary:", "ขอบเขต:"]
            .iter()
            .find(|p| lower.starts_with(**p))
        {
            // Lowercasing keeps Thai and ASCII byte lengths, so the prefix length holds.
            draft.boundary = line[prefix.len()..].trim().to_string();
        } else if let Some(item) = bullet(line) {
            draft.acceptance.push(item.to_string());
        } else if raw.starts_with(char::is_whitespace)
            && let Some(last) = draft.acceptance.last_mut()
        {
            last.push(' ');
            last.push_str(line);
        } else if draft.acceptance.is_empty() {
            objective.push(line);
        } else {
            // A plain line after the items: it belongs to the last one.
            let last = draft.acceptance.last_mut().expect("one item");
            last.push(' ');
            last.push_str(line);
        }
    }
    draft.objective = objective.join(" ");
    draft
}

/// Why a `!goal set` message is refused (owner 2026-11-18): what [`Goals::propose`] would
/// otherwise drop or cut silently. `ItemTooLong` carries the 1-based item number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetProblem {
    NoObjective,
    ObjectiveTooLong,
    TooManyItems(usize),
    ItemTooLong(usize),
    BoundaryTooLong,
}

/// Validates a parsed `!goal set` against the store's caps before anything is written.
pub fn check_goal_set(draft: &GoalDraft) -> Result<(), SetProblem> {
    let over = |text: &str, limit: usize| text.trim().chars().count() > limit;
    if draft.objective.trim().is_empty() {
        return Err(SetProblem::NoObjective);
    }
    if over(&draft.objective, OBJECTIVE_MAX_CHARS) {
        return Err(SetProblem::ObjectiveTooLong);
    }
    if draft.acceptance.len() > ACCEPTANCE_MAX_ITEMS {
        return Err(SetProblem::TooManyItems(draft.acceptance.len()));
    }
    if let Some(at) = draft
        .acceptance
        .iter()
        .position(|item| over(item, ACCEPTANCE_MAX_CHARS))
    {
        return Err(SetProblem::ItemTooLong(at + 1));
    }
    if over(&draft.boundary, BOUNDARY_MAX_CHARS) {
        return Err(SetProblem::BoundaryTooLong);
    }
    Ok(())
}

/// What a reply's markers changed: the most important kind (proposed > updated > met) and the
/// goal after the change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalEvent {
    pub kind: EventKind,
    pub goal: Goal,
}

#[derive(Debug, thiserror::Error)]
pub enum GoalError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error(transparent)]
    Store(#[from] rusqlite::Error),
}

/// A sibling owner-flow part injected with the goal (gates M6.1, preferences M6.5): its block
/// goes after the goal block, its contract after [`GOAL_CONTRACT`].
pub struct Sibling<'a> {
    pub block: Option<String>,
    pub contract: &'a str,
}

/// The goal store: one DB handle; the mutex also serialises read-modify-write (card clicks and
/// marker handling both write).
pub struct Goals {
    db: Db,
    /// `SAENGHARNESS_GOAL_CONTINUATIONS`: the cap a newly started loop stores on the goal row.
    loop_cap: u32,
    /// `SAENGHARNESS_GOAL_MAX_HOURS`: a newly started loop's `loop_until` = start + this.
    loop_hours: u32,
    /// `SAENGHARNESS_GOAL_STALL_TURNS`: turns without progress before the loop stops; 0 = never.
    stall_turns: u32,
    /// `SAENGHARNESS_GOAL_TOKEN_CAP`: billed ledger tokens a loop may spend; 0 = no cap.
    token_cap: u64,
}

pub use common::clock::secs_i64 as now;

/// `str(text).strip()[:limit].strip()`, in chars.
fn clean(text: &str, limit: usize) -> String {
    common::text::clip_chars(text.trim(), limit)
        .trim()
        .to_string()
}

/// A marker field as a list of strings: a string, or the strings/integers of a list.
pub(crate) fn as_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) if n.is_i64() || n.is_u64() => Some(n.to_string()),
                Value::Bool(b) => Some(if *b { "True" } else { "False" }.to_string()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn next_id(items: &[Item]) -> String {
    let max = items
        .iter()
        // silent-ok: ids that are not a<number> are skipped when taking the max
        .filter_map(|a| a.id.strip_prefix('a')?.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    format!("a{}", max + 1)
}

fn short(text: &str) -> String {
    common::text::clip_with(text, BLOCK_ITEM_CHARS, "…")
}

fn opt_u64(v: Option<i64>) -> Option<u64> {
    v.map(|n| n as u64)
}

fn read(conn: &Connection, repo_key: &str) -> rusqlite::Result<Option<Goal>> {
    type Row = (
        String,
        String,
        String,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
        i64,
        Option<i64>,
    );
    let row: Option<Row> = conn
        .query_row(
            "SELECT objective, boundary, status, source_channel, card_channel, card_message, \
             updated_at, loop, continuations, loop_cap, loop_errors, loop_until, loop_started, \
             loop_stall, loop_channel FROM goal WHERE repo_key = ?1",
            [repo_key],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                    r.get(12)?,
                    r.get(13)?,
                    r.get(14)?,
                ))
            },
        )
        .optional()?;
    let Some((
        objective,
        boundary,
        status,
        source,
        card_channel,
        card_message,
        updated_at,
        loop_on,
        continuations,
        loop_cap,
        loop_errors,
        loop_until,
        loop_started,
        loop_stall,
        loop_channel,
    )) = row
    else {
        return Ok(None);
    };
    let Some(status) = Status::parse(&status) else {
        tracing::warn!(
            repo = repo_key,
            status,
            "goal: stored row unreadable, no goal"
        );
        return Ok(None);
    };
    let mut stmt = conn.prepare(
        "SELECT id, text, met, met_at, progress FROM goal_items WHERE repo_key = ?1 ORDER BY pos",
    )?;
    let acceptance = stmt
        .query_map([repo_key], |r| {
            Ok(Item {
                id: r.get(0)?,
                text: r.get(1)?,
                met: r.get::<_, i64>(2)? != 0,
                met_at: r.get(3)?,
                progress: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let card = match (card_channel, card_message) {
        (Some(c), Some(m)) => Some(CardRef {
            channel_id: c as u64,
            message_id: m as u64,
        }),
        _ => None,
    };
    let mut goal = Goal {
        repo_key: repo_key.to_string(),
        objective,
        acceptance,
        boundary,
        status,
        source_channel: opt_u64(source),
        card,
        loop_on: loop_on != 0,
        // Stored counters are clamped, not rejected: a hand-edited row still reads as a goal.
        continuations: continuations.clamp(0, i64::from(u32::MAX)) as u32,
        loop_cap: loop_cap.clamp(0, i64::from(LOOP_CAP_MAX)) as u32,
        loop_errors: loop_errors.clamp(0, i64::from(u32::MAX)) as u32,
        loop_until,
        loop_started,
        loop_stall: loop_stall.clamp(0, i64::from(u32::MAX)) as u32,
        loop_channel: opt_u64(loop_channel),
        updated_at,
    };
    // Resolved, not stored: a confirmed goal's status follows its items (M6.4 one resolver).
    goal.settle_status();
    // A finished goal cannot keep chaining turns.
    if goal.status == Status::Done {
        goal.loop_on = false;
    }
    Ok(Some(goal))
}

fn write(tx: &Transaction<'_>, goal: &mut Goal) -> rusqlite::Result<()> {
    goal.updated_at = now();
    tx.execute(
        "INSERT INTO goal (repo_key, objective, boundary, status, source_channel, card_channel, \
         card_message, updated_at, loop, continuations, loop_cap, loop_errors, loop_until, \
         loop_started, loop_stall, loop_channel) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16) \
         ON CONFLICT (repo_key) DO UPDATE SET objective = ?2, boundary = ?3, status = ?4, \
         source_channel = ?5, card_channel = ?6, card_message = ?7, updated_at = ?8, \
         loop = ?9, continuations = ?10, loop_cap = ?11, loop_errors = ?12, loop_until = ?13, \
         loop_started = ?14, loop_stall = ?15, loop_channel = ?16",
        params![
            goal.repo_key,
            goal.objective,
            goal.boundary,
            goal.status.as_str(),
            goal.source_channel.map(|c| c as i64),
            goal.card.map(|c| c.channel_id as i64),
            goal.card.map(|c| c.message_id as i64),
            goal.updated_at,
            goal.loop_on as i64,
            goal.continuations as i64,
            goal.loop_cap as i64,
            goal.loop_errors as i64,
            goal.loop_until,
            goal.loop_started,
            goal.loop_stall as i64,
            goal.loop_channel.map(|c| c as i64),
        ],
    )?;
    tx.execute(
        "DELETE FROM goal_items WHERE repo_key = ?1",
        [&goal.repo_key],
    )?;
    for (pos, item) in goal.acceptance.iter().enumerate() {
        tx.execute(
            "INSERT INTO goal_items (repo_key, id, pos, text, met, met_at, progress) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                goal.repo_key,
                item.id,
                pos as i64,
                item.text,
                item.met as i64,
                item.met_at,
                item.progress
            ],
        )?;
    }
    Ok(())
}

fn archive(tx: &Transaction<'_>, goal: &Goal, reason: &str) -> rusqlite::Result<()> {
    let json = serde_json::to_string(goal)
        .inspect_err(|error| tracing::warn!(repo = %goal.repo_key, %error, reason = "history row stored with an empty goal", "goal: history serialise failed"))
        .unwrap_or_default();
    tx.execute(
        "INSERT INTO goal_history (repo_key, archived_at, reason, goal) VALUES (?1, ?2, ?3, ?4)",
        params![goal.repo_key, now(), reason, json],
    )?;
    Ok(())
}

impl Goals {
    pub fn new(conn: Connection) -> Self {
        Self {
            db: Db::new(conn),
            loop_cap: LOOP_CAP_DEFAULT,
            loop_hours: LOOP_HOURS_DEFAULT,
            stall_turns: STALL_TURNS_DEFAULT,
            token_cap: TOKEN_CAP_DEFAULT,
        }
    }

    /// `SAENGHARNESS_GOAL_MAX_HOURS`, clamped `0..=LOOP_HOURS_MAX` (0 = no deadline).
    pub fn with_loop_hours(mut self, hours: u32) -> Self {
        self.loop_hours = hours.min(LOOP_HOURS_MAX);
        self
    }

    /// `SAENGHARNESS_GOAL_STALL_TURNS`, clamped `0..=STALL_TURNS_MAX` (0 = never stop on a stall).
    pub fn with_stall_turns(mut self, turns: u32) -> Self {
        self.stall_turns = turns.min(STALL_TURNS_MAX);
        self
    }

    /// Turns without progress before the loop stops ([`stalled`]); 0 = never.
    pub fn stall_turns(&self) -> u32 {
        self.stall_turns
    }

    /// `SAENGHARNESS_GOAL_TOKEN_CAP`, clamped `0..=TOKEN_CAP_MAX` (0 = no cap).
    pub fn with_token_cap(mut self, cap: u64) -> Self {
        self.token_cap = cap.min(TOKEN_CAP_MAX);
        self
    }

    /// Billed ledger tokens a loop may spend ([`over_token_cap`]); 0 = no cap.
    pub fn token_cap(&self) -> u64 {
        self.token_cap
    }

    /// Opens `db` (`Paths::db`) with the bot's migrations; `loop_cap` comes from
    /// `SAENGHARNESS_GOAL_CONTINUATIONS` (0 = no turn cap).
    pub fn open(db: &Path, loop_cap: u32) -> Result<Self, common::store::StoreError> {
        Ok(Self {
            db: Db::open(db, &[crate::MIGRATIONS])?,
            loop_cap: loop_cap.min(LOOP_CAP_MAX),
            loop_hours: LOOP_HOURS_DEFAULT,
            stall_turns: STALL_TURNS_DEFAULT,
            token_cap: TOKEN_CAP_DEFAULT,
        })
    }

    /// [`Goals::open`] with every loop setting read from `settings` (`SAENGHARNESS_GOAL_CONTINUATIONS`,
    /// `_MAX_HOURS`, `_STALL_TURNS`, `_TOKEN_CAP`), each clamped; the boot wiring's one reader.
    pub fn open_with(
        db: &Path,
        settings: &common::config::Settings,
    ) -> Result<Self, common::store::StoreError> {
        use common::config::keys;
        let int = |key, min: i64, max: i64| settings.int(key, min, max);
        let cap = u32::try_from(int(
            keys::SAENGHARNESS_GOAL_CONTINUATIONS,
            0,
            i64::from(LOOP_CAP_MAX),
        ))
        .unwrap_or(LOOP_CAP_DEFAULT);
        let hours = u32::try_from(int(
            keys::SAENGHARNESS_GOAL_MAX_HOURS,
            0,
            i64::from(LOOP_HOURS_MAX),
        ))
        .unwrap_or(LOOP_HOURS_DEFAULT);
        let stall = u32::try_from(int(
            keys::SAENGHARNESS_GOAL_STALL_TURNS,
            0,
            i64::from(STALL_TURNS_MAX),
        ))
        .unwrap_or(STALL_TURNS_DEFAULT);
        let tokens = u64::try_from(int(
            keys::SAENGHARNESS_GOAL_TOKEN_CAP,
            0,
            TOKEN_CAP_MAX as i64,
        ))
        .unwrap_or(TOKEN_CAP_DEFAULT);
        Ok(Self::open(db, cap)?
            .with_loop_hours(hours)
            .with_stall_turns(stall)
            .with_token_cap(tokens))
    }

    /// Read-modify-write of `repo_key`'s goal in one IMMEDIATE transaction; `f` returns false
    /// to leave the store untouched. `None` = no goal (or `f` refused).
    fn update(
        &self,
        repo_key: &str,
        mut f: impl FnMut(&mut Goal) -> bool,
    ) -> rusqlite::Result<Option<Goal>> {
        if repo_key.is_empty() {
            return Ok(None);
        }
        let mut conn = self.db.conn();
        common::store::write(&mut conn, |tx| {
            let Some(mut goal) = read(tx, repo_key)? else {
                return Ok(None);
            };
            if !f(&mut goal) {
                return Ok(None);
            }
            write(tx, &mut goal)?;
            Ok(Some(goal))
        })
    }

    /// The repo's current goal: THE resolver every renderer reads. `None` = no goal, an
    /// unreadable row, or a store error (logged).
    pub fn get(&self, repo_key: &str) -> Option<Goal> {
        if repo_key.is_empty() {
            return None;
        }
        read(&self.db.conn(), repo_key).unwrap_or_else(|error| {
            tracing::warn!(repo = repo_key, %error, "goal: read failed, no goal");
            None
        })
    }

    /// Writes a new PROPOSED goal, archiving the goal it replaces (reason `replaced`); the
    /// repo's card ref carries over so the card is repainted, not reposted.
    pub fn propose(
        &self,
        repo_key: &str,
        objective: &str,
        acceptance: &[String],
        boundary: &str,
        source_channel: Option<u64>,
    ) -> Result<Goal, GoalError> {
        if repo_key.is_empty() {
            return Err(GoalError::Invalid("repo_key is required"));
        }
        let objective = clean(objective, OBJECTIVE_MAX_CHARS);
        if objective.is_empty() {
            return Err(GoalError::Invalid("objective is required"));
        }
        let mut items: Vec<Item> = Vec::new();
        for text in acceptance {
            let text = clean(text, ACCEPTANCE_MAX_CHARS);
            if !text.is_empty() && items.len() < ACCEPTANCE_MAX_ITEMS {
                items.push(Item {
                    id: format!("a{}", items.len() + 1),
                    text,
                    met: false,
                    met_at: None,
                    progress: None,
                });
            }
        }
        let mut goal = Goal {
            repo_key: repo_key.to_string(),
            objective,
            acceptance: items,
            boundary: clean(boundary, BOUNDARY_MAX_CHARS),
            status: Status::Proposed,
            source_channel,
            card: None,
            // A new proposal never inherits the old goal's loop.
            loop_on: false,
            continuations: 0,
            loop_cap: self.loop_cap,
            loop_errors: 0,
            loop_until: 0,
            loop_started: 0,
            loop_stall: 0,
            loop_channel: None,
            updated_at: 0,
        };
        let mut conn = self.db.conn();
        let replaced = common::store::write(&mut conn, |tx| {
            let old = read(tx, repo_key)?;
            if let Some(old) = &old {
                archive(tx, old, "replaced")?;
                goal.card = old.card;
            }
            write(tx, &mut goal)?;
            Ok(old.is_some())
        })?;
        tracing::info!(
            repo = repo_key,
            items = goal.acceptance.len(),
            replaced,
            "goal: proposed"
        );
        Ok(goal)
    }

    /// Remembers which message is this goal's card. `None` = no goal.
    pub fn set_card_ref(
        &self,
        repo_key: &str,
        channel_id: u64,
        message_id: u64,
    ) -> rusqlite::Result<Option<Goal>> {
        self.update(repo_key, |goal| {
            goal.card = Some(CardRef {
                channel_id,
                message_id,
            });
            true
        })
    }

    /// Repo keys of every stored goal (startup card view registration, M6.4).
    pub fn repo_keys(&self) -> Vec<String> {
        let conn = self.db.conn();
        let keys = conn
            .prepare("SELECT repo_key FROM goal ORDER BY repo_key")
            .and_then(|mut s| {
                s.query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<String>>>()
            });
        keys.unwrap_or_else(|error| {
            tracing::warn!(%error, "goal: repo keys unreadable");
            Vec::new()
        })
    }

    /// The owner confirmed the proposal. `None` = no goal.
    pub fn activate(&self, repo_key: &str) -> rusqlite::Result<Option<Goal>> {
        let goal = self.update(repo_key, |goal| {
            goal.status = Status::Active;
            goal.settle_status();
            true
        })?;
        if let Some(goal) = &goal {
            tracing::info!(
                repo = repo_key,
                status = goal.status.as_str(),
                "goal: activated"
            );
        }
        Ok(goal)
    }

    /// Adds one item; `None` when blank, at [`ACCEPTANCE_MAX_ITEMS`], or no goal.
    pub fn append_acceptance(&self, repo_key: &str, text: &str) -> rusqlite::Result<Option<Goal>> {
        let text = clean(text, ACCEPTANCE_MAX_CHARS);
        if text.is_empty() {
            return Ok(None);
        }
        self.update(repo_key, |goal| {
            if goal.acceptance.len() >= ACCEPTANCE_MAX_ITEMS {
                tracing::warn!(repo = repo_key, "goal: item cap reached, append skipped");
                return false;
            }
            let id = next_id(&goal.acceptance);
            goal.acceptance.push(Item {
                id,
                text: text.clone(),
                met: false,
                met_at: None,
                progress: None,
            });
            goal.settle_status();
            true
        })
    }

    /// A backend's draft (owner 2026-11-18, gate E): replaces the items of a PROPOSED goal with
    /// `items` (cleaned, capped, ids `a1..`). `None` = no goal, not a proposal, or no usable item.
    pub fn draft_acceptance(
        &self,
        repo_key: &str,
        items: &[String],
    ) -> rusqlite::Result<Option<Goal>> {
        let texts: Vec<String> = items
            .iter()
            .map(|t| clean(t, ACCEPTANCE_MAX_CHARS))
            .filter(|t| !t.is_empty())
            .take(ACCEPTANCE_MAX_ITEMS)
            .collect();
        if texts.is_empty() {
            return Ok(None);
        }
        let goal = self.update(repo_key, |goal| {
            if goal.status != Status::Proposed {
                return false;
            }
            goal.acceptance = texts
                .iter()
                .enumerate()
                .map(|(i, text)| Item {
                    id: format!("a{}", i + 1),
                    text: text.clone(),
                    met: false,
                    met_at: None,
                    progress: None,
                })
                .collect();
            true
        })?;
        match &goal {
            Some(g) => {
                tracing::info!(
                    repo = repo_key,
                    items = g.acceptance.len(),
                    "goal: items drafted"
                )
            }
            None => tracing::warn!(
                repo = repo_key,
                items = texts.len(),
                reason = "no goal or already confirmed",
                "goal: draft ignored"
            ),
        }
        Ok(goal)
    }

    /// Drops item `id`; the other ids stay (ticks name them). `None` = no goal or unknown id.
    pub fn remove_item(&self, repo_key: &str, id: &str) -> rusqlite::Result<Option<Goal>> {
        let id = id.trim();
        self.update(repo_key, |goal| {
            let before = goal.acceptance.len();
            goal.acceptance.retain(|a| a.id != id);
            goal.settle_status();
            goal.acceptance.len() < before
        })
        .inspect(|g| {
            if g.is_some() {
                tracing::info!(repo = repo_key, id, "goal: item removed");
            }
        })
    }

    /// Rewrites item `id`'s text and unticks it (its evidence was for the old text). `None` = no
    /// goal, unknown id, or blank text.
    pub fn edit_item(
        &self,
        repo_key: &str,
        id: &str,
        text: &str,
    ) -> rusqlite::Result<Option<Goal>> {
        let (id, text) = (id.trim(), clean(text, ACCEPTANCE_MAX_CHARS));
        if text.is_empty() {
            return Ok(None);
        }
        self.update(repo_key, |goal| {
            let Some(item) = goal.acceptance.iter_mut().find(|a| a.id == id) else {
                return false;
            };
            item.text = text.clone();
            item.met = false;
            item.met_at = None;
            item.progress = None;
            goal.settle_status();
            true
        })
        .inspect(|g| {
            if g.is_some() {
                tracing::info!(repo = repo_key, id, "goal: item edited");
            }
        })
    }

    /// Sets the boundary (capped; blank clears it). `None` = no goal.
    pub fn set_boundary(&self, repo_key: &str, boundary: &str) -> rusqlite::Result<Option<Goal>> {
        let boundary = clean(boundary, BOUNDARY_MAX_CHARS);
        self.update(repo_key, |goal| {
            goal.boundary = boundary.clone();
            true
        })
        .inspect(|g| {
            if g.is_some() {
                tracing::info!(
                    repo = repo_key,
                    chars = boundary.chars().count(),
                    "goal: boundary set"
                );
            }
        })
    }

    /// Ticks (or unticks) items by id; unknown ids are ignored. `None` = no goal.
    pub fn set_met(
        &self,
        repo_key: &str,
        ids: &[String],
        met: bool,
    ) -> rusqlite::Result<Option<Goal>> {
        let wanted: Vec<&str> = ids.iter().map(|i| i.trim()).collect();
        let at = now();
        let goal = self.update(repo_key, |goal| {
            for item in goal
                .acceptance
                .iter_mut()
                .filter(|a| wanted.contains(&a.id.as_str()))
            {
                if met && !item.met {
                    item.met_at = Some(at);
                } else if !met {
                    item.met_at = None;
                }
                item.met = met;
            }
            goal.settle_status();
            true
        })?;
        if let Some(goal) = &goal {
            tracing::info!(
                repo = repo_key,
                met,
                ids = wanted.join(","),
                status = goal.status.as_str(),
                "goal: items set"
            );
        }
        Ok(goal)
    }

    /// Archives (with `reason`) and removes the current goal. False when there was none.
    pub fn clear(&self, repo_key: &str, reason: &str) -> rusqlite::Result<bool> {
        if repo_key.is_empty() {
            return Ok(false);
        }
        let mut conn = self.db.conn();
        let cleared = common::store::write(&mut conn, |tx| {
            let Some(goal) = read(tx, repo_key)? else {
                return Ok(false);
            };
            archive(tx, &goal, reason)?;
            tx.execute("DELETE FROM goal_items WHERE repo_key = ?1", [repo_key])?;
            tx.execute("DELETE FROM goal WHERE repo_key = ?1", [repo_key])?;
            Ok(true)
        })?;
        if cleared {
            tracing::info!(repo = repo_key, reason, "goal: cleared");
        }
        Ok(cleared)
    }

    /// Records item progress (`id` -> value, capped at [`PROGRESS_MAX_CHARS`]; blank clears);
    /// unknown ids are ignored. `None` = no goal or nothing changed (the caller's
    /// [`EventKind::Progress`] then resets the loop's stall count).
    pub fn set_progress(
        &self,
        repo_key: &str,
        values: &[(String, String)],
    ) -> rusqlite::Result<Option<Goal>> {
        Ok(self.set_progress_report(repo_key, values)?.0)
    }

    /// [`Goals::set_progress`] plus whether any value ADVANCED ([`progress_advanced`]): only that
    /// counts as movement for the loop's stall check (ROADMAP §2, owner 2026-11-23).
    pub fn set_progress_report(
        &self,
        repo_key: &str,
        values: &[(String, String)],
    ) -> rusqlite::Result<(Option<Goal>, bool)> {
        let mut advanced = false;
        let goal = self.update(repo_key, |goal| {
            let mut changed = false;
            advanced = false;
            for (id, value) in values {
                let value = Some(clean(value, PROGRESS_MAX_CHARS)).filter(|v| !v.is_empty());
                if let Some(item) = goal.acceptance.iter_mut().find(|a| a.id == id.trim())
                    && item.progress != value
                {
                    advanced |= progress_advanced(item.progress.as_deref(), value.as_deref());
                    item.progress = value;
                    changed = true;
                }
            }
            changed
        })?;
        if goal.is_some() {
            tracing::info!(
                repo = repo_key,
                ids = values
                    .iter()
                    .map(|(id, _)| id.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
                advanced,
                "goal: progress set"
            );
        }
        Ok((goal, advanced))
    }

    /// Counts one finished loop turn: `moved` (it ticked an item or changed a progress value)
    /// resets [`Goal::loop_stall`], else it grows by one. `None` = no goal or the loop is off.
    pub fn count_turn(&self, repo_key: &str, moved: bool) -> rusqlite::Result<Option<Goal>> {
        self.update(repo_key, |goal| {
            if !goal.loop_on {
                return false;
            }
            goal.loop_stall = if moved {
                0
            } else {
                goal.loop_stall.saturating_add(1)
            };
            true
        })
    }

    /// Turns the loop on for a confirmed goal, clears the counts and sets the deadline. `None` =
    /// no goal, still a proposal (the owner confirms first), no acceptance items (nothing to
    /// verify: `!goal add` first), or every item already met.
    pub fn start_loop(&self, repo_key: &str) -> rusqlite::Result<Option<Goal>> {
        self.start_loop_with(repo_key, LoopLimits::default())
    }

    /// [`Goals::start_loop`] with this run's own cap / hours (`!goal go --cap N --hours H`,
    /// owner 2026-11-19); `None` fields take the settings. Clamped like the settings; 0 = no
    /// turn cap / no deadline (`loop_until` 0).
    pub fn start_loop_with(
        &self,
        repo_key: &str,
        limits: LoopLimits,
    ) -> rusqlite::Result<Option<Goal>> {
        let started = now();
        let cap = limits.cap.unwrap_or(self.loop_cap).min(LOOP_CAP_MAX);
        let hours = limits.hours.unwrap_or(self.loop_hours).min(LOOP_HOURS_MAX);
        let until = if hours == 0 {
            0
        } else {
            started + i64::from(hours) * 3600
        };
        let goal = self.update(repo_key, |goal| {
            if goal.status == Status::Proposed || goal.acceptance.is_empty() || goal.complete() {
                return false;
            }
            goal.loop_on = true;
            goal.continuations = 0;
            goal.loop_errors = 0;
            goal.loop_stall = 0;
            goal.loop_cap = cap;
            goal.loop_until = until;
            goal.loop_started = started;
            // A fresh loop is claimed again by `first_turn` (or the first thread to finish).
            goal.loop_channel = None;
            true
        })?;
        if let Some(goal) = &goal {
            tracing::info!(
                repo = repo_key,
                cap = goal.loop_cap,
                until = goal.loop_until,
                "goal: loop started"
            );
        }
        Ok(goal)
    }

    /// Counts one failed loop turn. `None` = no goal or the loop is off.
    pub fn loop_error(&self, repo_key: &str) -> rusqlite::Result<Option<Goal>> {
        let goal = self.update(repo_key, |goal| {
            if !goal.loop_on {
                return false;
            }
            goal.loop_errors = goal.loop_errors.saturating_add(1);
            true
        })?;
        if let Some(goal) = &goal {
            tracing::info!(
                repo = repo_key,
                count = goal.loop_errors,
                max = LOOP_ERROR_MAX,
                "goal: loop turn failed"
            );
        }
        Ok(goal)
    }

    /// Gives the running loop to `channel` (the thread that started it, ROADMAP §2). `None` =
    /// no goal or nothing changed.
    pub fn set_loop_channel(&self, repo_key: &str, channel: u64) -> rusqlite::Result<Option<Goal>> {
        self.update(repo_key, |goal| {
            if !goal.loop_on || goal.loop_channel == Some(channel) {
                return false;
            }
            goal.loop_channel = Some(channel);
            true
        })
    }

    /// `channel` may drive the running loop: it owns it, or the loop had no owner (a loop started
    /// before the `loop_channel` column) and `channel` claims it now, the first finisher winning.
    /// False = another thread owns it, or the loop is off.
    pub fn claim_loop(&self, repo_key: &str, channel: u64) -> rusqlite::Result<bool> {
        let mut owned = false;
        self.update(repo_key, |goal| {
            if !goal.loop_on {
                return false;
            }
            match goal.loop_channel {
                Some(owner) => {
                    owned = owner == channel;
                    false
                }
                None => {
                    goal.loop_channel = Some(channel);
                    owned = true;
                    true
                }
            }
        })?;
        Ok(owned)
    }

    /// Stops the loop; the goal itself stays. False = no goal, or the loop was already off.
    pub fn stop_loop(&self, repo_key: &str) -> rusqlite::Result<bool> {
        let goal = self.update(repo_key, |goal| {
            if !goal.loop_on {
                return false;
            }
            goal.loop_on = false;
            true
        })?;
        let stopped = goal.is_some();
        if stopped {
            tracing::info!(repo = repo_key, "goal: loop stopped");
        }
        Ok(stopped)
    }

    /// Counts one chained turn. `None` = no goal or the loop is off.
    pub fn bump_continuation(&self, repo_key: &str) -> rusqlite::Result<Option<Goal>> {
        let goal = self.update(repo_key, |goal| {
            if !goal.loop_on {
                return false;
            }
            goal.continuations = goal.continuations.saturating_add(1);
            goal.loop_errors = 0;
            goal.settle_status();
            true
        })?;
        if let Some(goal) = &goal {
            tracing::info!(
                repo = repo_key,
                count = goal.continuations,
                cap = goal.loop_cap,
                "goal: loop continuation"
            );
        }
        Ok(goal)
    }

    /// Archived goals, oldest first. Unreadable rows are skipped.
    pub fn history(&self, repo_key: &str) -> Vec<HistoryRecord> {
        let conn = self.db.conn();
        let rows = conn
            .prepare(
                "SELECT archived_at, reason, goal FROM goal_history WHERE repo_key = ?1 ORDER BY id",
            )
            .and_then(|mut s| {
                s.query_map([repo_key], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()
            });
        let rows = rows.unwrap_or_else(|error| {
            tracing::warn!(repo = repo_key, %error, "goal: history unreadable");
            Vec::new()
        });
        rows.into_iter()
            .filter_map(|(archived_at, reason, json)| {
                let goal = serde_json::from_str(&json)
                    .map_err(|error| {
                        tracing::warn!(repo = repo_key, %error, "goal: history row skipped");
                    })
                    .ok()?;
                Some(HistoryRecord {
                    archived_at,
                    reason,
                    goal,
                })
            })
            .collect()
    }

    /// Strips every `SAENGHARNESS_GOAL` line from a reply and applies its `met` ticks and, on a
    /// PROPOSED goal only, its `acceptance` draft ([`Goals::draft_acceptance`], owner 2026-11-18);
    /// an `objective` / `boundary` from a backend is ignored (only `!goal set` sets a goal). A
    /// garbage marker is dropped. Text without a marker comes back untouched; no repo
    /// (`None` / empty key) strips and stores nothing.
    pub fn apply_markers(
        &self,
        text: &str,
        repo_key: Option<&str>,
        channel: Option<u64>,
    ) -> (String, Option<GoalEvent>) {
        let (clean_text, payloads) = take_markers(text, GOAL_MARKER, MarkerAt::Anywhere);
        if payloads.is_empty() {
            return (clean_text, None);
        }
        let Some(repo_key) = repo_key.filter(|k| !k.is_empty()) else {
            tracing::warn!(reason = "no repo", "goal: marker stripped, not applied");
            return (clean_text, None);
        };
        let mut kinds: Vec<EventKind> = Vec::new();
        for payload in payloads {
            let Some(data) = json_object_after(payload) else {
                tracing::warn!(
                    repo = repo_key,
                    reason = "not a JSON object",
                    "goal: marker ignored"
                );
                continue;
            };
            if ["objective", "boundary"]
                .iter()
                .any(|k| data.contains_key(*k))
            {
                tracing::warn!(
                    repo = repo_key,
                    channel = channel.unwrap_or(0),
                    reason = "only the owner's !goal set sets a goal",
                    "goal: backend goal ignored"
                );
            }
            let draft = as_list(data.get("acceptance"));
            if !draft.is_empty() {
                match self.draft_acceptance(repo_key, &draft) {
                    Ok(Some(_)) => kinds.push(EventKind::Drafted),
                    Ok(None) => {}
                    Err(error) => tracing::warn!(repo = repo_key, %error, "goal: marker ignored"),
                }
            }
            let progress = progress_pairs(data.get("progress"));
            if !progress.is_empty() {
                match self.set_progress_report(repo_key, &progress) {
                    Ok((Some(_), true)) => kinds.push(EventKind::Progress),
                    Ok((Some(_), false)) => kinds.push(EventKind::Reported),
                    Ok((None, _)) => {}
                    Err(error) => tracing::warn!(repo = repo_key, %error, "goal: marker ignored"),
                }
            }
            let met = as_list(data.get("met"));
            if met.is_empty() {
                continue;
            }
            // Only a tick that adds an item counts: re-listing met ids moves nothing (stall check).
            let before = self.get(repo_key).map_or(0, |g| g.met_ids().len());
            match self.set_met(repo_key, &met, true) {
                Ok(Some(g)) if g.met_ids().len() > before => kinds.push(EventKind::Met),
                Ok(_) => {}
                Err(error) => tracing::warn!(repo = repo_key, %error, "goal: marker ignored"),
            }
        }
        let event = [
            EventKind::Drafted,
            EventKind::Met,
            EventKind::Progress,
            EventKind::Reported,
        ]
        .into_iter()
        .find(|k| kinds.contains(k))
        .and_then(|kind| {
            Some(GoalEvent {
                kind,
                goal: self.get(repo_key)?,
            })
        });
        if let Some(event) = &event {
            tracing::info!(
                repo = repo_key,
                kind = event.kind.as_str(),
                "goal: marker applied"
            );
        }
        (clean_text, event)
    }

    /// The goal as English prompt text; `None` = no goal or it is done.
    pub fn block(&self, repo_key: &str) -> Option<String> {
        goal_block(self.get(repo_key).as_ref()?)
    }

    /// The goal block, the siblings' blocks, then the goal contract and the siblings' contracts,
    /// joined by blank lines; `""` without a repo. Rebuilt from the store on every call.
    pub fn inject_blocks(&self, repo_key: Option<&str>, siblings: &[Sibling<'_>]) -> String {
        let (state, contracts) = self.inject_parts(repo_key, siblings);
        [state, contracts]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// [`Goals::inject_blocks`] as `(state, contracts)`: the per-turn goal / sibling blocks and
    /// the static marker contracts, each joined by blank lines. The contracts are the joined
    /// block's suffix, so a backend can stub them alone (design prompt-injections step 2).
    pub fn inject_parts(
        &self,
        repo_key: Option<&str>,
        siblings: &[Sibling<'_>],
    ) -> (String, String) {
        let Some(repo_key) = repo_key.filter(|k| !k.is_empty()) else {
            return (String::new(), String::new());
        };
        let mut parts: Vec<&str> = Vec::new();
        let goal = self.get(repo_key);
        let block = goal.as_ref().and_then(goal_block);
        parts.extend(block.as_deref());
        parts.extend(siblings.iter().filter_map(|s| s.block.as_deref()));
        parts.retain(|p| !p.is_empty());
        let mut contracts: Vec<&str> = Vec::new();
        // Without an open goal there is nothing to mark, so no contract; a proposal gets the
        // draft contract, a confirmed goal the ticks-only one.
        if block.is_some() {
            let proposed = goal.is_some_and(|g| g.status == Status::Proposed);
            contracts.push(if proposed {
                GOAL_DRAFT_CONTRACT
            } else {
                GOAL_CONTRACT
            });
        }
        contracts.extend(siblings.iter().map(|s| s.contract));
        contracts.retain(|p| !p.is_empty());
        (parts.join("\n\n"), contracts.join("\n\n"))
    }

    /// The turn's inject block for `repo_key` in `channel`: [`Goals::inject_blocks`] with the
    /// open gates and the owner preferences as siblings; a store that is not wired drops its
    /// contract too (its markers would leak). One builder for `Jobs` (which appends it) and the
    /// backends (which find it again to stub an unchanged one, `claude::run::dedupe_inject`).
    pub fn turn_blocks(
        &self,
        repo_key: Option<&str>,
        channel: u64,
        gates: Option<&crate::gate::GateStore>,
        prefs: Option<&crate::preference::Preferences>,
    ) -> String {
        let (state, contracts) = self.turn_parts(repo_key, channel, gates, prefs);
        [state, contracts]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// [`Goals::turn_blocks`] as `(state, contracts)` ([`Goals::inject_parts`]); the backends
    /// stub only the contracts on a resumed session (`claude::run::dedupe_inject`).
    pub fn turn_parts(
        &self,
        repo_key: Option<&str>,
        channel: u64,
        gates: Option<&crate::gate::GateStore>,
        prefs: Option<&crate::preference::Preferences>,
    ) -> (String, String) {
        let mut siblings = Vec::new();
        if let (Some(store), Some(key)) = (gates, repo_key) {
            siblings.push(Sibling {
                block: store.gates_block(key, Some(channel)),
                contract: crate::gate::GATE_CONTRACT,
            });
        }
        if let Some(store) = prefs {
            siblings.push(Sibling {
                block: store.prefs_block(repo_key, Some(channel), crate::preference::now()),
                contract: crate::preference::PREF_CONTRACT,
            });
        }
        self.inject_parts(repo_key, &siblings)
    }

    /// `prompt` + [`Goals::inject_blocks`]; no repo, no injection.
    pub fn maybe_inject(
        &self,
        prompt: &str,
        repo_key: Option<&str>,
        siblings: &[Sibling<'_>],
    ) -> String {
        let blocks = self.inject_blocks(repo_key, siblings);
        [prompt, blocks.as_str()]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

/// `{"a2": "839/963", "a3": 12}` as `(id, value)` pairs (strings and numbers); anything else
/// is empty.
pub(crate) fn progress_pairs(value: Option<&Value>) -> Vec<(String, String)> {
    let Some(Value::Object(map)) = value else {
        return Vec::new();
    };
    map.iter()
        .filter_map(|(id, v)| match v {
            Value::String(s) => Some((id.clone(), s.clone())),
            Value::Number(n) => Some((id.clone(), n.to_string())),
            _ => None,
        })
        .collect()
}

/// The measure of a progress string: its first fraction as a ratio (`"attempt 3: 1/9"` -> 0.111,
/// `"3 of 10"` -> 0.3; a zero denominator is no fraction), else its first percentage as a ratio
/// (`"step 2: 45%"` -> 0.45), else its first number (`"1,204 done"` -> 1204); `None` = nothing
/// to compare. A ratio and a bare number compare as plain numbers (no unit check).
fn progress_measure(text: &str) -> Option<f64> {
    static FRACTION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(\d[\d,]*(?:\.\d+)?)\s*(?:/|\bof\b)\s*(\d[\d,]*(?:\.\d+)?)")
            .expect("fraction regex")
    });
    static PERCENT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(\d[\d,]*(?:\.\d+)?)\s*%").expect("percent regex"));
    let num = |s: &str| s.replace(',', "").parse::<f64>().ok(); // silent-ok: no number = no measure
    let fraction = FRACTION.captures_iter(text).find_map(|c| {
        let den = num(&c[2]).filter(|d| *d > 0.0)?;
        Some(num(&c[1])? / den)
    });
    fraction
        .or_else(|| {
            PERCENT
                .captures(text)
                .and_then(|c| num(&c[1]))
                .map(|p| p / 100.0)
        })
        .or_else(|| progress_number(text))
}

/// The first number in a progress string (`"1,204 of 9"` -> 1204); `None` = no number.
fn progress_number(text: &str) -> Option<f64> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let mut number = String::new();
    for c in text[start..].chars() {
        match c {
            '0'..='9' | '.' => number.push(c),
            ',' => {}
            _ => break,
        }
    }
    number.trim_end_matches('.').parse().ok()
}

/// A new progress value ADVANCES when its measure ([`progress_measure`]: fraction, else
/// percentage, else first number) is greater than the old one's (a missing or number-less old
/// value reads as 0). A reworded string, an equal or lower
/// number, or a side with no number is a change but no movement, so a backend cannot dodge the
/// stall check by rephrasing (ROADMAP §2, owner 2026-11-23).
pub fn progress_advanced(old: Option<&str>, new: Option<&str>) -> bool {
    let Some(new) = new.and_then(progress_measure) else {
        return false;
    };
    new > old.and_then(progress_measure).unwrap_or(0.0)
}

/// One run's limits from `!goal go --cap N --hours H`; `None` = the setting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LoopLimits {
    pub cap: Option<u32>,
    pub hours: Option<u32>,
}

/// Parses `!goal go`'s arguments: `--cap N` and/or `--hours H` (integers >= 0, any order; 0 =
/// unlimited).
/// `Err` names the bad argument.
pub fn parse_go_args(text: &str) -> Result<LoopLimits, String> {
    let mut limits = LoopLimits::default();
    let mut words = text.split_whitespace();
    while let Some(flag) = words.next() {
        let slot = match flag {
            "--cap" => &mut limits.cap,
            "--hours" => &mut limits.hours,
            _ => return Err(flag.to_owned()),
        };
        let value = words.next().unwrap_or_default(); // silent-ok: a missing value is the `Err` below
        match value.parse::<u32>() {
            Ok(n) => *slot = Some(n),
            _ => return Err(format!("{flag} {value}").trim().to_owned()),
        }
    }
    Ok(limits)
}

/// The loop has run `stall_turns` finished turns in a row without a tick or a progress change
/// (0 = never stalls).
pub fn stalled(goal: &Goal, stall_turns: u32) -> bool {
    stall_turns > 0 && goal.loop_stall >= stall_turns
}

/// A loop's spend: the billed tokens (input, output, cache writes; cache reads free, as
/// `budget::billed_tokens`) of `channel`'s ledger rows at or after `since` (the loop's start).
pub fn loop_tokens(rows: &[crate::turn_usage::Row], channel: u64, since: i64) -> u64 {
    rows.iter()
        .filter(|r| r.channel_id == channel && r.ts >= since)
        .map(|r| {
            let t = &r.tokens;
            t.input + t.output + t.cache_write_5m + t.cache_write_1h
        })
        .sum()
}

/// The loop has spent its token cap (0 = no cap).
pub fn over_token_cap(tokens: u64, cap: u64) -> bool {
    cap > 0 && tokens >= cap
}

/// What the goal loop does after a turn: another chained turn, or nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopStep {
    /// Start the next turn with [`GOAL_LOOP_PROMPT`].
    Continue,
    /// Leave it: the loop is off, the goal is finished, or the cap is spent.
    Stop,
}

/// The stop-hook decision (Antigravity `goal_stop_hook.go`): keep the agent working while the
/// goal is active with open items, the count is under the cap the loop was started with and its
/// deadline has not passed. A turn that must ask the owner is paused by the caller, before
/// this. A goal with no acceptance items never chains (nothing to verify).
pub fn loop_step(goal: &Goal) -> LoopStep {
    if goal.loop_on
        && goal.status == Status::Active
        && !goal.acceptance.is_empty()
        && !goal.complete()
        && !goal.cap_spent()
        && !goal.timed_out(now())
    {
        LoopStep::Continue
    } else {
        LoopStep::Stop
    }
}

/// `3h 7m`: the loop's running time at `now` (the Antigravity stop hook's `Time spent so far`).
pub fn time_spent(goal: &Goal, now: i64) -> String {
    let s = goal.loop_elapsed(now);
    format!("{}h {}m", s / 3600, (s % 3600) / 60)
}

/// The block's loop lines: `Loop: ON|off — continuation n of cap`, then, while the loop is on,
/// the stop hook's `Time spent so far: <time>` (only with a stored start) and
/// `Continuation: #n`.
fn loop_lines(goal: &Goal, now: i64) -> Vec<String> {
    let mut lines = vec![format!(
        "Loop: {} — continuation {} of {}",
        if goal.loop_on { "ON" } else { "off" },
        goal.continuations,
        goal.cap_text()
    )];
    if goal.loop_on {
        if goal.loop_started > 0 {
            lines.push(format!("Time spent so far: {}", time_spent(goal, now)));
        }
        lines.push(format!("Continuation: #{}", goal.continuations));
    }
    lines
}

/// Renders the per-turn block from a goal; `None` when it is done.
pub fn goal_block(goal: &Goal) -> Option<String> {
    let status = match goal.status {
        Status::Done => return None,
        Status::Proposed => "PROPOSED — not yet confirmed by the owner; treat it as a draft",
        Status::Active => "active",
    };
    let mut lines = vec![
        "[Repo goal — durable state kept by the bot, rebuilt from disk every turn; \
         it outranks your memory of earlier turns]"
            .to_string(),
        format!("Status: {status}"),
    ];
    lines.extend(loop_lines(goal, now()));
    lines.push(format!("Objective: {}", goal.objective));
    if !goal.boundary.is_empty() {
        lines.push(format!("Boundary: {}", goal.boundary));
    }
    let open: Vec<String> = goal
        .open_items()
        .map(|a| match &a.progress {
            Some(p) => format!("- {}: {} (progress: {p})", a.id, short(&a.text)),
            None => format!("- {}: {}", a.id, short(&a.text)),
        })
        .collect();
    if !open.is_empty() {
        lines.push("Open acceptance items:".to_string());
        lines.extend(open);
    }
    let met = goal.met_ids();
    if !met.is_empty() {
        lines.push(format!("Met: {}", met.join(", ")));
    }
    Some(lines.join("\n"))
}

/// The loop paused because the turn asked the owner (a gate, an option list): the gate's answer
/// starts the resumed turn, and that turn's end re-enters the loop.
pub fn loop_paused_text() -> String {
    crate::t!(
        th: "⏸ loop พักไว้ — รอ owner ตอบคำถามก่อน แล้วจะทำต่อเอง".to_owned(),
        en: "⏸ Goal loop paused — waiting for the owner's answer, then it resumes".to_owned()
    )
}

/// The loop spent its cap: the owner reviews and starts it again with `!goal go`.
pub fn loop_cap_text(cap: u32) -> String {
    crate::t!(
        th: format!("⏹ loop ครบ {cap} รอบแล้ว — ตรวจงานแล้ว `!goal go` เพื่อทำต่อ"),
        en: format!("⏹ Goal loop used its {cap} turns — review, then `!goal go` to resume")
    )
}

/// The loop ran past its `SAENGHARNESS_GOAL_MAX_HOURS` deadline.
pub fn loop_time_text() -> String {
    crate::t!(
        th: "⏹ loop ครบเวลาที่ตั้งไว้แล้ว (`goal_max_hours`) — ตรวจงานแล้ว `!goal go` เพื่อทำต่อ".to_owned(),
        en: "⏹ Goal loop reached its time limit (`goal_max_hours`) — review, then `!goal go` to resume".to_owned()
    )
}

/// The loop's ledger tokens reached `SAENGHARNESS_GOAL_TOKEN_CAP`.
pub fn loop_tokens_text(tokens: u64, cap: u64) -> String {
    crate::t!(
        th: format!("⏹ loop ใช้ token ครบที่ตั้งไว้แล้ว ({tokens} / {cap}, `goal_token_cap`) — ตรวจงานแล้ว `!goal go` เพื่อทำต่อ"),
        en: format!("⏹ Goal loop used its token cap ({tokens} / {cap}, `goal_token_cap`) — review, then `!goal go` to resume")
    )
}

/// The loop ran `turns` finished turns without a tick or a progress change and stopped.
pub fn loop_stall_text(turns: u32) -> String {
    crate::t!(
        th: format!("⏹ loop หยุด — {turns} turn ติดกันไม่มี item คืบหน้า (ไม่ติ๊ก ไม่มี progress ใหม่) ดูสิ่งที่ติดในคำตอบล่าสุด แก้ทางแล้ว `!goal go` เพื่อทำต่อ"),
        en: format!("⏹ Goal loop stopped — {turns} turns in a row moved no item (no tick, no new progress); see the last reply for the blocker, then `!goal go` to resume")
    )
}

/// The loop was ON when the bot restarted and no turn was left in its thread: boot restarts it.
pub fn loop_resumed_text() -> String {
    crate::t!(
        th: "🔁 bot รีสตาร์ท — goal loop ทำต่อ".to_owned(),
        en: "🔁 The bot restarted — the goal loop carries on".to_owned()
    )
}

/// A failed loop turn: the retry is scheduled at `at` (local `HH:MM`).
pub fn loop_retry_text(errors: u32, at: &str) -> String {
    crate::t!(
        th: format!("⏳ turn ของ goal loop ล้มเหลว — ลองใหม่เวลา {at} (ครั้งที่ {errors}/{LOOP_ERROR_MAX}, หยุดด้วย `!goal stop`)"),
        en: format!("⏳ A goal loop turn failed — retrying at {at} (attempt {errors}/{LOOP_ERROR_MAX}, stop with `!goal stop`)")
    )
}

/// The loop failed [`LOOP_ERROR_MAX`] turns in a row and stopped.
pub fn loop_errors_text() -> String {
    crate::t!(
        th: format!("⏹ loop หยุด — turn ล้มเหลวติดกัน {LOOP_ERROR_MAX} ครั้ง ตรวจแล้ว `!goal go` เพื่อทำต่อ"),
        en: format!("⏹ Goal loop stopped — {LOOP_ERROR_MAX} turns failed in a row; check, then `!goal go` to resume")
    )
}

/// A confirmed goal without acceptance items has nothing to verify, so no loop starts.
pub fn loop_needs_items_text() -> String {
    crate::t!(
        th: "ℹ️ goal นี้ยังไม่มี acceptance — เพิ่มทีละข้อด้วย `!goal add <ข้อ>` แล้ว `!goal go`".to_owned(),
        en: "ℹ️ This goal has no acceptance items yet — add each with `!goal add <item>`, then `!goal go`".to_owned()
    )
}

/// Seconds before a failed loop turn is retried: a limit's parsed reset (`reset_at`, unix s)
/// plus a grace, else 2, 4, 8 .. minutes by `errors` (1-based), capped at 30.
pub fn retry_delay(errors: u32, reset_at: Option<f64>, now: f64) -> i64 {
    if let Some(at) = reset_at.filter(|at| *at > now) {
        return (at - now).ceil() as i64 + RESET_GRACE_S;
    }
    let doublings = errors.saturating_sub(1).min(10);
    (RETRY_BASE_S << doublings).min(RETRY_MAX_S)
}

/// One owner-facing line for a goal change; `None` without an event.
pub fn goal_notice(event: Option<&GoalEvent>) -> Option<String> {
    let event = event?;
    let goal = &event.goal;
    let open = goal.open_items().count();
    Some(match event.kind {
        EventKind::Proposed => crate::t!(
            th: format!(
                "🎯 เสนอ goal ใหม่ของ repo: {} ({} acceptance) — ยังไม่ยืนยัน",
                goal.objective,
                goal.acceptance.len()
            ),
            en: format!(
                "🎯 New goal proposed for the repo: {} ({} acceptance) — not confirmed yet",
                goal.objective,
                goal.acceptance.len()
            )
        ),
        EventKind::Updated => crate::t!(
            th: format!("🎯 อัปเดต goal: {} (เหลือ {open} ข้อ)", goal.objective),
            en: format!("🎯 Goal updated: {} ({open} left)", goal.objective)
        ),
        EventKind::Met if goal.status == Status::Done => {
            crate::t!(
                th: format!("🎯 goal เสร็จครบทุกข้อ: {}", goal.objective),
                en: format!("🎯 Goal fully done: {}", goal.objective)
            )
        }
        EventKind::Met => crate::t!(
            th: format!("🎯 ติ๊ก acceptance แล้ว — เหลือ {open} ข้อ"),
            en: format!("🎯 Acceptance ticked — {open} left")
        ),
        EventKind::Progress | EventKind::Reported => crate::t!(
            th: format!("📈 อัปเดต progress — เหลือ {open} ข้อ"),
            en: format!("📈 Progress updated — {open} left")
        ),
        EventKind::Drafted => crate::t!(
            th: format!(
                "📝 backend ร่าง acceptance {} ข้อ — ตรวจ/แก้ (`!goal edit` / `!goal rm`) แล้วกด **ยืนยัน goal**",
                goal.acceptance.len()
            ),
            en: format!(
                "📝 The backend drafted {} acceptance items — review/edit (`!goal edit` / `!goal rm`), then press **Confirm goal**",
                goal.acceptance.len()
            )
        ),
    })
}
